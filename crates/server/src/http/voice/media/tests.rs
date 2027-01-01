use std::time::Duration;

use bytes::Bytes;
use tokio::{
    sync::mpsc,
    time::{interval, timeout},
};
use webrtc::{
    peer_connection::sdp::session_description::RTCSessionDescription,
    rtp::{
        header::{EXTENSION_PROFILE_ONE_BYTE, Header},
        packet::Packet,
    },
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

#[test]
fn relay_timeline_preserves_an_impaired_rtp_stream() {
    use voice_protocol::impairment::{Impairment, ImpairmentProfile, Packet as WirePacket};

    let wire: Vec<WirePacket> = (0..20u16)
        .map(|index| WirePacket {
            sequence: 100 + index,
            timestamp: u32::from(index) * 960,
            marker: index % 5 == 0,
            payload: vec![index as u8; 80],
        })
        .collect();
    let arrivals = Impairment::new(ImpairmentProfile {
        latency: Duration::from_millis(10),
        jitter: Duration::from_millis(8),
        loss_every: Some(6),
        loss_offset: 2,
        loss_burst: 1,
        duplicate_every: Some(7),
        duplicate_delay: Duration::from_millis(15),
        reorder_every: Some(5),
        reorder_delay: Duration::from_millis(25),
        bandwidth_bps: Some(64_000),
        seed: 11,
    })
    .run(&wire);

    assert_eq!(arrivals.len(), 19);
    let missing = wire
        .iter()
        .filter(|packet| {
            !arrivals
                .iter()
                .any(|arrival| arrival.packet.sequence == packet.sequence)
        })
        .count();
    assert_eq!(missing, 3, "dropped packets must be absent from arrivals");
    assert!(
        arrivals
            .windows(2)
            .any(|pair| pair[1].packet.sequence < pair[0].packet.sequence),
        "reordering must be visible in arrival order"
    );
    let mut timeline = Timeline::default();
    for (arrival_index, arrival) in arrivals.iter().enumerate() {
        let mut packet = Packet {
            header: Header {
                version: 2,
                sequence_number: arrival.packet.sequence,
                timestamp: arrival.packet.timestamp,
                marker: arrival.packet.marker,
                ..Default::default()
            },
            payload: Bytes::from(arrival.packet.payload.clone()),
        };
        if arrival_index == 0 {
            timeline.start_source(&mut packet);
        } else {
            assert!(
                timeline.map_packet(&mut packet),
                "arrival {arrival_index} was rejected by the relay timeline"
            );
        }
        assert_eq!(packet.header.sequence_number, arrival.packet.sequence);
        assert_eq!(packet.header.timestamp, arrival.packet.timestamp);
        assert_eq!(packet.header.marker, arrival.packet.marker);
        assert_eq!(packet.payload, Bytes::from(arrival.packet.payload.clone()));
    }
}

#[tokio::test]
async fn existing_voice_offer_stays_audio_only() -> anyhow::Result<()> {
    let media = loopback_media().await?;
    let peer = media.peer().await?;
    let rooms = Rooms::new(broadcast::channel(1).0);
    let member = rooms.join(Uuid::new_v4(), "Sharer".into(), (Uuid::new_v4(), 1));
    let (_uplink, _screen) = peer
        .uplink(
            member.source.clone(),
            ScreenCapabilities::default(),
            voice_protocol::CameraCapabilities::default(),
        )
        .await?;

    let sdp = timeout(Duration::from_secs(5), peer.offer()).await??;
    assert!(sdp.lines().any(|line| line.starts_with("m=audio ")));
    assert!(sdp.lines().any(|line| line == "a=rtpmap:111 opus/48000/2"));
    assert!(
        sdp.lines()
            .any(|line| line.starts_with("a=rtcp-fb:111 nack"))
    );
    assert!(
        sdp.lines()
            .any(|line| line.starts_with("a=rtcp-fb:111 transport-cc"))
    );
    assert!(sdp.lines().any(|line| {
        line.starts_with("a=extmap:") && line.contains("transport-wide-cc-extensions-01")
    }));
    assert!(!sdp.lines().any(|line| line.starts_with("m=video ")));
    Ok(())
}

fn track_events(peer: &RTCPeerConnection) -> mpsc::Receiver<Arc<TrackRemote>> {
    let (tx, rx) = mpsc::channel(4);
    peer.on_track(Box::new(move |track, receiver, _| {
        let is_audio = track.kind() == RTPCodecType::Audio;
        let _ = tx.try_send(track);
        if is_audio {
            tokio::spawn(async move {
                let mut buffer = [0; 1500];
                while receiver.read(&mut buffer).await.is_ok() {}
            });
        }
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

fn relay_packet(sequence: u16, timestamp: u32, marker: bool, payload: &'static [u8]) -> Packet {
    Packet {
        header: Header {
            version: 2,
            sequence_number: sequence,
            timestamp,
            marker,
            ..Default::default()
        },
        payload: Bytes::from_static(payload),
    }
}

fn extended_relay_packet(
    sequence: u16,
    timestamp: u32,
    marker: bool,
    payload: &'static [u8],
) -> Packet {
    let mut packet = relay_packet(sequence, timestamp, marker, payload);
    packet.header.extension = true;
    packet.header.extension_profile = EXTENSION_PROFILE_ONE_BYTE;
    packet
        .header
        .set_extension(1, Bytes::from_static(b"ext"))
        .expect("extension fits");
    packet
}

async fn audio_client() -> anyhow::Result<RTCPeerConnection> {
    let mut codecs = MediaEngine::default();
    codecs.register_default_codecs()?;
    let mut ice = SettingEngine::default();
    ice.set_include_loopback_candidate(true);
    ice.set_ip_filter(Box::new(|ip| ip.is_loopback()));
    ice.set_network_types(vec![NetworkType::Udp4]);
    ice.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);
    Ok(APIBuilder::new()
        .with_media_engine(codecs)
        .with_setting_engine(ice)
        .with_interceptor_registry(configure_rtcp_reports(Registry::new()))
        .build()
        .new_peer_connection(RTCConfiguration::default())
        .await?)
}

async fn negotiate_audio(server: &Peer, client: &RTCPeerConnection) -> anyhow::Result<()> {
    let mut server_state = connected(server.connection());
    let mut client_state = connected(client);
    let offer = timeout(Duration::from_secs(5), server.offer()).await??;
    client
        .set_remote_description(RTCSessionDescription::offer(offer)?)
        .await?;
    let mut gathered = client.gathering_complete_promise().await;
    client
        .set_local_description(client.create_answer(None).await?)
        .await?;
    gathered.recv().await;
    server
        .set_answer(
            client
                .local_description()
                .await
                .context("No local answer")?,
        )
        .await?;
    timeout(Duration::from_secs(10), async {
        server_state
            .wait_for(|state| *state == RTCPeerConnectionState::Connected)
            .await?;
        client_state
            .wait_for(|state| *state == RTCPeerConnectionState::Connected)
            .await?;
        anyhow::Ok(())
    })
    .await
    .context("audio loopback negotiation timed out")??;
    Ok(())
}

async fn next_rtp(track: &TrackRemote) -> anyhow::Result<Packet> {
    let (packet, _) = timeout(Duration::from_secs(5), track.read_rtp())
        .await
        .context("timed out waiting for relayed RTP")??;
    Ok(packet)
}

fn assert_relayed(
    packet: &Packet,
    expected: &Packet,
    track: &TrackRemote,
    sender_ssrc: Option<u32>,
) {
    assert_eq!(
        packet.header.sequence_number,
        expected.header.sequence_number
    );
    assert_eq!(packet.header.timestamp, expected.header.timestamp);
    assert_eq!(packet.header.marker, expected.header.marker);
    assert_eq!(packet.payload, expected.payload);
    assert_eq!(packet.header.ssrc, track.ssrc());
    if let Some(sender_ssrc) = sender_ssrc {
        assert_ne!(packet.header.ssrc, sender_ssrc);
    }
}

#[test]
fn relay_timeline_accepts_a_replacement_source_past_half_the_sequence_space() {
    let mut timeline = Timeline::default();
    let mut first = relay_packet(100, 0, false, b"old");
    timeline.start_source(&mut first);

    let mut replacement = relay_packet(1, 0, false, b"new");
    timeline.start_source(&mut replacement);
    assert_eq!(replacement.header.sequence_number, 101);
    let mut too_old = relay_packet(0, 0, false, b"old");
    assert!(!timeline.map_packet(&mut too_old));

    for sequence in 2..=33_500u16 {
        let mut packet = relay_packet(sequence, u32::from(sequence) * 960, false, b"new");
        assert!(
            timeline.map_packet(&mut packet),
            "replacement stream dropped at source sequence {sequence}"
        );
        assert_eq!(
            packet.header.sequence_number,
            sequence.wrapping_add(100),
            "unexpected mapped sequence"
        );
    }
}

#[test]
fn relay_timeline_preserves_gaps_late_packets_and_source_changes() {
    let mut timeline = Timeline::default();
    let mut first = relay_packet(100, 1_000, false, b"a");
    timeline.start_source(&mut first);
    assert_eq!(
        (first.header.sequence_number, first.header.timestamp),
        (100, 1_000)
    );

    let mut jumped = relay_packet(102, 1_960, false, b"b");
    assert!(timeline.map_packet(&mut jumped));
    assert_eq!(
        (jumped.header.sequence_number, jumped.header.timestamp),
        (102, 1_960)
    );

    let mut late = relay_packet(101, 1_480, false, b"late");
    assert!(timeline.map_packet(&mut late));
    assert_eq!(
        (late.header.sequence_number, late.header.timestamp),
        (101, 1_480)
    );

    let mut replacement = relay_packet(5, 0, false, b"new");
    timeline.start_source(&mut replacement);
    assert_eq!(
        (
            replacement.header.sequence_number,
            replacement.header.timestamp
        ),
        (103, 2_920)
    );
    let mut late_replacement = relay_packet(4, 480, false, b"late");
    assert!(!timeline.map_packet(&mut late_replacement));
}

#[tokio::test]
async fn audio_relay_preserves_rtp_for_two_listeners_and_source_replacement() -> anyhow::Result<()>
{
    let media = loopback_media().await?;
    let rooms = Rooms::new(broadcast::channel(8).0);
    let room = (Uuid::new_v4(), 1);
    let sender_member = Uuid::new_v4();
    let sender = rooms.join(sender_member, "Sender".into(), room);
    sender.activate();
    let listener_a = rooms.join(Uuid::new_v4(), "A".into(), room);
    let listener_b = rooms.join(Uuid::new_v4(), "B".into(), room);

    let sender_server = media.peer().await?;
    let _sender_uplink = sender_server
        .uplink(
            Arc::clone(&sender.source),
            ScreenCapabilities::default(),
            voice_protocol::CameraCapabilities::default(),
        )
        .await?
        .0;
    let sender_client = audio_client().await?;
    let sender_track = Arc::new(TrackLocalStaticRTP::new(
        opus(),
        "microphone".into(),
        "voice".into(),
    ));
    sender_client.add_track(sender_track.clone()).await?;
    negotiate_audio(&sender_server, &sender_client).await?;

    let listener1_server = media.peer().await?;
    let mut tracks1 = ForwardTracks::new(listener_a.id());
    assert!(tracks1.update(&listener1_server, &listener_a).await?);
    let listener1 = audio_client().await?;
    let mut listener1_tracks = track_events(&listener1);
    negotiate_audio(&listener1_server, &listener1).await?;

    let listener2_server = media.peer().await?;
    let mut tracks2 = ForwardTracks::new(listener_b.id());
    assert!(tracks2.update(&listener2_server, &listener_b).await?);
    let listener2 = audio_client().await?;
    let mut listener2_tracks = track_events(&listener2);
    negotiate_audio(&listener2_server, &listener2).await?;

    timeout(Duration::from_secs(2), async {
        while sender.source.packets.receiver_count() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("relays did not subscribe")?;

    let first = extended_relay_packet(10, 1_000, true, b"first");
    sender_track.write_rtp(&first).await?;
    let track1 = timeout(Duration::from_secs(5), listener1_tracks.recv())
        .await
        .context("no listener 1 track")?
        .context("listener 1 track channel closed")?;
    assert_eq!(track1.id(), sender_member.to_string());
    assert_eq!(track1.kind(), RTPCodecType::Audio);
    let track2 = timeout(Duration::from_secs(5), listener2_tracks.recv())
        .await
        .context("no listener 2 track")?
        .context("listener 2 track channel closed")?;
    assert_eq!(track2.id(), sender_member.to_string());
    let received1 = next_rtp(&track1).await?;
    let received2 = next_rtp(&track2).await?;
    assert_relayed(&received1, &first, &track1, Some(first.header.ssrc));
    assert_relayed(&received2, &first, &track2, Some(first.header.ssrc));
    assert!(!received1.header.extension);
    assert_eq!(received1.header.get_extension(1), None);
    assert_eq!(received1.header.ssrc, track1.ssrc());
    assert_eq!(received2.header.ssrc, track2.ssrc());
    assert_ne!(track1.ssrc(), track2.ssrc());

    let gap = relay_packet(12, 1_960, false, b"gap");
    sender_track.write_rtp(&gap).await?;
    assert_relayed(&next_rtp(&track1).await?, &gap, &track1, None);
    assert_relayed(&next_rtp(&track2).await?, &gap, &track2, None);

    let ahead = relay_packet(14, 2_920, false, b"ahead");
    let late = relay_packet(13, 2_440, false, b"late");
    sender_track.write_rtp(&ahead).await?;
    sender_track.write_rtp(&late).await?;
    let ahead1 = next_rtp(&track1).await?;
    let late1 = next_rtp(&track1).await?;
    assert_relayed(&ahead1, &ahead, &track1, None);
    assert_relayed(&late1, &late, &track1, None);
    assert_relayed(&next_rtp(&track2).await?, &ahead, &track2, None);
    assert_relayed(&next_rtp(&track2).await?, &late, &track2, None);

    timeout(Duration::from_secs(4), async {
        loop {
            let stats = tracks1.slots[0].stats.lock().unwrap();
            if stats.reports > 0 && stats.rtt.is_some() {
                break;
            }
            drop(stats);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .context("listener receiver report did not reach server stats")?;

    tracks1.sync_feedback();
    let quality = *sender.source.quality.borrow();
    assert_eq!(quality.listeners, 1);
    assert!(quality.reports > 0);
    assert!(quality.rtt_ms.is_some());

    let replacement = rooms.join(sender_member, "Sender".into(), room);
    replacement.activate();
    assert!(!tracks1.update(&listener1_server, &listener_a).await?);
    assert!(!tracks2.update(&listener2_server, &listener_b).await?);
    assert_eq!(
        *sender.source.quality.borrow(),
        voice_protocol::media_stats::ListenerQuality::default()
    );
    timeout(Duration::from_secs(2), async {
        while replacement.source.packets.receiver_count() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("replacement relays did not subscribe")?;

    let replaced = relay_packet(1, 500, false, b"replaced");
    replacement.source.packets.send(replaced.clone())?;
    let expected = relay_packet(15, 3_880, false, b"replaced");
    assert_relayed(&next_rtp(&track1).await?, &expected, &track1, None);
    assert_relayed(&next_rtp(&track2).await?, &expected, &track2, None);

    let listener3_server = media.peer().await?;
    let listener_c = rooms.join(Uuid::new_v4(), "C".into(), room);
    let mut tracks3 = ForwardTracks::new(listener_c.id());
    assert!(tracks3.update(&listener3_server, &listener_c).await?);
    let listener3 = audio_client().await?;
    let mut listener3_tracks = track_events(&listener3);
    negotiate_audio(&listener3_server, &listener3).await?;
    timeout(Duration::from_secs(2), async {
        while replacement.source.packets.receiver_count() < 3 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .context("late listener relay did not subscribe")?;

    let next = relay_packet(2, 1_460, false, b"late join");
    replacement.source.packets.send(next.clone())?;
    let track3 = timeout(Duration::from_secs(5), listener3_tracks.recv())
        .await
        .context("no listener 3 track")?
        .context("listener 3 track channel closed")?;
    assert_relayed(
        &next_rtp(&track1).await?,
        &relay_packet(16, 4_840, false, b"late join"),
        &track1,
        None,
    );
    assert_relayed(
        &next_rtp(&track2).await?,
        &relay_packet(16, 4_840, false, b"late join"),
        &track2,
        None,
    );
    assert_relayed(&next_rtp(&track3).await?, &next, &track3, None);

    timeout(Duration::from_secs(5), async {
        sender_client.close().await?;
        listener1.close().await?;
        listener2.close().await?;
        listener3.close().await?;
        sender_server.connection().close().await?;
        listener1_server.connection().close().await?;
        listener2_server.connection().close().await?;
        listener3_server.connection().close().await?;
        anyhow::Ok(())
    })
    .await
    .context("closing audio loopback peers timed out")??;
    Ok(())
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
        assert!(sdp.lines().any(|line| line == "a=rtcp-fb:96 nack"));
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

#[tokio::test]
async fn camera_capabilities_add_publish_and_watch_m_lines() -> anyhow::Result<()> {
    let media = loopback_media().await?;
    let peer = media.peer().await?;
    let rooms = Rooms::new(broadcast::channel(1).0);
    let member = rooms.join(Uuid::new_v4(), "Camera".into(), (Uuid::new_v4(), 1));
    let (_uplink, _screen) = peer
        .uplink(
            member.source.clone(),
            ScreenCapabilities::default(),
            voice_protocol::CameraCapabilities {
                publish: true,
                watch: true,
            },
        )
        .await?;
    let sdp = timeout(Duration::from_secs(5), peer.offer()).await??;
    let video_lines: Vec<_> = sdp
        .lines()
        .filter(|line| line.starts_with("m=video "))
        .collect();
    assert_eq!(
        video_lines.len(),
        2,
        "publish and watch video m-lines: {sdp}"
    );
    assert!(sdp.lines().any(|line| line == "a=rtpmap:96 VP8/90000"));
    assert!(
        sdp.lines()
            .any(|line| { line.starts_with("a=extmap:") && line.contains("urn:voice:camera-id") })
    );
    // The old audio-only capability still yields an audio-only offer.
    let peer_audio = media.peer().await?;
    let member_audio = rooms.join(Uuid::new_v4(), "Audio".into(), (Uuid::new_v4(), 1));
    let _ = peer_audio
        .uplink(
            member_audio.source.clone(),
            ScreenCapabilities::default(),
            voice_protocol::CameraCapabilities::default(),
        )
        .await?;
    let audio_sdp = timeout(Duration::from_secs(5), peer_audio.offer()).await??;
    assert!(!audio_sdp.lines().any(|line| line.starts_with("m=video ")));
    Ok(())
}
