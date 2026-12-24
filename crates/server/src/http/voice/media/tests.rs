use bytes::Bytes;
use tokio::{
    sync::mpsc,
    time::{interval, timeout},
};
use webrtc::{
    peer_connection::sdp::session_description::RTCSessionDescription,
    rtp::{header::Header, packet::Packet},
    track::track_local::{TrackLocalWriter, track_local_static_rtp::TrackLocalStaticRTP},
};

use super::*;
use crate::http::voice::room::Rooms;

async fn loopback_media() -> anyhow::Result<Media> {
    Media::listen(MediaSettings {
        listen: "127.0.0.1:0".parse()?,
        advertise: None,
    })
    .await
}

#[tokio::test]
async fn existing_voice_offer_stays_audio_only() -> anyhow::Result<()> {
    let media = loopback_media().await?;
    let peer = media.peer().await?;
    let rooms = Rooms::new(broadcast::channel(1).0);
    let member = rooms.join(Uuid::new_v4(), "Sharer".into(), (Uuid::new_v4(), 1));
    let (_uplink, _screen) = peer
        .uplink(member.source.clone(), ScreenCapabilities::default())
        .await?;

    let sdp = timeout(Duration::from_secs(5), peer.offer()).await??;
    assert!(sdp.lines().any(|line| line.starts_with("m=audio ")));
    assert!(sdp.lines().any(|line| line == "a=rtpmap:111 opus/48000/2"));
    assert!(!sdp.lines().any(|line| line.starts_with("m=video ")));
    Ok(())
}

fn track_events(peer: &RTCPeerConnection) -> mpsc::Receiver<Arc<TrackRemote>> {
    let (tx, rx) = mpsc::channel(1);
    peer.on_track(Box::new(move |track, _, _| {
        let _ = tx.try_send(track);
        Box::pin(async {})
    }));
    rx
}

fn connected(peer: &RTCPeerConnection) -> watch::Receiver<RTCPeerConnectionState> {
    let (tx, rx) = watch::channel(peer.connection_state());
    peer.on_peer_connection_state_change(Box::new(move |state| {
        tx.send_replace(state);
        Box::pin(async {})
    }));
    rx
}

async fn exchange_packet(
    sender: &TrackLocalStaticRTP,
    tracks: &mut mpsc::Receiver<Arc<TrackRemote>>,
    mut packet: Packet,
) -> anyhow::Result<Packet> {
    let receive = async {
        let track = tracks.recv().await.context("No remote video track")?;
        assert_eq!(track.codec().capability.mime_type, MIME_TYPE_VP8);
        Ok(track.read_rtp().await?.0)
    };
    tokio::pin!(receive);
    // ICE connected can precede the receiver's RTP registration.
    let mut pacing = interval(Duration::from_millis(20));
    loop {
        tokio::select! {
            biased;
            received = &mut receive => return received,
            _ = pacing.tick() => {
                sender.write_rtp(&packet).await?;
                packet.header.sequence_number = packet.header.sequence_number.wrapping_add(1);
            }
        }
    }
}

#[tokio::test]
async fn explicitly_negotiated_vp8_carries_encoded_rtp() -> anyhow::Result<()> {
    let media = loopback_media().await?;
    let server = media.peer().await?;
    let server_peer = server.connection();

    let mut codecs = MediaEngine::default();
    codecs.register_default_codecs()?;
    let mut ice = SettingEngine::default();
    ice.set_include_loopback_candidate(true);
    ice.set_ip_filter(Box::new(|ip| ip.is_loopback()));
    ice.set_network_types(vec![NetworkType::Udp4]);
    ice.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);
    let client = APIBuilder::new()
        .with_media_engine(codecs)
        .with_setting_engine(ice)
        .build()
        .new_peer_connection(RTCConfiguration::default())
        .await?;

    let result = timeout(Duration::from_secs(20), async {
        let mut server_tracks = track_events(server_peer);
        let mut client_tracks = track_events(&client);
        let mut server_state = connected(server_peer);
        let mut client_state = connected(&client);
        let server_video = Arc::new(TrackLocalStaticRTP::new(
            vp8(),
            "echo".into(),
            "test".into(),
        ));
        server_peer.add_track(server_video.clone()).await?;
        let client_video = Arc::new(TrackLocalStaticRTP::new(
            vp8(),
            "source".into(),
            "test".into(),
        ));
        client.add_track(client_video.clone()).await?;

        let sdp = server.offer().await?;
        assert!(sdp.lines().any(|line| line == "a=rtpmap:96 VP8/90000"));
        assert!(sdp.lines().any(|line| line == "a=rtcp-fb:96 nack pli"));
        client
            .set_remote_description(RTCSessionDescription::offer(sdp)?)
            .await?;
        let mut gathered = client.gathering_complete_promise().await;
        client
            .set_local_description(client.create_answer(None).await?)
            .await?;
        gathered.recv().await;
        server_peer
            .set_remote_description(
                client
                    .local_description()
                    .await
                    .context("No local answer")?,
            )
            .await?;
        server_state
            .wait_for(|state| *state == RTCPeerConnectionState::Connected)
            .await?;
        client_state
            .wait_for(|state| *state == RTCPeerConnectionState::Connected)
            .await?;

        // VP8 RTP start-of-partition descriptor followed by a 16×16 black keyframe.
        let payload = Bytes::from_static(&[
            0x10, 0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x10, 0x00, 0x10, 0x00, 0x00, 0x47, 0x08,
            0x85, 0x85, 0x88, 0x85, 0x84, 0x88, 0x02, 0x02, 0x00, 0x0c, 0x0d, 0x60, 0x00, 0xfe,
            0xff, 0xab, 0x50, 0x80,
        ]);
        let packet = Packet {
            header: Header {
                version: 2,
                sequence_number: 5,
                timestamp: 12_000,
                marker: true,
                ..Default::default()
            },
            payload,
        };
        let received = exchange_packet(&client_video, &mut server_tracks, packet.clone()).await?;
        let echoed = exchange_packet(&server_video, &mut client_tracks, received.clone()).await?;
        for actual in [received, echoed] {
            assert_eq!(actual.payload, packet.payload);
            assert_eq!(actual.header.timestamp, packet.header.timestamp);
            assert_eq!(actual.header.marker, packet.header.marker);
        }
        anyhow::Ok(())
    })
    .await;
    let closed = timeout(Duration::from_secs(3), async {
        tokio::try_join!(client.close(), server_peer.close())
    })
    .await;
    result.context("VP8 loopback exchange timed out")??;
    closed.context("Closing VP8 loopback peers timed out")??;
    Ok(())
}
