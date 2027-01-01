mod native_watch;

use std::{
    net::SocketAddr,
    sync::{Arc, RwLock},
    time::Duration,
};

use anyhow::{Context, Result};
use axum::{
    Router,
    routing::{delete, get, post},
};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::watch,
    task::JoinHandle,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message as WsMessage, client::IntoClientRequest, http::header},
};
use voice_protocol::{
    APP_VERSION, CAMERA_RTP_EXTENSION, CLIENT_VERSION_HEADER, CameraCapabilities, CameraInfo,
    ChannelKind, PROTOCOL_HEADER, PROTOCOL_VERSION, SCREEN_SHARE_RTP_EXTENSION, ScreenCapabilities,
    ScreenShare,
};
use webrtc::{
    api::{
        APIBuilder,
        media_engine::{MIME_TYPE_OPUS, MIME_TYPE_VP8, MediaEngine},
        setting_engine::SettingEngine,
    },
    ice::{mdns::MulticastDnsMode, network_type::NetworkType},
    media::Sample,
    peer_connection::{RTCPeerConnection, configuration::RTCConfiguration},
    rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication,
    rtp::{header::Header, packet::Packet},
    rtp_transceiver::{
        RTCPFeedback, RTCRtpTransceiverInit,
        rtp_codec::{
            RTCRtpCodecCapability, RTCRtpCodecParameters, RTCRtpHeaderExtensionCapability,
            RTPCodecType,
        },
        rtp_sender::RTCRtpSender,
        rtp_transceiver_direction::RTCRtpTransceiverDirection,
    },
    track::track_local::{
        TrackLocal, TrackLocalWriter, track_local_static_rtp::TrackLocalStaticRTP,
        track_local_static_sample::TrackLocalStaticSample,
    },
};

use super::{
    AppState, ConnectionState, End, LOST_MEDIA, MediaConnection, RTCSessionDescription, Store,
    Uplink, Uuid, VoiceEvent, VoiceRequest, broadcast, mpsc, test_voice_state, time, upgrade,
};
use crate::{
    http::{AttachmentLimits, admin_remove, channels, text::TextState},
    previews::PreviewConfig,
    secret::Secret,
    store::AdminOutcome,
};

const WAIT: Duration = Duration::from_secs(6);
const PUBLISH: ScreenCapabilities = ScreenCapabilities {
    publish: true,
    watch: false,
    audio: false,
};
const WATCH: ScreenCapabilities = ScreenCapabilities {
    publish: false,
    watch: true,
    audio: false,
};
const BOTH: ScreenCapabilities = ScreenCapabilities {
    publish: true,
    watch: true,
    audio: false,
};
const CAMERA: CameraCapabilities = CameraCapabilities {
    publish: true,
    watch: true,
};
const OPUS: &[u8] = &[0xf8, 0xff, 0xfe]; // Opus comfort noise.
// VP8 RTP start descriptor followed by an encoded 16×16 black keyframe.
const KEYFRAME: &[u8] = &[
    0x10, 0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a, 0x10, 0x00, 0x10, 0x00, 0x00, 0x47, 0x08, 0x85, 0x85,
    0x88, 0x85, 0x84, 0x88, 0x02, 0x02, 0x00, 0x0c, 0x0d, 0x60, 0x00, 0xfe, 0xff, 0xab, 0x50, 0x80,
];

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[tokio::test]
async fn queued_reconnect_wins_when_recovery_deadline_is_also_ready() {
    let (state_tx, state) = watch::channel(ConnectionState::Disconnected);
    let mut uplink = Uplink {
        state,
        lost: tokio_util::sync::CancellationToken::new(),
    };
    let now = time::Instant::now();
    let mut connection = MediaConnection::Recovering(now - Duration::from_millis(10));

    state_tx.send_replace(ConnectionState::Connected);
    assert!(connection.wait_for_change(&mut uplink).await.is_ok());
    assert!(matches!(
        connection.observe(*uplink.state.borrow(), now),
        Ok(false)
    ));
    assert_eq!(connection.deadline(), None);

    let expired = MediaConnection::Recovering(now - Duration::from_millis(10));
    assert!(matches!(
        expired.wait_for_change(&mut uplink).await,
        Err(End::Message(LOST_MEDIA))
    ));
}

#[test]
fn active_media_disconnect_recovers_or_expires_without_extending_grace() {
    let now = time::Instant::now();
    let grace = Duration::from_secs(5);
    let mut connection = MediaConnection::Starting(now + Duration::from_secs(20));

    assert!(matches!(
        connection.observe(ConnectionState::Connected, now),
        Ok(true)
    ));
    assert!(matches!(
        connection.observe(ConnectionState::Disconnected, now),
        Ok(false)
    ));
    assert_eq!(connection.deadline(), Some(now + grace));

    let recovered = now + Duration::from_secs(4);
    assert!(matches!(
        connection.observe(ConnectionState::Connected, recovered),
        Ok(false)
    ));
    assert_eq!(connection.deadline(), None);

    let disconnected = now + Duration::from_secs(10);
    assert!(matches!(
        connection.observe(ConnectionState::Disconnected, disconnected),
        Ok(false)
    ));
    assert!(matches!(
        connection.observe(
            ConnectionState::Disconnected,
            disconnected + Duration::from_secs(4)
        ),
        Ok(false)
    ));
    assert_eq!(connection.deadline(), Some(disconnected + grace));
    assert!(matches!(connection.failure(), End::Message(LOST_MEDIA)));

    for state in [ConnectionState::Failed, ConnectionState::Closed] {
        assert!(matches!(
            connection.observe(state, disconnected),
            Err(End::Message(LOST_MEDIA))
        ));
    }
}

#[test]
fn screen_opt_in_is_additive_to_the_legacy_join() {
    let legacy = r#"{"type":"join","channel_id":"channel"}"#;
    let old: VoiceRequest = serde_json::from_str(legacy).unwrap();
    assert!(
        matches!(&old, VoiceRequest::Join { screen, audio_feedback: false, .. } if screen.is_empty())
    );
    assert_eq!(serde_json::to_string(&old).unwrap(), legacy);

    #[derive(serde::Deserialize)]
    #[serde(tag = "type", rename_all = "snake_case")]
    enum LegacyRequest {
        Join { channel_id: String },
    }
    let new = VoiceRequest::Join {
        channel_id: "channel".into(),
        screen: WATCH,
        camera: Default::default(),
        e2ee: false,
        audio_feedback: true,
        screen_feedback: false,
    };
    let LegacyRequest::Join { channel_id } =
        serde_json::from_value(serde_json::to_value(new).unwrap()).unwrap();
    assert_eq!(channel_id, "channel");
}

struct Member {
    id: String,
    name: String,
    token: String,
}

async fn member(store: &Store, label: &str) -> Result<Member> {
    let invite = Secret::generate().map_err(|err| anyhow::anyhow!("test invite: {err}"))?;
    let token = Secret::generate().map_err(|err| anyhow::anyhow!("test credential: {err}"))?;
    let unique = Uuid::new_v4().simple().to_string();
    let name = format!("{label}-{}", &unique[..16]);
    store.create_invite(&invite.digest, 24).await?;
    let home = store
        .signup(
            &invite.digest,
            &token.digest,
            name.clone(),
            &name,
            name.clone(),
            &name,
            "$argon2id$test-hash".into(),
        )
        .await
        .unwrap_or_else(|_| panic!("create test membership: {label}"));
    Ok(Member {
        id: home.membership.id,
        name,
        token: token.value,
    })
}

async fn socket(
    addr: SocketAddr,
    member: &Member,
    channel: &str,
    screen: Option<ScreenCapabilities>,
) -> Result<Socket> {
    socket_with(
        addr,
        member,
        channel,
        screen,
        CameraCapabilities::default(),
        false,
    )
    .await
}

async fn socket_with(
    addr: SocketAddr,
    member: &Member,
    channel: &str,
    screen: Option<ScreenCapabilities>,
    camera: CameraCapabilities,
    e2ee: bool,
) -> Result<Socket> {
    let mut request = format!("ws://{addr}/v1/voice").into_client_request()?;
    let headers = request.headers_mut();
    headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {}", member.token).parse()?,
    );
    headers.insert(
        header::HeaderName::from_static(PROTOCOL_HEADER),
        PROTOCOL_VERSION.to_string().parse()?,
    );
    headers.insert(
        header::HeaderName::from_static(CLIENT_VERSION_HEADER),
        APP_VERSION.parse()?,
    );
    let mut socket = time::timeout(WAIT, connect_async(request)).await??.0;
    let join = if screen.is_none() && camera.is_empty() && !e2ee {
        // Deliberately use the pre-screen wire format, not the current serializer.
        serde_json::json!({"type": "join", "channel_id": channel}).to_string()
    } else {
        serde_json::to_string(&VoiceRequest::Join {
            channel_id: channel.to_owned(),
            screen: screen.unwrap_or_default(),
            camera,
            e2ee,
            audio_feedback: true,
            screen_feedback: false,
        })?
    };
    socket.send(WsMessage::Text(join.into())).await?;
    Ok(socket)
}

async fn send(socket: &mut Socket, request: &VoiceRequest) -> Result<()> {
    socket
        .send(WsMessage::Text(serde_json::to_string(request)?.into()))
        .await?;
    Ok(())
}

async fn event(socket: &mut Socket) -> Result<Option<VoiceEvent>> {
    while let Some(frame) = socket.next().await {
        match frame? {
            WsMessage::Text(text) => return Ok(Some(serde_json::from_str(&text)?)),
            WsMessage::Ping(_) => socket.flush().await?,
            WsMessage::Pong(_) => {}
            WsMessage::Close(_) => break,
            other => anyhow::bail!("unexpected voice frame: {other:?}"),
        }
    }
    Ok(None)
}

fn extension_id(sdp: &str, uri: &str) -> Option<u8> {
    sdp.lines()
        .filter_map(|line| line.strip_prefix("a=extmap:"))
        .filter_map(|line| line.split_once(' '))
        .find(|(_, value)| *value == uri)
        .and_then(|(id, _)| id.split('/').next()?.parse().ok())
}

async fn answer(
    peer: &RTCPeerConnection,
    socket: &mut Socket,
    offer: String,
    screen: bool,
    camera: bool,
) -> Result<(Option<u8>, Option<u8>)> {
    assert!(offer.lines().any(|line| line.starts_with("m=audio ")));
    assert_eq!(
        offer.lines().any(|line| line.starts_with("m=video ")),
        screen || camera
    );
    peer.set_remote_description(RTCSessionDescription::offer(offer)?)
        .await?;
    let mut gathered = peer.gathering_complete_promise().await;
    peer.set_local_description(peer.create_answer(None).await?)
        .await?;
    gathered.recv().await;
    let local = peer.local_description().await.context("no local answer")?;
    let screen_extension = extension_id(&local.sdp, SCREEN_SHARE_RTP_EXTENSION);
    let camera_extension = extension_id(&local.sdp, CAMERA_RTP_EXTENSION);
    assert_eq!(
        screen_extension.is_some(),
        screen,
        "screen RTP extension in answer"
    );
    assert_eq!(
        camera_extension.is_some(),
        camera,
        "camera RTP extension in answer"
    );
    send(socket, &VoiceRequest::Answer { sdp: local.sdp }).await?;
    Ok((screen_extension, camera_extension))
}

struct Client {
    peer: Arc<RTCPeerConnection>,
    signaling: JoinHandle<Result<()>>,
    requests: mpsc::UnboundedSender<VoiceRequest>,
    events: mpsc::UnboundedReceiver<VoiceEvent>,
    microphone: Arc<TrackLocalStaticSample>,
    audio: mpsc::Receiver<(String, Bytes)>,
    screen_track: Option<Arc<TrackLocalStaticRTP>>,
    screen_sender: Option<Arc<RTCRtpSender>>,
    video: mpsc::Receiver<Packet>,
    screen_extension: Option<u8>,
    camera_track: Option<Arc<TrackLocalStaticRTP>>,
    camera_video: mpsc::Receiver<Packet>,
    camera_extension: Option<u8>,
    sequence: u16,
    timestamp: u32,
    camera_sequence: u16,
    camera_timestamp: u32,
}

impl Client {
    async fn join(
        addr: SocketAddr,
        member: &Member,
        channel: &str,
        screen: Option<ScreenCapabilities>,
    ) -> Result<Self> {
        Self::join_with_camera(addr, member, channel, screen, CameraCapabilities::default()).await
    }

    async fn join_camera(
        addr: SocketAddr,
        member: &Member,
        channel: &str,
        camera: CameraCapabilities,
    ) -> Result<Self> {
        Self::join_with_camera(addr, member, channel, None, camera).await
    }

    async fn join_with_camera(
        addr: SocketAddr,
        member: &Member,
        channel: &str,
        screen: Option<ScreenCapabilities>,
        camera: CameraCapabilities,
    ) -> Result<Self> {
        time::timeout(
            WAIT,
            Self::connect(addr, member, channel, screen, camera, false),
        )
        .await
        .context("join voice timed out")?
    }

    async fn join_e2ee(
        addr: SocketAddr,
        member: &Member,
        channel: &str,
        screen: Option<ScreenCapabilities>,
    ) -> Result<Self> {
        time::timeout(
            WAIT,
            Self::connect(
                addr,
                member,
                channel,
                screen,
                CameraCapabilities::default(),
                true,
            ),
        )
        .await
        .context("join voice timed out")?
    }

    async fn connect(
        addr: SocketAddr,
        member: &Member,
        channel: &str,
        screen: Option<ScreenCapabilities>,
        camera: CameraCapabilities,
        e2ee: bool,
    ) -> Result<Self> {
        let caps = screen.unwrap_or_default();
        let enabled = caps.publish || caps.watch;
        let camera_enabled = !camera.is_empty();
        let opus = RTCRtpCodecCapability {
            mime_type: MIME_TYPE_OPUS.into(),
            clock_rate: 48_000,
            channels: 2,
            sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
            ..Default::default()
        };
        let vp8 = RTCRtpCodecCapability {
            mime_type: MIME_TYPE_VP8.into(),
            clock_rate: 90_000,
            rtcp_feedback: vec![RTCPFeedback {
                typ: "nack".into(),
                parameter: "pli".into(),
            }],
            ..Default::default()
        };
        let mut codecs = MediaEngine::default();
        for (capability, payload_type, kind) in [
            (opus.clone(), 111, RTPCodecType::Audio),
            (vp8.clone(), 96, RTPCodecType::Video),
        ] {
            codecs.register_codec(
                RTCRtpCodecParameters {
                    capability,
                    payload_type,
                    ..Default::default()
                },
                kind,
            )?;
        }
        if enabled {
            codecs.register_header_extension(
                RTCRtpHeaderExtensionCapability {
                    uri: SCREEN_SHARE_RTP_EXTENSION.into(),
                },
                RTPCodecType::Video,
                None,
            )?;
        }
        if camera_enabled {
            codecs.register_header_extension(
                RTCRtpHeaderExtensionCapability {
                    uri: CAMERA_RTP_EXTENSION.into(),
                },
                RTPCodecType::Video,
                None,
            )?;
        }
        let mut ice = SettingEngine::default();
        ice.set_include_loopback_candidate(true);
        ice.set_ip_filter(Box::new(|ip| ip.is_loopback()));
        ice.set_network_types(vec![NetworkType::Udp4]);
        ice.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);
        let peer = Arc::new(
            APIBuilder::new()
                .with_media_engine(codecs)
                .with_setting_engine(ice)
                .build()
                .new_peer_connection(RTCConfiguration::default())
                .await?,
        );
        let microphone = Arc::new(TrackLocalStaticSample::new(
            opus,
            "microphone".into(),
            "voice".into(),
        ));
        let screen_track = caps.publish.then(|| {
            Arc::new(TrackLocalStaticRTP::new(
                vp8.clone(),
                "screen".into(),
                "screen".into(),
            ))
        });
        let camera_track = (camera_enabled && camera.publish).then(|| {
            Arc::new(TrackLocalStaticRTP::new(
                vp8,
                "camera".into(),
                "camera".into(),
            ))
        });
        let (state, mut states) = watch::channel(peer.connection_state());
        peer.on_peer_connection_state_change(Box::new(move |value| {
            state.send_replace(value);
            Box::pin(async {})
        }));
        let (audio_tx, audio) = mpsc::channel(64);
        // Let a test stall this peer's RTP reader by leaving one video packet unread.
        let (video_tx, video) = mpsc::channel(1);
        let (camera_tx, camera_video) = mpsc::channel(64);
        peer.on_track(Box::new(move |track, _, _| {
            let audio = audio_tx.clone();
            let video = video_tx.clone();
            let camera_video = camera_tx.clone();
            // WebRTC serializes callbacks; one receive loop must not block the next track.
            tokio::spawn(async move {
                let id = track.id();
                while let Ok((packet, _)) = track.read_rtp().await {
                    match track.kind() {
                        RTPCodecType::Audio => {
                            let _ = audio.try_send((id.clone(), packet.payload));
                        }
                        RTPCodecType::Video => {
                            let queue = if id.as_str() == "camera" {
                                &camera_video
                            } else {
                                &video
                            };
                            if queue.send(packet).await.is_err() {
                                break;
                            }
                        }
                        kind => panic!("unexpected track kind {kind:?}"),
                    }
                }
            });
            Box::pin(async {})
        }));
        add_send_track(&peer, microphone.clone()).await?;
        let screen_sender = if let Some(track) = &screen_track {
            Some(add_send_track(&peer, track.clone()).await?)
        } else {
            None
        };
        if let Some(track) = &camera_track {
            add_send_track(&peer, track.clone()).await?;
        }
        let mut socket = socket_with(addr, member, channel, screen, camera, e2ee).await?;
        let mut e2ee_offered = false;
        let sdp = loop {
            match event(&mut socket).await? {
                Some(VoiceEvent::Offer { sdp }) => {
                    assert!(!e2ee || e2ee_offered, "server omitted E2EE capabilities");
                    break sdp;
                }
                Some(VoiceEvent::E2eeCapabilities { supported }) if e2ee => {
                    assert!(supported, "server must offer E2EE when requested");
                    e2ee_offered = true;
                }
                other => anyhow::bail!("expected initial voice offer, got {other:?}"),
            }
        };
        let (screen_extension, camera_extension) =
            answer(&peer, &mut socket, sdp, enabled, camera_enabled).await?;
        send(&mut socket, &VoiceRequest::SetMuted { muted: false }).await?;
        let (requests, mut pending) = mpsc::unbounded_channel();
        let (events, received) = mpsc::unbounded_channel();
        let rtc = Arc::clone(&peer);
        let signaling = tokio::spawn(async move {
            loop {
                tokio::select! {
                    request = pending.recv() => match request {
                        Some(request) => send(&mut socket, &request).await?,
                        None => break,
                    },
                    incoming = event(&mut socket) => match incoming? {
                        Some(VoiceEvent::Offer { sdp }) => {
                            assert_eq!(
                                answer(&rtc, &mut socket, sdp, enabled, camera_enabled).await?,
                                (screen_extension, camera_extension)
                            );
                        }
                        Some(incoming) => { let _ = events.send(incoming); }
                        None => break,
                    }
                }
            }
            Ok(())
        });
        let mut client = Self {
            peer,
            signaling,
            requests,
            events: received,
            microphone,
            audio,
            screen_track,
            screen_sender,
            video,
            screen_extension,
            camera_track,
            camera_video,
            camera_extension,
            sequence: 0,
            timestamp: 0,
            camera_sequence: 0,
            camera_timestamp: 0,
        };
        states
            .wait_for(|state| *state == ConnectionState::Connected)
            .await?;
        if enabled {
            let event = client
                .event_matching(|e| matches!(e, VoiceEvent::ScreenCapabilities { .. }))
                .await?;
            assert!(matches!(event, VoiceEvent::ScreenCapabilities { screen } if screen == caps));
        }
        if camera_enabled {
            let event = client
                .event_matching(|e| matches!(e, VoiceEvent::CameraCapabilities { .. }))
                .await?;
            assert!(
                matches!(event, VoiceEvent::CameraCapabilities { camera: caps } if caps == camera)
            );
        }
        Ok(client)
    }

    fn request(&self, request: VoiceRequest) -> Result<()> {
        self.requests
            .send(request)
            .context("voice signaling task exited")
    }

    async fn event_matching(
        &mut self,
        mut predicate: impl FnMut(&VoiceEvent) -> bool,
    ) -> Result<VoiceEvent> {
        time::timeout(WAIT, async {
            while let Some(event) = self.events.recv().await {
                if predicate(&event) {
                    return Ok(event);
                }
                if let VoiceEvent::Ended { message } = event {
                    anyhow::bail!("voice session unexpectedly ended: {message}");
                }
            }
            anyhow::bail!("voice signaling task exited while waiting for event")
        })
        .await
        .context("voice event timed out")?
    }

    async fn share(&mut self) -> Result<ScreenShare> {
        match self
            .event_matching(|e| matches!(e, VoiceEvent::ScreenState { share: Some(_), .. }))
            .await?
        {
            VoiceEvent::ScreenState {
                share: Some(share), ..
            } => Ok(share),
            _ => unreachable!(),
        }
    }

    async fn watch_state(&mut self, share_id: &str, watching: bool) -> Result<()> {
        self.event_matching(|e| {
            matches!(e, VoiceEvent::ScreenState { share: Some(share), watching: current }
            if share.id == share_id && current.as_deref() == watching.then_some(share_id))
        })
        .await?;
        Ok(())
    }

    async fn cleared(&mut self) -> Result<()> {
        self.event_matching(|e| {
            matches!(
                e,
                VoiceEvent::ScreenState {
                    share: None,
                    watching: None
                }
            )
        })
        .await?;
        Ok(())
    }

    async fn rejected(&mut self) -> Result<String> {
        match self
            .event_matching(|e| matches!(e, VoiceEvent::ScreenError { .. }))
            .await?
        {
            VoiceEvent::ScreenError { message } => Ok(message),
            _ => unreachable!(),
        }
    }

    async fn camera_state(
        &mut self,
        mut predicate: impl FnMut(&[CameraInfo], &Option<String>) -> bool,
    ) -> Result<(Vec<CameraInfo>, Option<String>)> {
        let event = self
            .event_matching(|event| match event {
                VoiceEvent::CameraState { cameras, watching } => predicate(cameras, watching),
                _ => false,
            })
            .await?;
        match event {
            VoiceEvent::CameraState { cameras, watching } => Ok((cameras, watching)),
            _ => unreachable!(),
        }
    }

    async fn camera_error(&mut self) -> Result<String> {
        match self
            .event_matching(|e| matches!(e, VoiceEvent::CameraError { .. }))
            .await?
        {
            VoiceEvent::CameraError { message } => Ok(message),
            _ => unreachable!(),
        }
    }

    async fn ended(&mut self, reason: &str) -> Result<()> {
        let event = self
            .event_matching(|e| matches!(e, VoiceEvent::Ended { .. }))
            .await?;
        assert!(matches!(event, VoiceEvent::Ended { message } if message.contains(reason)));
        Ok(())
    }

    async fn keyframe_requested(&self) -> Result<()> {
        let sender = self.screen_sender.as_ref().context("not a publisher")?;
        time::timeout(WAIT, async {
            loop {
                let (packets, _) = sender.read_rtcp().await?;
                if packets
                    .iter()
                    .any(|packet| packet.as_any().is::<PictureLossIndication>())
                {
                    return Ok(());
                }
            }
        })
        .await
        .context("late viewer did not request a VP8 keyframe")?
    }

    async fn video_packet(&mut self, id: &str, payload: Bytes, marker: bool) -> Result<()> {
        let mut header = Header {
            version: 2,
            sequence_number: self.sequence,
            timestamp: self.timestamp,
            marker,
            ..Default::default()
        };
        header.set_extension(
            self.screen_extension
                .context("no negotiated sender extension")?,
            Bytes::copy_from_slice(Uuid::parse_str(id)?.as_bytes()),
        )?;
        self.screen_track
            .as_ref()
            .context("not a publisher")?
            .write_rtp(&Packet { header, payload })
            .await?;
        self.sequence = self.sequence.wrapping_add(1);
        Ok(())
    }

    async fn frame(&mut self, id: &str, split: bool) -> Result<()> {
        if split {
            self.video_packet(id, Bytes::from_static(&KEYFRAME[..16]), false)
                .await?;
            let mut tail = vec![0]; // Continuation of partition zero.
            tail.extend_from_slice(&KEYFRAME[16..]);
            self.video_packet(id, Bytes::from(tail), true).await?;
        } else {
            self.video_packet(id, Bytes::from_static(KEYFRAME), true)
                .await?;
        }
        self.timestamp = self.timestamp.wrapping_add(6000);
        Ok(())
    }

    async fn camera_packet(&mut self, id: &str, payload: Bytes, marker: bool) -> Result<()> {
        let mut header = Header {
            version: 2,
            sequence_number: self.camera_sequence,
            timestamp: self.camera_timestamp,
            marker,
            ..Default::default()
        };
        header.set_extension(
            self.camera_extension
                .context("no negotiated camera sender extension")?,
            Bytes::copy_from_slice(Uuid::parse_str(id)?.as_bytes()),
        )?;
        self.camera_track
            .as_ref()
            .context("not a camera publisher")?
            .write_rtp(&Packet { header, payload })
            .await?;
        self.camera_sequence = self.camera_sequence.wrapping_add(1);
        Ok(())
    }

    async fn camera_frame(&mut self, id: &str) -> Result<()> {
        self.camera_packet(id, Bytes::from_static(KEYFRAME), true)
            .await?;
        self.camera_timestamp = self.camera_timestamp.wrapping_add(6000);
        Ok(())
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.signaling.abort();
        let peer = Arc::clone(&self.peer);
        tokio::spawn(async move {
            let _ = peer.close().await;
        });
    }
}

async fn add_send_track(
    peer: &RTCPeerConnection,
    track: Arc<dyn TrackLocal + Send + Sync>,
) -> Result<Arc<RTCRtpSender>> {
    let transceiver = peer
        .add_transceiver_from_track(
            track,
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Sendonly,
                send_encodings: vec![],
            }),
        )
        .await?;
    Ok(transceiver.sender().await)
}

async fn audio_flows(from: &Client, member: &Member, to: &mut Client) -> Result<()> {
    while to.audio.try_recv().is_ok() {}
    time::timeout(WAIT, async {
        let mut pace = time::interval(Duration::from_millis(20));
        loop {
            tokio::select! {
                _ = pace.tick() => from.microphone.write_sample(&Sample {
                    data: Bytes::from_static(OPUS), duration: Duration::from_millis(20), ..Default::default()
                }).await?,
                packet = to.audio.recv() => {
                    let (track_id, payload) = packet.context("audio receiver dropped")?;
                    if track_id == member.id {
                        assert_eq!(payload.as_ref(), OPUS);
                        return Ok(());
                    }
                }
            }
        }
    }).await.with_context(|| format!("no forwarded Opus from {}", member.name))?
}

async fn video_flows(from: &mut Client, id: &str, to: &mut Client) -> Result<u32> {
    let mut first = time::timeout(WAIT, async {
        let mut pace = time::interval(Duration::from_millis(67));
        loop {
            tokio::select! {
                biased;
                packet = to.video.recv() => return packet.context("video receiver dropped"),
                _ = pace.tick() => from.frame(id, false).await?,
            }
        }
    })
    .await
    .context("no forwarded VP8")??;
    // Hold the frame cadence even on loopback; the split keyframe exercises both marker values.
    time::sleep(Duration::from_millis(67)).await;
    from.frame(id, true).await?;
    let start = time::timeout(WAIT, async {
        loop {
            let packet = to.video.recv().await.context("no first VP8 fragment")?;
            if !packet.header.marker {
                return Ok::<_, anyhow::Error>(packet);
            }
            assert_eq!(packet.payload.as_ref(), KEYFRAME);
            first = packet;
        }
    })
    .await??;
    let end = time::timeout(WAIT, to.video.recv())
        .await?
        .context("no last VP8 fragment")?;
    assert_eq!(first.payload.as_ref(), KEYFRAME);
    assert_eq!(start.payload.as_ref(), &KEYFRAME[..16]);
    assert_eq!(end.payload[0], 0);
    assert_eq!(&end.payload[1..], &KEYFRAME[16..]);
    assert!(first.header.marker && !start.header.marker && end.header.marker);
    assert_eq!(
        start.header.timestamp.wrapping_sub(first.header.timestamp),
        6000
    );
    assert_eq!(end.header.timestamp, start.header.timestamp);
    let ext = to
        .screen_extension
        .context("no negotiated receiver extension")?;
    let ssrc = start.header.ssrc;
    for packet in [first, start, end] {
        assert_eq!(
            packet.header.get_extension(ext).as_deref(),
            Some(Uuid::parse_str(id)?.as_bytes().as_slice())
        );
    }
    Ok(ssrc)
}

async fn video_blocked(from: &mut Client, id: &str, to: &mut Client) -> Result<()> {
    for _ in 0..3 {
        from.frame(id, false).await?;
        assert!(
            time::timeout(Duration::from_millis(75), to.video.recv())
                .await
                .is_err(),
            "unsubscribed or stale RTP leaked to peer"
        );
    }
    Ok(())
}

async fn camera_flows(from: &mut Client, id: &str, to: &mut Client) -> Result<()> {
    let packet = time::timeout(WAIT, async {
        let mut pace = time::interval(Duration::from_millis(20));
        loop {
            tokio::select! {
                packet = to.camera_video.recv() => return packet.context("camera receiver dropped"),
                _ = pace.tick() => from.camera_frame(id).await?,
            }
        }
    })
    .await
    .context("no forwarded camera VP8")??;
    assert_eq!(packet.payload.as_ref(), KEYFRAME);
    assert!(packet.header.marker);
    let ext = to
        .camera_extension
        .context("no negotiated camera receiver extension")?;
    assert_eq!(
        packet.header.get_extension(ext).as_deref(),
        Some(Uuid::parse_str(id)?.as_bytes().as_slice())
    );
    Ok(())
}

async fn camera_blocked(from: &mut Client, id: &str, to: &mut Client) -> Result<()> {
    tokio::time::sleep(Duration::from_millis(100)).await;
    while to.camera_video.try_recv().is_ok() {}
    for _ in 0..3 {
        from.camera_frame(id).await?;
        assert!(
            time::timeout(Duration::from_millis(75), to.camera_video.recv())
                .await
                .is_err(),
            "unsubscribed or stale camera RTP leaked to peer"
        );
    }
    Ok(())
}

#[tokio::test]
async fn screen_relay_authenticates_arbitrates_and_revokes_media() -> Result<()> {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        return Ok(());
    };
    let store = Store::connect(&url)
        .await
        .context("connect to test DATABASE_URL")?;
    let (presence, _) = broadcast::channel(64);
    let state = Arc::new(AppState {
        store,
        server_name: "screen relay test".into(),
        text: TextState::new(None, presence.clone()),
        voice: Some(test_voice_state(presence).await),
        attachments: RwLock::new(AttachmentLimits::default()),
        previews: PreviewConfig::disabled(),
        hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        dummy_hash: String::new(),
    });
    let app = Router::new()
        .route("/v1/voice", get(upgrade))
        .route("/v1/admin/members/{id}", delete(admin_remove))
        .route("/v1/admin/channels/{id}/archive", post(channels::archive))
        .route("/v1/admin/channels/{id}/restore", post(channels::restore))
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    // Abort the listener on assertion failure as well as on successful teardown.
    let mut server = tokio::task::JoinSet::new();
    server.spawn(async move { axum::serve(listener, app).await });
    let store = &state.store;
    let room = store
        .create_channel(&format!("screen {}", Uuid::new_v4()), ChannelKind::Voice)
        .await?
        .id;
    let other_room = store
        .create_channel(&format!("other {}", Uuid::new_v4()), ChannelKind::Voice)
        .await?
        .id;
    let a = member(store, "pub-a").await?;
    let b = member(store, "pub-b").await?;
    let watcher = member(store, "watcher").await?;
    let old = member(store, "legacy").await?;
    let outsider = member(store, "outsider").await?;
    assert!(matches!(
        store.set_admin_by_id(old.id.parse()?, true).await?,
        AdminOutcome::Done
    ));
    // Even with an SDP answer outstanding, every rejected screen command gets a response.
    let mut early = socket(addr, &a, &room, Some(BOTH)).await?;
    assert!(matches!(
        time::timeout(WAIT, event(&mut early)).await??,
        Some(VoiceEvent::Offer { .. })
    ));
    for _ in 0..12 {
        send(&mut early, &VoiceRequest::StartScreenShare).await?;
    }
    for _ in 0..12 {
        assert!(matches!(
            time::timeout(WAIT, event(&mut early)).await??,
            Some(VoiceEvent::ScreenError { message }) if message.contains("not been negotiated")
        ));
    }
    send(&mut early, &VoiceRequest::Leave).await?;

    let (mut a_client, mut b_client, mut viewer, mut legacy, mut outside) = tokio::try_join!(
        Client::join(addr, &a, &room, Some(BOTH)),
        Client::join(addr, &b, &room, Some(PUBLISH)),
        Client::join(addr, &watcher, &room, Some(WATCH)),
        Client::join(addr, &old, &room, None),
        Client::join(addr, &outsider, &other_room, Some(WATCH)),
    )?;
    // Forwarded audio synchronizes with server-side activation, not just client ICE.
    audio_flows(&a_client, &a, &mut legacy).await?;
    audio_flows(&b_client, &b, &mut legacy).await?;
    audio_flows(&viewer, &watcher, &mut legacy).await?;
    outside.cleared().await?;
    legacy.request(VoiceRequest::StartScreenShare)?;
    assert!(legacy.rejected().await?.contains("did not opt into"));
    audio_flows(&b_client, &b, &mut legacy).await?;

    a_client.request(VoiceRequest::StartScreenShare)?;
    b_client.request(VoiceRequest::StartScreenShare)?;
    let share = viewer.share().await?;
    let (winner, source, loser, runner_up) = if share.member_id == a.id {
        (&a, &mut a_client, &b, &mut b_client)
    } else {
        (&b, &mut b_client, &a, &mut a_client)
    };
    assert_eq!(share.member_id, winner.id);
    assert_eq!(share.display_name, winner.name);
    assert_eq!(source.share().await?.id, share.id);
    assert!(
        runner_up
            .rejected()
            .await?
            .to_lowercase()
            .contains("already sharing")
    );

    outside.request(VoiceRequest::WatchScreenShare {
        share_id: share.id.clone(),
    })?;
    assert!(matches!(
        time::timeout(WAIT, outside.events.recv()).await?,
        Some(VoiceEvent::ScreenError { message }) if message.contains("no longer available")
    ));
    video_blocked(source, &share.id, &mut viewer).await?;
    viewer.request(VoiceRequest::WatchScreenShare {
        share_id: share.id.clone(),
    })?;
    viewer.watch_state(&share.id, true).await?;
    source.keyframe_requested().await?;
    video_blocked(runner_up, &share.id, &mut viewer).await?;
    video_blocked(source, &share.id, &mut outside).await?;
    video_blocked(source, &share.id, &mut legacy).await?;
    assert!(
        matches!(
            legacy.events.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ),
        "old client received a new signaling event"
    );
    // Consume the live viewer's copies of the negative-test probes before unwatching.
    let ssrc = video_flows(source, &share.id, &mut viewer).await?;
    // Skip a sequence number and send an interframe. The viewer needs a new keyframe.
    source.sequence = source.sequence.wrapping_add(1);
    source
        .video_packet(&share.id, Bytes::from_static(&[0x10, 0x01]), true)
        .await?;
    source.timestamp = source.timestamp.wrapping_add(6000);
    source.keyframe_requested().await?;
    assert!(
        viewer.video.try_recv().is_err(),
        "interframe forwarded after RTP loss"
    );
    for _ in 0..4 {
        viewer
            .peer
            .write_rtcp(&[Box::new(PictureLossIndication {
                sender_ssrc: 0,
                media_ssrc: ssrc,
            })])
            .await?;
    }
    assert!(
        time::timeout(Duration::from_millis(200), source.keyframe_requested())
            .await
            .is_err(),
        "PLI burst was not coalesced"
    );
    source.keyframe_requested().await?;

    let stalled_member = member(store, "stalled").await?;
    let mut stalled = Client::join(addr, &stalled_member, &room, Some(WATCH)).await?;
    assert_eq!(stalled.share().await?.id, share.id);
    stalled.request(VoiceRequest::WatchScreenShare {
        share_id: share.id.clone(),
    })?;
    stalled.watch_state(&share.id, true).await?;
    video_flows(source, &share.id, &mut viewer).await?;
    audio_flows(source, winner, &mut viewer).await?;
    assert_eq!(stalled.video.len(), stalled.video.max_capacity());
    stalled.request(VoiceRequest::Leave)?;

    let late_member = member(store, "late").await?;
    let mut late = Client::join(addr, &late_member, &room, Some(WATCH)).await?;
    assert_eq!(late.share().await?.id, share.id);
    late.request(VoiceRequest::WatchScreenShare {
        share_id: share.id.clone(),
    })?;
    late.watch_state(&share.id, true).await?;
    viewer.request(VoiceRequest::UnwatchScreenShare {
        share_id: share.id.clone(),
    })?;
    viewer.watch_state(&share.id, false).await?;
    video_flows(source, &share.id, &mut late).await?;
    video_blocked(source, &share.id, &mut viewer).await?;
    late.request(VoiceRequest::Leave)?;
    audio_flows(source, winner, &mut viewer).await?;
    viewer.request(VoiceRequest::WatchScreenShare {
        share_id: share.id.clone(),
    })?;
    viewer.watch_state(&share.id, true).await?;
    video_flows(source, &share.id, &mut viewer).await?;
    source.request(VoiceRequest::StopScreenShare {
        share_id: share.id.clone(),
    })?;
    viewer.cleared().await?;
    video_blocked(source, &share.id, &mut viewer).await?;

    source.request(VoiceRequest::StartScreenShare)?;
    let fresh = viewer.share().await?;
    assert_ne!(fresh.id, share.id);
    viewer.request(VoiceRequest::WatchScreenShare {
        share_id: share.id.clone(),
    })?;
    viewer.rejected().await?;
    source.request(VoiceRequest::StopScreenShare {
        share_id: share.id.clone(),
    })?;
    source.rejected().await?;
    viewer.request(VoiceRequest::WatchScreenShare {
        share_id: fresh.id.clone(),
    })?;
    viewer.watch_state(&fresh.id, true).await?;
    video_blocked(source, &share.id, &mut viewer).await?;
    video_flows(source, &fresh.id, &mut viewer).await?;
    audio_flows(source, winner, &mut viewer).await?;

    let http = reqwest::Client::builder().timeout(WAIT).build()?;
    http.delete(format!("http://{addr}/v1/admin/members/{}", winner.id))
        .bearer_auth(&old.token)
        .send()
        .await?
        .error_for_status()?;
    source.ended("removed").await?;
    viewer.cleared().await?;
    assert!(
        time::timeout(Duration::from_millis(225), viewer.video.recv())
            .await
            .is_err()
    );
    audio_flows(runner_up, loser, &mut viewer).await?;

    runner_up.request(VoiceRequest::StartScreenShare)?;
    let replaced = viewer.share().await?;
    viewer.request(VoiceRequest::WatchScreenShare {
        share_id: replaced.id.clone(),
    })?;
    viewer.watch_state(&replaced.id, true).await?;
    video_flows(runner_up, &replaced.id, &mut viewer).await?;
    let mut replacement = Client::join(addr, loser, &room, Some(PUBLISH)).await?;
    runner_up.ended("another voice session").await?;
    viewer.cleared().await?;
    assert!(
        time::timeout(Duration::from_millis(225), viewer.video.recv())
            .await
            .is_err()
    );
    audio_flows(&replacement, loser, &mut viewer).await?;

    replacement.request(VoiceRequest::StartScreenShare)?;
    let archived = viewer.share().await?;
    viewer.request(VoiceRequest::WatchScreenShare {
        share_id: archived.id.clone(),
    })?;
    viewer.watch_state(&archived.id, true).await?;
    video_flows(&mut replacement, &archived.id, &mut viewer).await?;
    http.post(format!("http://{addr}/v1/admin/channels/{room}/archive"))
        .bearer_auth(&old.token)
        .send()
        .await?
        .error_for_status()?;
    viewer.ended("archived").await?;
    replacement.ended("archived").await?;
    assert!(
        time::timeout(Duration::from_millis(225), viewer.video.recv())
            .await
            .is_err()
    );
    let mut denied = socket(addr, &watcher, &room, Some(WATCH)).await?;
    assert!(
        matches!(time::timeout(WAIT, event(&mut denied)).await??, Some(VoiceEvent::Ended { message }) if message.contains("archived"))
    );
    http.post(format!("http://{addr}/v1/admin/channels/{room}/restore"))
        .bearer_auth(&old.token)
        .send()
        .await?
        .error_for_status()?;
    let mut restored = Client::join(addr, &watcher, &room, Some(WATCH)).await?;
    restored.cleared().await?;
    restored.request(VoiceRequest::WatchScreenShare {
        share_id: archived.id,
    })?;
    restored.rejected().await?;
    let mut publisher = Client::join(addr, loser, &room, Some(PUBLISH)).await?;
    publisher.request(VoiceRequest::StartScreenShare)?;
    let share = restored.share().await?;
    restored.request(VoiceRequest::WatchScreenShare {
        share_id: share.id.clone(),
    })?;
    restored.watch_state(&share.id, true).await?;
    video_flows(&mut publisher, &share.id, &mut restored).await?;
    publisher.request(VoiceRequest::Leave)?;
    restored.cleared().await?;
    assert!(
        time::timeout(Duration::from_millis(225), restored.video.recv())
            .await
            .is_err()
    );
    Ok(())
}

#[tokio::test]
async fn camera_relay_publishes_watches_and_stops_without_audio_loss() -> Result<()> {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        return Ok(());
    };
    let store = Store::connect(&url)
        .await
        .context("connect to test DATABASE_URL")?;
    let (presence, _) = broadcast::channel(64);
    let state = Arc::new(AppState {
        store,
        server_name: "camera relay test".into(),
        text: TextState::new(None, presence.clone()),
        voice: Some(test_voice_state(presence).await),
        attachments: RwLock::new(AttachmentLimits::default()),
        previews: PreviewConfig::disabled(),
        hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        dummy_hash: String::new(),
    });
    let app = Router::new()
        .route("/v1/voice", get(upgrade))
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut server = tokio::task::JoinSet::new();
    server.spawn(async move { axum::serve(listener, app).await });
    let store = &state.store;
    let room = store
        .create_channel(&format!("camera {}", Uuid::new_v4()), ChannelKind::Voice)
        .await?
        .id;
    let publisher_member = member(store, "cam-pub").await?;
    let watcher_member = member(store, "cam-watch").await?;
    let mut publisher =
        Client::join_with_camera(addr, &publisher_member, &room, Some(BOTH), CAMERA).await?;
    let mut watcher = Client::join_camera(addr, &watcher_member, &room, CAMERA).await?;

    audio_flows(&publisher, &publisher_member, &mut watcher).await?;

    // Camera and screen publishing are mutually exclusive for the same member.
    publisher.request(VoiceRequest::StartCamera)?;
    let (cameras, _) = watcher
        .camera_state(|cameras, watching| {
            cameras.len() == 1
                && cameras[0].member_id == publisher_member.id.as_str()
                && watching.is_none()
        })
        .await?;
    let first_camera = cameras[0].clone();
    assert_eq!(first_camera.display_name, publisher_member.name);
    publisher.request(VoiceRequest::StartScreenShare)?;
    assert!(
        publisher
            .rejected()
            .await?
            .to_lowercase()
            .contains("stop your camera")
    );
    publisher.request(VoiceRequest::StopCamera {
        camera_id: first_camera.id.clone(),
    })?;
    watcher
        .camera_state(|cameras, watching| cameras.is_empty() && watching.is_none())
        .await?;
    publisher.request(VoiceRequest::StartScreenShare)?;
    let screen = publisher.share().await?;
    publisher.request(VoiceRequest::StartCamera)?;
    assert!(
        publisher
            .camera_error()
            .await?
            .to_lowercase()
            .contains("stop sharing your screen")
    );
    publisher.request(VoiceRequest::StopScreenShare {
        share_id: screen.id,
    })?;
    publisher.cleared().await?;

    publisher.request(VoiceRequest::StartCamera)?;
    let (cameras, _) = watcher
        .camera_state(|cameras, watching| {
            cameras.len() == 1
                && cameras[0].member_id == publisher_member.id.as_str()
                && watching.is_none()
        })
        .await?;
    let camera = cameras[0].clone();
    assert_ne!(camera.id, first_camera.id);
    watcher.request(VoiceRequest::WatchCamera {
        camera_id: camera.id.clone(),
    })?;
    watcher
        .camera_state(|cameras, watching| {
            cameras.len() == 1
                && cameras[0].id == camera.id
                && watching.as_deref() == Some(camera.id.as_str())
        })
        .await?;
    camera_flows(&mut publisher, &camera.id, &mut watcher).await?;
    audio_flows(&publisher, &publisher_member, &mut watcher).await?;

    watcher.request(VoiceRequest::UnwatchCamera {
        camera_id: camera.id.clone(),
    })?;
    watcher
        .camera_state(|cameras, watching| {
            cameras.len() == 1 && cameras[0].id == camera.id && watching.is_none()
        })
        .await?;
    camera_blocked(&mut publisher, &camera.id, &mut watcher).await?;
    watcher.request(VoiceRequest::UnwatchCamera {
        camera_id: camera.id.clone(),
    })?;
    assert!(
        watcher
            .camera_error()
            .await?
            .to_lowercase()
            .contains("not watching")
    );

    watcher.request(VoiceRequest::WatchCamera {
        camera_id: camera.id.clone(),
    })?;
    watcher
        .camera_state(|cameras, watching| {
            cameras.len() == 1
                && cameras[0].id == camera.id
                && watching.as_deref() == Some(camera.id.as_str())
        })
        .await?;
    camera_flows(&mut publisher, &camera.id, &mut watcher).await?;
    publisher.request(VoiceRequest::StopCamera {
        camera_id: camera.id.clone(),
    })?;
    watcher
        .camera_state(|cameras, watching| cameras.is_empty() && watching.is_none())
        .await?;
    camera_blocked(&mut publisher, &camera.id, &mut watcher).await?;
    audio_flows(&publisher, &publisher_member, &mut watcher).await?;

    publisher.request(VoiceRequest::StartCamera)?;
    let (cameras, _) = watcher
        .camera_state(|cameras, _| {
            cameras.len() == 1 && cameras[0].member_id == publisher_member.id.as_str()
        })
        .await?;
    let restarted = cameras[0].clone();
    assert_ne!(restarted.id, camera.id);
    watcher.request(VoiceRequest::WatchCamera {
        camera_id: restarted.id.clone(),
    })?;
    watcher
        .camera_state(|cameras, watching| {
            cameras.len() == 1
                && cameras[0].id == restarted.id
                && watching.as_deref() == Some(restarted.id.as_str())
        })
        .await?;
    camera_flows(&mut publisher, &restarted.id, &mut watcher).await?;
    publisher.request(VoiceRequest::Leave)?;
    watcher
        .camera_state(|cameras, watching| cameras.is_empty() && watching.is_none())
        .await?;
    assert!(
        !watcher.signaling.is_finished(),
        "publisher leave ended the watcher's voice session"
    );

    drop((publisher, watcher));
    server.abort_all();
    Ok(())
}

#[tokio::test]
async fn e2ee_roster_and_opaque_key_material_relay_between_clients() -> Result<()> {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        return Ok(());
    };
    let store = Store::connect(&url)
        .await
        .context("connect to test DATABASE_URL")?;
    let (presence, _) = broadcast::channel(64);
    let state = Arc::new(AppState {
        store,
        server_name: "e2ee relay test".into(),
        text: TextState::new(None, presence.clone()),
        voice: Some(test_voice_state(presence).await),
        attachments: RwLock::new(AttachmentLimits::default()),
        previews: PreviewConfig::disabled(),
        hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        dummy_hash: String::new(),
    });
    let app = Router::new()
        .route("/v1/voice", get(upgrade))
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let room = state
        .store
        .create_channel(&format!("e2ee {}", Uuid::new_v4()), ChannelKind::Voice)
        .await?
        .id;
    let ann = member(&state.store, "e2ee-a").await?;
    let bob = member(&state.store, "e2ee-b").await?;
    let (mut ann_client, mut bob_client) = tokio::try_join!(
        Client::join_e2ee(addr, &ann, &room, None),
        Client::join_e2ee(addr, &bob, &room, None)
    )?;

    async fn roster(client: &mut Client) -> Result<(u64, Vec<voice_protocol::E2eeMember>, String)> {
        match client
            .event_matching(|event| {
                matches!(event, VoiceEvent::E2eeRoster { members, .. } if members.len() == 2)
            })
            .await?
        {
            VoiceEvent::E2eeRoster {
                version,
                members,
                leader,
            } => Ok((version, members, leader.context("missing leader")?)),
            _ => unreachable!(),
        }
    }

    let (ann_version, ann_members, ann_leader) = roster(&mut ann_client).await?;
    let (bob_version, bob_members, bob_leader) = roster(&mut bob_client).await?;
    assert_eq!(ann_version, bob_version);
    assert_eq!(ann_members, bob_members);
    assert_eq!(ann_leader, bob_leader);
    let version = ann_version;
    let leader = ann_leader;

    let (leader_client, publisher, publisher_id) = if leader == ann.id {
        (&mut ann_client, &mut bob_client, bob.id.clone())
    } else {
        (&mut bob_client, &mut ann_client, ann.id.clone())
    };
    let package = vec![0x11, 0x22, 0x33];
    publisher.request(VoiceRequest::E2eeKeyPackage {
        version,
        package: package.clone(),
    })?;
    let relayed = leader_client
        .event_matching(|event| matches!(event, VoiceEvent::E2eeKeyPackage { .. }))
        .await?;
    assert!(matches!(
        relayed,
        VoiceEvent::E2eeKeyPackage { version: v, member_id, package: p }
            if v == version && member_id == publisher_id && p == package
    ));

    let welcome = vec![0x44, 0x55, 0x66];
    let sorted_members: Vec<String> = ann_members.iter().map(|m| m.member_id.clone()).collect();
    leader_client.request(VoiceRequest::E2eeWelcome {
        version,
        members: sorted_members.clone(),
        welcome: welcome.clone(),
    })?;
    let relayed = publisher
        .event_matching(|event| matches!(event, VoiceEvent::E2eeWelcome { .. }))
        .await?;
    assert!(matches!(
        relayed,
        VoiceEvent::E2eeWelcome { version: v, from, members: m, welcome: w }
            if v == version
                && from == leader
                && m == sorted_members
                && w == welcome
    ));

    // A legacy participant cannot enter an encrypted call once E2EE is active.
    let carol = member(&state.store, "e2ee-c").await?;
    let mut legacy = socket(addr, &carol, &room, None).await?;
    let outcome = time::timeout(WAIT, event(&mut legacy)).await??;
    assert!(
        !matches!(outcome, Some(VoiceEvent::Offer { .. })),
        "legacy participant was offered encrypted media: {outcome:?}"
    );

    drop((ann_client, bob_client));
    server.abort();
    Ok(())
}

#[tokio::test]
async fn pushed_access_changes_end_live_voice_sessions() -> Result<()> {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        return Ok(());
    };
    let store = Store::connect(&url)
        .await
        .context("connect to test DATABASE_URL")?;
    let (presence, _) = broadcast::channel(64);
    let state = Arc::new(AppState {
        store,
        server_name: "voice push test".into(),
        text: TextState::new(None, presence.clone()),
        voice: Some(test_voice_state(presence).await),
        attachments: RwLock::new(AttachmentLimits::default()),
        previews: PreviewConfig::disabled(),
        hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        dummy_hash: String::new(),
    });
    let app = Router::new()
        .route("/v1/voice", get(upgrade))
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let updates = state.store.listen_text().await?;
    let forwarding = tokio::spawn(crate::http::text::forward_live(Arc::clone(&state), updates));

    let room = state
        .store
        .create_channel(&format!("push {}", Uuid::new_v4()), ChannelKind::Voice)
        .await?
        .id;

    let rotated = member(&state.store, "push-rot").await?;
    let mut rotated_client = Client::join(addr, &rotated, &room, None).await?;
    let reset_token = Secret::generate().map_err(|err| anyhow::anyhow!("reset token: {err}"))?;
    let new_session = Secret::generate().map_err(|err| anyhow::anyhow!("session: {err}"))?;
    state
        .store
        .issue_password_reset(Uuid::parse_str(&rotated.id)?, &reset_token.digest, 1)
        .await?;
    let reset = state
        .store
        .reset_password(
            &rotated.name,
            &reset_token.digest,
            "$argon2id$test-hash".into(),
            &new_session.digest,
        )
        .await?;
    assert!(matches!(reset, crate::store::ResetOutcome::Reset(_)));
    rotated_client.ended("session has ended").await?;

    let watcher = member(&state.store, "push-watch").await?;
    let mut watching = Client::join(addr, &watcher, &room, None).await?;
    let archived = state
        .store
        .set_channel_archived(Uuid::parse_str(&room)?, true)
        .await?;
    assert!(archived.is_some());
    watching.ended("archived").await?;

    forwarding.abort();
    server.abort();
    Ok(())
}
