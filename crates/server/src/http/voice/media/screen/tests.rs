use anyhow::Context;
use webrtc::{
    api::{APIBuilder, media_engine::MediaEngine, setting_engine::SettingEngine},
    ice::{mdns::MulticastDnsMode, network_type::NetworkType},
    peer_connection::{
        configuration::RTCConfiguration, peer_connection_state::RTCPeerConnectionState,
        policy::bundle_policy::RTCBundlePolicy,
    },
    rtp_transceiver::rtp_codec::RTCRtpHeaderExtensionCapability,
};

use super::*;
use crate::http::voice::{
    MediaSettings,
    media::{Media, opus},
    room::Rooms,
};

fn packet(sequence_number: u16, payload: &'static [u8]) -> Packet {
    Packet {
        header: Header {
            sequence_number,
            ..Default::default()
        },
        payload: Bytes::from_static(payload),
    }
}

#[test]
fn late_watch_and_packet_loss_wait_for_keyframe() {
    let mut gate = FrameGate::default();
    let delta_frame = &[0x10, 0x01];
    let keyframe = &[0x10, 0x00];
    let continuation = &[0x00, 0x00];
    assert_eq!(gate.accept(&packet(65534, delta_frame)), (false, false));
    assert_eq!(gate.accept(&packet(65535, keyframe)), (true, false));
    assert_eq!(gate.accept(&packet(0, continuation)), (true, false));
    assert_eq!(gate.accept(&packet(0, continuation)), (false, false));
    assert_eq!(gate.accept(&packet(2, continuation)), (false, true));
    assert_eq!(gate.accept(&packet(1, keyframe)), (false, false));
    assert_eq!(gate.accept(&packet(3, delta_frame)), (false, false));
    assert_eq!(gate.accept(&packet(4, keyframe)), (true, false));
    gate.recover();
    assert_eq!(gate.accept(&packet(5, continuation)), (false, false));
}

#[test]
fn congested_video_feedback_pauses_only_that_viewer() {
    let rooms = Rooms::new(broadcast::channel(1).0);
    let publisher = rooms.join(
        uuid::Uuid::new_v4(),
        "Publisher".into(),
        (uuid::Uuid::new_v4(), 1),
    );
    publisher.activate();
    publisher.start_share().unwrap();
    let share = publisher.source.screen.borrow().clone().unwrap();
    let slow = Watch::new(Arc::clone(&share) as Arc<dyn VideoStream>, 1);
    let healthy = Watch::new(share as Arc<dyn VideoStream>, 1);
    let now = Instant::now();
    let mut feedback = ViewerFeedback::default();
    let report = |ssrc, sequence| -> [Box<dyn RtcpPacket + Send + Sync>; 1] {
        [Box::new(ReceiverReport {
            reports: vec![ReceptionReport {
                ssrc,
                last_sequence_number: sequence,
                fraction_lost: 20,
                ..Default::default()
            }],
            ..Default::default()
        })]
    };

    for (ssrc, sequence) in [(8, 10), (9, 11), (9, 11)] {
        feedback.observe(&slow, Some(9), &report(ssrc, sequence), now);
        assert_eq!(*slow.pause_video.borrow(), None);
    }
    feedback.observe(&slow, Some(9), &report(9, 12), now);
    assert_eq!(*slow.pause_video.borrow(), Some(now + VIEWER_PAUSE));
    assert_eq!(*healthy.pause_video.borrow(), None);

    let during_pause = now + Duration::from_secs(1);
    feedback.observe(&slow, Some(9), &report(9, 13), during_pause);
    let resume = now + VIEWER_PAUSE;
    feedback.observe(&slow, Some(9), &report(9, 13), resume);
    feedback.observe(&slow, Some(9), &report(9, 14), resume);
    assert_eq!(*slow.pause_video.borrow(), Some(resume));

    publisher.stop_share(slow.stream.id()).unwrap();
    publisher.start_share().unwrap();
    let next = Watch::new(
        publisher.source.screen.borrow().clone().unwrap() as Arc<dyn VideoStream>,
        1,
    );
    feedback.observe(&next, Some(9), &report(9, 15), resume);
    assert_eq!(*next.pause_video.borrow(), None);
    feedback.observe(&next, Some(9), &report(9, 16), resume);
    assert_eq!(*next.pause_video.borrow(), Some(resume + VIEWER_PAUSE));
}

#[test]
fn a_lagged_watcher_recovers_after_half_the_sequence_space() {
    let mut gate = FrameGate::default();
    assert_eq!(gate.accept(&packet(1, &[0x10, 0x00])), (true, false));
    gate.lagged();
    assert_eq!(gate.accept(&packet(33_000, &[0x10, 0x01])), (false, false));
    assert_eq!(gate.accept(&packet(33_001, &[0x10, 0x00])), (true, false));
}

#[test]
fn vp8_keyframe_detection_skips_optional_descriptor_fields() {
    let mut packet = [0x90, 0xf0, 0x80, 0x01, 0x33, 0x44, 0x00];
    assert!(vp8_keyframe_start(&packet));
    assert!(!vp8_keyframe_start(&packet[..6]));
    packet[6] = 0x01;
    assert!(!vp8_keyframe_start(&packet));
    packet[0] = 0x91; // Start of another partition, not a new picture.
    packet[6] = 0x00;
    assert!(!vp8_keyframe_start(&packet));
}

#[test]
fn ingress_bounds_both_bandwidth_and_packet_rate() {
    let mut bytes = IngressBudget::new();
    let now = bytes.updated;
    for _ in 0..200 {
        assert!(bytes.take(1300, now));
    }
    assert!(!bytes.take(3000, now));
    assert!(bytes.take(1300, now + Duration::from_millis(10)));

    let mut packets = IngressBudget::new();
    let now = packets.updated;
    for _ in 0..256 {
        assert!(packets.take(12, now));
    }
    assert!(!packets.take(12, now));
    assert!(packets.take(12, now + Duration::from_millis(10)));
}

#[tokio::test]
async fn rejecting_publish_mline_keeps_watch_and_audio() -> anyhow::Result<()> {
    let media = Media::listen(MediaSettings {
        listen: "127.0.0.1:0".parse()?,
        advertise: None,
    })
    .await?;
    let peer = media.peer().await?;
    let rooms = Rooms::new(broadcast::channel(1).0);
    let room = (uuid::Uuid::new_v4(), 1);
    let member = rooms.join(uuid::Uuid::new_v4(), "Viewer".into(), room);
    let publisher = rooms.join(uuid::Uuid::new_v4(), "Publisher".into(), room);
    let (mut uplink, screen) = peer
        .uplink(
            Arc::clone(&member.source),
            ScreenCapabilities {
                publish: true,
                watch: true,
                audio: false,
            },
            voice_protocol::CameraCapabilities::default(),
        )
        .await?;
    let mut audio = member.source.packets.subscribe();
    member.activate();
    publisher.activate();
    publisher.start_share().map_err(anyhow::Error::msg)?;
    let share = publisher
        .source
        .screen
        .borrow()
        .clone()
        .context("no test share")?;

    let mut codecs = MediaEngine::default();
    codecs.register_default_codecs()?;
    codecs.register_header_extension(
        RTCRtpHeaderExtensionCapability {
            uri: SCREEN_SHARE_RTP_EXTENSION.into(),
        },
        RTPCodecType::Video,
        None,
    )?;
    let mut ice = SettingEngine::default();
    ice.set_include_loopback_candidate(true);
    ice.set_ip_filter(Box::new(|ip| ip.is_loopback()));
    ice.set_network_types(vec![NetworkType::Udp4]);
    ice.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);
    let client = APIBuilder::new()
        .with_media_engine(codecs)
        .with_setting_engine(ice)
        .build()
        .new_peer_connection(RTCConfiguration {
            bundle_policy: RTCBundlePolicy::MaxBundle,
            ..Default::default()
        })
        .await?;

    let result = timeout(Duration::from_secs(10), async {
        let (tx, mut video) = mpsc::channel(1);
        client.on_track(Box::new(move |track, _, _| {
            if track.kind() == RTPCodecType::Video {
                let _ = tx.try_send(track);
            }
            Box::pin(async {})
        }));
        let microphone = Arc::new(TrackLocalStaticRTP::new(
            opus(),
            "mic".into(),
            "voice".into(),
        ));
        client
            .add_transceiver_from_track(
                microphone.clone(),
                Some(transceiver_init(RTCRtpTransceiverDirection::Sendonly)),
            )
            .await?;
        client
            .set_remote_description(RTCSessionDescription::offer(peer.offer().await?)?)
            .await?;
        let mut gathered = client.gathering_complete_promise().await;
        client
            .set_local_description(client.create_answer(None).await?)
            .await?;
        gathered.recv().await;
        let mut answer = client
            .local_description()
            .await
            .context("no answer")?
            .unmarshal()?;
        let first_video = answer
            .media_descriptions
            .iter_mut()
            .find(|media| media.media_name.media == "video")
            .context("no publish m-line")?;
        first_video.media_name.port.value = 0;
        first_video.attributes.retain(|attr| {
            !matches!(
                attr.key.as_str(),
                "rtpmap"
                    | "fmtp"
                    | "rtcp-fb"
                    | "extmap"
                    | "sendonly"
                    | "recvonly"
                    | "sendrecv"
                    | "inactive"
            )
        });
        first_video.attributes.push(Attribute {
            key: "inactive".into(),
            value: None,
        });
        let rejected_mid = first_video.attribute("mid").flatten().context("no mid")?;
        if let Some(group) = answer
            .attributes
            .iter_mut()
            .find(|attr| attr.key == "group")
            && let Some(value) = &mut group.value
        {
            *value = value
                .split_ascii_whitespace()
                .filter(|part| *part != rejected_mid)
                .collect::<Vec<_>>()
                .join(" ");
        }
        peer.set_answer(RTCSessionDescription::answer(answer.marshal())?)
            .await?;
        assert_eq!(
            screen.capabilities().await,
            ScreenCapabilities {
                publish: false,
                watch: true,
                audio: false,
            }
        );
        uplink
            .state
            .wait_for(|state| *state == RTCPeerConnectionState::Connected)
            .await?;

        let mut sample = packet(1, b"\xf8\xff\xfe");
        sample.header.version = 2;
        let mut pacing = tokio::time::interval(Duration::from_millis(20));
        loop {
            tokio::select! {
                received = audio.recv() => {
                    assert_eq!(received?.payload, sample.payload);
                    break;
                }
                _ = pacing.tick() => {
                    microphone.write_rtp(&sample).await?;
                    sample.header.sequence_number = sample.header.sequence_number.wrapping_add(1);
                    sample.header.timestamp = sample.header.timestamp.wrapping_add(960);
                }
            }
        }
        let extension = screen.negotiated.get().unwrap().watch.unwrap().extension;
        screen.watch(Some(Arc::clone(&share)));
        let mut sample = packet(1, b"\x10\x00");
        sample.header.marker = true;
        let mut pacing = tokio::time::interval(Duration::from_millis(20));
        let incoming = loop {
            tokio::select! {
                incoming = video.recv() => break incoming.context("no watch track after rejecting publish")?,
                _ = pacing.tick() => {
                    let _ = share.packets.send(sample.clone());
                    sample.header.sequence_number = sample.header.sequence_number.wrapping_add(1);
                    sample.header.timestamp = sample.header.timestamp.wrapping_add(6000);
                }
            }
        };
        let forwarded = incoming.read_rtp().await?.0;
        assert_eq!(forwarded.payload, sample.payload);
        assert!(forwarded.header.marker);
        assert_eq!(forwarded.header.get_extension(extension).as_deref(), Some(share.id.as_bytes().as_slice()));
        anyhow::Ok(())
    })
    .await;
    let closed = timeout(Duration::from_secs(3), async {
        tokio::try_join!(client.close(), peer.connection().close())
    })
    .await;
    result.context("audio with rejected video timed out")??;
    closed.context("closing loopback timed out")??;
    Ok(())
}

#[tokio::test]
async fn screen_audio_publish_reaches_watchers() -> anyhow::Result<()> {
    let media = Media::listen(MediaSettings {
        listen: "127.0.0.1:0".parse()?,
        advertise: None,
    })
    .await?;
    let peer = media.peer().await?;
    let rooms = Rooms::new(broadcast::channel(1).0);
    let room = (uuid::Uuid::new_v4(), 1);
    let publisher = rooms.join(uuid::Uuid::new_v4(), "Publisher".into(), room);
    let (mut uplink, screen) = peer
        .uplink(
            Arc::clone(&publisher.source),
            ScreenCapabilities {
                publish: true,
                watch: true,
                audio: true,
            },
            voice_protocol::CameraCapabilities::default(),
        )
        .await?;
    publisher.activate();
    publisher.start_share().map_err(anyhow::Error::msg)?;
    let share = publisher
        .source
        .screen
        .borrow()
        .clone()
        .context("no test share")?;

    let mut codecs = MediaEngine::default();
    codecs.register_default_codecs()?;
    codecs.register_header_extension(
        RTCRtpHeaderExtensionCapability {
            uri: SCREEN_SHARE_RTP_EXTENSION.into(),
        },
        RTPCodecType::Video,
        None,
    )?;
    let mut ice = SettingEngine::default();
    ice.set_include_loopback_candidate(true);
    ice.set_ip_filter(Box::new(|ip| ip.is_loopback()));
    ice.set_network_types(vec![NetworkType::Udp4]);
    ice.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);
    let client = APIBuilder::new()
        .with_media_engine(codecs)
        .with_setting_engine(ice)
        .build()
        .new_peer_connection(RTCConfiguration {
            bundle_policy: RTCBundlePolicy::MaxBundle,
            ..Default::default()
        })
        .await?;

    let result = timeout(Duration::from_secs(10), async {
        let (audio_tx, mut audio_rx) = mpsc::channel(2);
        client.on_track(Box::new(move |track, _, _| {
            if track.kind() == RTPCodecType::Audio && track.id() == "screen-audio" {
                let _ = audio_tx.try_send(track);
            }
            Box::pin(async {})
        }));
        let microphone = Arc::new(TrackLocalStaticRTP::new(
            opus(),
            "mic".into(),
            "voice".into(),
        ));
        client
            .add_transceiver_from_track(
                microphone,
                Some(transceiver_init(RTCRtpTransceiverDirection::Sendonly)),
            )
            .await?;
        let screen_audio = Arc::new(TrackLocalStaticRTP::new(
            opus(),
            "screen-audio".into(),
            "voice".into(),
        ));
        client
            .add_transceiver_from_track(
                screen_audio.clone(),
                Some(transceiver_init(RTCRtpTransceiverDirection::Sendonly)),
            )
            .await?;
        client
            .set_remote_description(RTCSessionDescription::offer(peer.offer().await?)?)
            .await?;
        let mut gathered = client.gathering_complete_promise().await;
        client
            .set_local_description(client.create_answer(None).await?)
            .await?;
        gathered.recv().await;
        let mut answer = client
            .local_description()
            .await
            .context("no answer")?
            .unmarshal()?;
        let first_video = answer
            .media_descriptions
            .iter_mut()
            .find(|media| media.media_name.media == "video")
            .context("no publish m-line")?;
        first_video.media_name.port.value = 0;
        first_video.attributes.retain(|attr| {
            !matches!(
                attr.key.as_str(),
                "rtpmap"
                    | "fmtp"
                    | "rtcp-fb"
                    | "extmap"
                    | "sendonly"
                    | "recvonly"
                    | "sendrecv"
                    | "inactive"
            )
        });
        first_video.attributes.push(Attribute {
            key: "inactive".into(),
            value: None,
        });
        let rejected_mid = first_video.attribute("mid").flatten().context("no mid")?;
        if let Some(group) = answer
            .attributes
            .iter_mut()
            .find(|attr| attr.key == "group")
            && let Some(value) = &mut group.value
        {
            *value = value
                .split_ascii_whitespace()
                .filter(|part| *part != rejected_mid)
                .collect::<Vec<_>>()
                .join(" ");
        }
        peer.set_answer(RTCSessionDescription::answer(answer.marshal())?)
            .await?;
        assert_eq!(
            screen.capabilities().await,
            ScreenCapabilities {
                publish: false,
                watch: true,
                audio: true,
            }
        );
        assert!(publisher.screen_share().context("no active share")?.audio);
        uplink
            .state
            .wait_for(|state| *state == RTCPeerConnectionState::Connected)
            .await?;
        screen.watch(Some(Arc::clone(&share)));
        let mut sample = packet(1, b"\xf8\xff\xfe");
        sample.header.version = 2;
        let mut pacing = tokio::time::interval(Duration::from_millis(20));
        let track = loop {
            tokio::select! {
                received = audio_rx.recv() => break received.context("no screen audio track")?,
                _ = pacing.tick() => {
                    screen_audio.write_rtp(&sample).await?;
                    sample.header.sequence_number = sample.header.sequence_number.wrapping_add(1);
                    sample.header.timestamp = sample.header.timestamp.wrapping_add(960);
                }
            }
        };
        let received = loop {
            tokio::select! {
                _ = pacing.tick() => {
                    screen_audio.write_rtp(&sample).await?;
                    sample.header.sequence_number = sample.header.sequence_number.wrapping_add(1);
                    sample.header.timestamp = sample.header.timestamp.wrapping_add(960);
                }
                result = track.read_rtp() => break result?,
            }
        };
        assert_eq!(received.0.payload, b"\xf8\xff\xfe".as_slice());
        assert_eq!(
            received.0.header.timestamp,
            u32::from(received.0.header.sequence_number.wrapping_sub(1)) * 960
        );
        anyhow::Ok(())
    })
    .await;
    let closed = timeout(Duration::from_secs(3), async {
        tokio::try_join!(client.close(), peer.connection().close())
    })
    .await;
    result.context("screen audio relay timed out")??;
    closed.context("closing loopback timed out")??;
    Ok(())
}
