mod camera;
mod e2ee;
mod screen;
mod sync;
pub(crate) use camera::CameraView;
pub(crate) use e2ee::E2eeView;
pub(crate) use screen::ScreenView;

use std::{
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8},
    },
    time::{Duration, SystemTime},
};

use futures_util::{SinkExt, StreamExt};
use tokio::{
    net::TcpStream,
    sync::{mpsc, oneshot, watch},
    task::{JoinHandle, JoinSet},
    time::{self, Instant},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{
        Error, Message,
        client::IntoClientRequest,
        http::{HeaderName, HeaderValue, StatusCode, header::AUTHORIZATION},
        protocol::WebSocketConfig,
    },
};
use url::Url;
use uuid::Uuid;
use voice_protocol::{
    APP_VERSION, CAMERA_RTP_EXTENSION, CLIENT_VERSION_HEADER, CameraCapabilities, ErrorResponse,
    PROTOCOL_HEADER, PROTOCOL_VERSION, ScreenCapabilities, VoiceEvent, VoiceRequest,
    media_stats::{LegStats, ListenerQuality, ReceiverReportBlock, audio_stats_enabled},
};
use webrtc::{
    api::{
        APIBuilder,
        interceptor_registry::configure_rtcp_reports,
        media_engine::{MIME_TYPE_OPUS, MIME_TYPE_VP8, MediaEngine},
        setting_engine::SettingEngine,
    },
    ice::{mdns::MulticastDnsMode, network_type::NetworkType},
    interceptor::registry::Registry,
    media::Sample,
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        peer_connection_state::RTCPeerConnectionState,
        sdp::session_description::RTCSessionDescription,
    },
    rtcp::{
        packet::Packet as RtcpPacket,
        receiver_report::ReceiverReport,
        transport_feedbacks::transport_layer_cc::{
            PacketStatusChunk, SymbolTypeTcc, TransportLayerCc,
        },
    },
    rtp_transceiver::{
        RTCPFeedback, RTCRtpTransceiver, RTCRtpTransceiverInit, TYPE_RTCP_FB_NACK,
        TYPE_RTCP_FB_TRANSPORT_CC,
        rtp_codec::{
            RTCRtpCodecCapability, RTCRtpCodecParameters, RTCRtpHeaderExtensionCapability,
            RTPCodecType,
        },
        rtp_receiver::RTCRtpReceiver,
        rtp_sender::RTCRtpSender,
        rtp_transceiver_direction::RTCRtpTransceiverDirection,
    },
    sdp::extmap::TRANSPORT_CC_URI,
    track::{
        track_local::{
            track_local_static_rtp::TrackLocalStaticRTP,
            track_local_static_sample::TrackLocalStaticSample,
        },
        track_remote::TrackRemote,
    },
};

use crate::{
    audio::{self, AudioSettings, CaptureMode, CaptureSetting},
    profile::SavedMembership,
    screen_capture::{ScreenQuality, ScreenSource},
};

const IO_TIMEOUT: Duration = Duration::from_secs(5);
const UDP_TIMEOUT: Duration = Duration::from_secs(12);
const DISCONNECT_GRACE: Duration = Duration::from_secs(5);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);
const PING_INTERVAL: Duration = Duration::from_secs(8);
const IDLE_TIMEOUT: Duration = Duration::from_secs(20);
const PACKET_DURATION: Duration = Duration::from_millis(20);
const MAX_ENCODED_AGE: Duration = Duration::from_millis(100);
const AUDIO_WRITE_TIMEOUT: Duration = Duration::from_millis(100);
const STATS_LOG_INTERVAL: Duration = Duration::from_secs(5);
const QUALITY_INTERVAL: Duration = Duration::from_millis(200);
const RTC_SETUP: &str = "Could not set up WebRTC voice with this server.";
const SIGNAL_CLOSED: &str = "The voice connection closed. Join a voice channel to try again.";
const SIGNAL_STALLED: &str = "The server did not respond to voice signaling in time.";
const SIGNAL_UNEXPECTED: &str = "The server sent an unexpected voice response.";
const UDP_UNAVAILABLE: &str = "Could not establish voice over UDP. Check your network or ask the host to check the server’s UDP media port.";
const UDP_LOST: &str = "The UDP voice connection was lost. Join a voice channel to try again.";

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;
type AudioStartup = JoinHandle<Result<audio::Session, String>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteOutcome {
    Written,
    TimedOut,
    Failed,
}

async fn write_with_timeout<F, E>(write_timeout: Duration, write: F) -> WriteOutcome
where
    F: Future<Output = Result<(), E>>,
{
    match time::timeout(write_timeout, write).await {
        Ok(Ok(())) => WriteOutcome::Written,
        Ok(Err(_)) => WriteOutcome::Failed,
        Err(_) => WriteOutcome::TimedOut,
    }
}

fn handle_write_outcome(
    outcome: WriteOutcome,
    write_timeout: Duration,
    timed_out_writes: &mut u64,
    connection: &mut ConnectionHealth,
    now: Instant,
) {
    match outcome {
        WriteOutcome::Written => connection.clear_write_failure(),
        WriteOutcome::TimedOut => {
            *timed_out_writes = timed_out_writes.saturating_add(1);
            if *timed_out_writes == 1 || *timed_out_writes % 50 == 0 {
                log::warn!(
                    "Dropped a microphone frame after {write_timeout:?} without completing the media write ({} misses)",
                    *timed_out_writes
                );
            }
        }
        WriteOutcome::Failed => {
            // A UDP write can fail before ICE reports the interruption.
            if let ConnectionHealth::Connected(retry_until) = connection {
                retry_until.get_or_insert(now + DISCONNECT_GRACE);
            }
        }
    }
}

fn can_send_capture(setting: CaptureSetting, revision: u64, age: Duration) -> bool {
    setting.mode == CaptureMode::Sending && setting.revision == revision && age <= MAX_ENCODED_AGE
}

pub enum Command {
    Join {
        id: Uuid,
        channel_id: String,
        member_id: Option<Uuid>,
    },
    SetCapture {
        id: Uuid,
        mode: CaptureMode,
    },
    SetDeafened {
        id: Uuid,
        deafened: bool,
    },
    WatchScreen {
        id: Uuid,
        share_id: String,
    },
    StopWatchingScreen {
        id: Uuid,
    },
    StartScreenShare {
        id: Uuid,
        source: ScreenSource,
        quality: ScreenQuality,
    },
    StopScreenShare {
        id: Uuid,
    },
    StartCamera {
        id: Uuid,
        device_id: Option<String>,
        quality: crate::camera_capture::CameraQuality,
    },
    StopCamera {
        id: Uuid,
    },
    WatchCamera {
        id: Uuid,
        camera_id: String,
    },
    StopWatchingCamera {
        id: Uuid,
    },
    Leave {
        id: Uuid,
    },
}

pub enum Update {
    Connected,
    MicrophoneError(Option<String>),
    Screen(watch::Receiver<ScreenView>),
    Camera(watch::Receiver<CameraView>),
    E2ee(watch::Receiver<E2eeView>),
    Ended(End),
}

pub enum End {
    Left,
    Unavailable(String),
    Server(String),
    MembershipUnknown,
    MembershipLost,
}

impl End {
    fn unavailable(message: &'static str) -> Self {
        Self::Unavailable(message.to_owned())
    }
}

pub struct Session {
    pub id: Uuid,
    capture: watch::Sender<CaptureSetting>,
    deafened: watch::Sender<bool>,
    watching: watch::Sender<Option<Uuid>>,
    share_commands: mpsc::UnboundedSender<screen::ShareCommand>,
    camera_commands: mpsc::UnboundedSender<camera::CameraCommand>,
    stop: Option<oneshot::Sender<()>>,
    updates: mpsc::UnboundedReceiver<Update>,
    task: JoinHandle<()>,
}

impl Session {
    pub fn start(
        membership: &SavedMembership,
        id: Uuid,
        channel_id: String,
        member_id: Option<Uuid>,
        mut previous: Option<Self>,
        devices: AudioSettings,
        noise_suppression: Arc<AtomicU8>,
        agc: Arc<AtomicBool>,
        gains: audio::GainTable,
    ) -> Self {
        if let Some(previous) = &mut previous {
            previous.stop();
        }
        let endpoint = membership.origin.voice_endpoint();
        let token = membership
            .token
            .as_deref()
            .expect("voice join requires a credential");
        let authorization =
            HeaderValue::try_from(format!("Bearer {token}"))
                .ok()
                .map(|mut header| {
                    header.set_sensitive(true);
                    header
                });
        let (capture, capture_changes) = watch::channel(CaptureSetting::default());
        let (deafened, deafen_changes) = watch::channel(false);
        let (speaking, speaking_changes) = watch::channel(false);
        let (watching, watch_requests) = watch::channel(None);
        let (share_commands, share_requests) = mpsc::unbounded_channel();
        let (camera_commands, camera_requests) = mpsc::unbounded_channel();
        let (stop, stopping) = oneshot::channel();
        let (events, updates) = mpsc::unbounded_channel();
        let gain_origin = membership.origin.as_str().to_owned();
        let task = tokio::spawn(async move {
            // The previous peer and audio owner must be closed before joining another room.
            if let Some(previous) = previous {
                let _ = previous.task.await;
            }
            let end = run(
                endpoint,
                authorization,
                channel_id,
                member_id,
                capture_changes,
                deafen_changes,
                speaking,
                speaking_changes,
                devices,
                noise_suppression,
                agc,
                gains,
                gain_origin,
                watch_requests,
                share_requests,
                camera_requests,
                stopping,
                &events,
            )
            .await;
            let _ = events.send(Update::Ended(end));
        });
        Self {
            id,
            capture,
            deafened,
            watching,
            share_commands,
            camera_commands,
            stop: Some(stop),
            updates,
            task,
        }
    }

    pub fn set_capture(&self, mode: CaptureMode) {
        self.capture.send_if_modified(|setting| {
            if setting.mode == mode {
                return false;
            }
            setting.mode = mode;
            setting.revision = setting.revision.wrapping_add(1);
            true
        });
    }

    pub fn set_deafened(&self, deafened: bool) {
        self.deafened.send_replace(deafened);
    }

    pub fn watch_screen(&self, share: Option<Uuid>) {
        self.watching.send_replace(share);
    }

    pub fn start_screen_share(&self, source: ScreenSource, quality: ScreenQuality) {
        let _ = self
            .share_commands
            .send(screen::ShareCommand::Start(screen::ShareTarget {
                source,
                quality,
            }));
    }

    pub fn stop_screen_share(&self) {
        let _ = self.share_commands.send(screen::ShareCommand::Stop);
    }

    pub fn start_camera(
        &self,
        device_id: Option<String>,
        quality: crate::camera_capture::CameraQuality,
    ) {
        let _ = self
            .camera_commands
            .send(camera::CameraCommand::Start { device_id, quality });
    }

    pub fn stop_camera(&self) {
        let _ = self.camera_commands.send(camera::CameraCommand::Stop);
    }

    pub fn watch_camera(&self, camera: Option<Uuid>) {
        let _ = self
            .camera_commands
            .send(camera::CameraCommand::Watch(camera));
    }

    pub fn stop(&mut self) {
        drop(self.stop.take());
    }

    pub fn is_stopping(&self) -> bool {
        self.stop.is_none()
    }

    pub async fn receive(&mut self) -> Option<Update> {
        self.updates.recv().await
    }
}

async fn run(
    endpoint: Url,
    authorization: Option<HeaderValue>,
    channel_id: String,
    member_id: Option<Uuid>,
    capture: watch::Receiver<CaptureSetting>,
    deafened: watch::Receiver<bool>,
    speaking: watch::Sender<bool>,
    speaking_changes: watch::Receiver<bool>,
    devices: AudioSettings,
    noise_suppression: Arc<AtomicU8>,
    agc: Arc<AtomicBool>,
    gains: audio::GainTable,
    gain_origin: String,
    watch_requests: watch::Receiver<Option<Uuid>>,
    share_requests: mpsc::UnboundedReceiver<screen::ShareCommand>,
    camera_requests: mpsc::UnboundedReceiver<camera::CameraCommand>,
    mut stop: oneshot::Receiver<()>,
    updates: &mpsc::UnboundedSender<Update>,
) -> End {
    let open = time::timeout(IO_TIMEOUT, open(endpoint, authorization));
    let mut socket = tokio::select! {
        biased;
        _ = &mut stop => return End::Left,
        result = open => match result {
            Ok(Ok(socket)) => socket,
            Ok(Err(end)) => return end,
            Err(_) => return End::unavailable(SIGNAL_STALLED),
        },
    };
    let (peer, track) = match new_peer().await {
        Ok(media) => media,
        Err(_) => return End::unavailable(RTC_SETUP),
    };
    // Bind the sole sending track before applying the offer so the answerer matches it
    // to the server's receive-only audio transceiver rather than adding a new m-line.
    let uplink = match peer
        .add_transceiver_from_track(
            track.clone(),
            Some(RTCRtpTransceiverInit {
                direction: RTCRtpTransceiverDirection::Sendonly,
                send_encodings: vec![],
            }),
        )
        .await
    {
        Ok(uplink) => uplink,
        Err(_) => {
            let _ = peer.close().await;
            return End::unavailable(RTC_SETUP);
        }
    };
    let mut publish_audio_track = None;
    let mut publish_audio_uplink = None;
    if crate::screen_capture::audio_supported() {
        let capability = opus_capability();
        let track = Arc::new(TrackLocalStaticSample::new(
            capability,
            "screen-audio".into(),
            "voice".into(),
        ));
        if let Ok(transceiver) = peer
            .add_transceiver_from_track(
                track.clone(),
                Some(RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Sendonly,
                    send_encodings: vec![],
                }),
            )
            .await
        {
            publish_audio_track = Some(track);
            publish_audio_uplink = Some(transceiver);
        }
    }
    // Bind the screen video sender before applying the offer so the matching
    // send-only answer is placed on the server's publish m-line, not the watch one.
    let publish_supported = crate::screen_capture::supported();
    let mut publish_track = None;
    let mut publish_uplink = None;
    if publish_supported {
        let capability = RTCRtpCodecCapability {
            mime_type: MIME_TYPE_VP8.to_owned(),
            clock_rate: 90_000,
            rtcp_feedback: vec![
                RTCPFeedback {
                    typ: "nack".into(),
                    parameter: String::new(),
                },
                RTCPFeedback {
                    typ: "nack".into(),
                    parameter: "pli".into(),
                },
            ],
            ..Default::default()
        };
        let track = Arc::new(TrackLocalStaticRTP::new(
            capability,
            "screen".into(),
            "voice".into(),
        ));
        if let Ok(transceiver) = peer
            .add_transceiver_from_track(
                track.clone(),
                Some(RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Sendonly,
                    send_encodings: vec![],
                }),
            )
            .await
        {
            publish_track = Some(track);
            publish_uplink = Some(transceiver);
        }
    }
    let camera_supported = crate::camera_capture::supported();
    let mut publish_camera_track = None;
    let mut publish_camera_uplink = None;
    if camera_supported {
        let capability = RTCRtpCodecCapability {
            mime_type: MIME_TYPE_VP8.to_owned(),
            clock_rate: 90_000,
            rtcp_feedback: vec![
                RTCPFeedback {
                    typ: "nack".into(),
                    parameter: String::new(),
                },
                RTCPFeedback {
                    typ: "nack".into(),
                    parameter: "pli".into(),
                },
            ],
            ..Default::default()
        };
        let track = Arc::new(TrackLocalStaticRTP::new(
            capability,
            "camera".into(),
            "voice".into(),
        ));
        if let Ok(transceiver) = peer
            .add_transceiver_from_track(
                track.clone(),
                Some(RTCRtpTransceiverInit {
                    direction: RTCRtpTransceiverDirection::Sendonly,
                    send_encodings: vec![],
                }),
            )
            .await
        {
            publish_camera_track = Some(track);
            publish_camera_uplink = Some(transceiver);
        }
    }
    let (state_tx, states) = mpsc::unbounded_channel();
    peer.on_peer_connection_state_change(Box::new(move |state| {
        let _ = state_tx.send(state);
        Box::pin(async {})
    }));
    let media_sync = Arc::new(sync::MediaSync::new());
    let e2ee = e2ee::E2ee::new(member_id);
    if let Some(e2ee) = &e2ee {
        let _ = updates.send(Update::E2ee(e2ee.view()));
    }
    let (track_tx, tracks) = mpsc::unbounded_channel();
    let (video_tx, video_tracks) = mpsc::channel(1);
    let (camera_video_tx, camera_video_tracks) = mpsc::channel(1);
    let track_sync = Arc::clone(&media_sync);
    peer.on_track(Box::new(move |track, receiver, _| {
        let sync = Arc::clone(&track_sync);
        match track.kind() {
            RTPCodecType::Audio => {
                let _ = track_tx.send(track);
                tokio::spawn(drain_receiver_rtcp(receiver, sync));
            }
            RTPCodecType::Video => {
                if track.id() == "camera" {
                    let _ = camera_video_tx.try_send((track, receiver.clone()));
                } else {
                    let _ = video_tx.try_send((track, receiver.clone()));
                }
                tokio::spawn(drain_receiver_rtcp(receiver, sync));
            }
            _ => {}
        }
        Box::pin(async {})
    }));
    let sender = uplink.sender().await;
    let reference_tap = audio::ReferenceTap::default();
    let publish_media = match (&publish_track, &publish_uplink) {
        (Some(track), Some(transceiver)) => {
            let mut media = screen::PublishMedia::new(
                Arc::clone(track),
                transceiver.sender().await,
                reference_tap.clone(),
                e2ee.clone(),
            );
            if let (Some(audio_track), Some(audio_uplink)) =
                (&publish_audio_track, &publish_audio_uplink)
            {
                let audio_sender = audio_uplink.sender().await;
                tokio::spawn(drain_rtcp(
                    Arc::clone(&audio_sender),
                    Arc::new(Mutex::new(LegStats::default())),
                ));
                media = media.with_audio(
                    Arc::clone(audio_track),
                    audio_sender,
                    Arc::clone(audio_uplink),
                );
            }
            Some(Arc::new(media))
        }
        _ => None,
    };
    let advertise_publish = publish_media.is_some();
    let advertise_audio = publish_audio_track.is_some();
    let camera_publish_media = match (&publish_camera_track, &publish_camera_uplink) {
        (Some(track), Some(transceiver)) => Some(Arc::new(camera::PublishMedia::new(
            Arc::clone(track),
            transceiver.sender().await,
            e2ee.clone(),
        ))),
        _ => None,
    };
    let advertise_camera = camera_publish_media.is_some();
    let mut starting_audio = None;
    let mut active_audio = None;
    let (mut screen, video) = screen::session(
        watch_requests,
        share_requests,
        member_id,
        publish_media,
        video_tracks,
        Arc::clone(&media_sync),
        e2ee.clone(),
    );
    let (mut camera, camera_video) = camera::session(
        camera_requests,
        member_id,
        camera_publish_media,
        camera_video_tracks,
        Arc::clone(&media_sync),
        e2ee.clone(),
    );
    let (input_error_tx, input_error) = watch::channel(None);
    let (listener_feedback_tx, listener_feedback) = mpsc::unbounded_channel();
    let end = {
        let signaling_capture = capture.clone();
        let media = Media {
            track,
            sender,
            states,
            tracks,
            capture,
            deafened,
            speaking,
            input_error_tx: input_error_tx.clone(),
            input_error: input_error.clone(),
            devices,
            noise_suppression,
            agc,
            gains,
            gain_origin,
            listener_feedback,
            reference_tap,
            media_sync,
            e2ee: e2ee.clone(),
        };
        tokio::select! {
            biased;
            _ = &mut stop => End::Left,
            end = signaling(
                &mut socket,
                &peer,
                &uplink,
                publish_uplink.as_deref(),
                publish_camera_uplink.as_deref(),
                advertise_publish,
                advertise_audio,
                advertise_camera,
                channel_id,
                signaling_capture,
                input_error,
                speaking_changes,
                &mut screen,
                &mut camera,
                e2ee,
                updates,
                &listener_feedback_tx,
            ) => end,
            end = media.run(updates, &mut starting_audio, &mut active_audio) => end,
            () = video.run(&peer) => unreachable!("screen reader runs until the voice session stops"),
            () = camera_video.run(&peer) => unreachable!("camera reader runs until the voice session stops"),
        }
    };
    screen.clear();
    camera.clear();
    if let Some(audio) = &active_audio {
        audio.stop();
    }
    if matches!(end, End::Left) {
        let _ = time::timeout(SHUTDOWN_TIMEOUT, send(&mut socket, VoiceRequest::Leave)).await;
    }
    drop(socket);
    let _ = peer.close().await;
    if let Some(audio) = active_audio {
        audio.shutdown().await;
    }
    if let Some(starting_audio) = starting_audio
        && let Ok(Ok(audio)) = starting_audio.await
    {
        audio.shutdown().await;
    }
    end
}

async fn open(endpoint: Url, authorization: Option<HeaderValue>) -> Result<Socket, End> {
    let mut request = endpoint
        .as_str()
        .into_client_request()
        .map_err(|_| End::unavailable(SIGNAL_UNEXPECTED))?;
    request.headers_mut().insert(
        AUTHORIZATION,
        authorization.ok_or_else(|| End::unavailable(SIGNAL_UNEXPECTED))?,
    );
    request.headers_mut().insert(
        HeaderName::from_static(PROTOCOL_HEADER),
        HeaderValue::from_str(&PROTOCOL_VERSION.to_string())
            .map_err(|_| End::unavailable(SIGNAL_UNEXPECTED))?,
    );
    request.headers_mut().insert(
        HeaderName::from_static(CLIENT_VERSION_HEADER),
        HeaderValue::from_static(APP_VERSION),
    );
    let config = WebSocketConfig::default()
        .max_message_size(Some(1024 * 1024))
        .max_frame_size(Some(1024 * 1024));
    // Like text, voice upgrades against native certificate roots without following redirects.
    match connect_async_with_config(request, Some(config), false).await {
        Ok((socket, _)) => Ok(socket),
        Err(Error::Http(response)) => Err(match response.status() {
            StatusCode::UNAUTHORIZED => End::MembershipUnknown,
            StatusCode::GONE => End::MembershipLost,
            StatusCode::UPGRADE_REQUIRED => {
                let message = response
                    .body()
                    .as_deref()
                    .and_then(|body| serde_json::from_slice::<ErrorResponse>(body).ok())
                    .map(|error| error.message)
                    .filter(|message| !message.is_empty())
                    .unwrap_or_else(|| {
                        "This server requires a different Voice version. Update Voice or ask the host to update the server.".to_owned()
                    });
                End::Unavailable(message)
            }
            _ => End::unavailable("The server refused the voice connection."),
        }),
        Err(_) => Err(End::unavailable(
            "Could not connect to voice securely. Check the server address, certificate, and your connection.",
        )),
    }
}

fn opus_capability() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_OPUS.to_owned(),
        clock_rate: 48_000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".to_owned(),
        rtcp_feedback: vec![
            RTCPFeedback {
                typ: TYPE_RTCP_FB_NACK.to_owned(),
                parameter: String::new(),
            },
            RTCPFeedback {
                typ: TYPE_RTCP_FB_TRANSPORT_CC.to_owned(),
                parameter: String::new(),
            },
        ],
        ..Default::default()
    }
}

fn audio_interceptors() -> Registry {
    let mut registry = configure_rtcp_reports(Registry::new());
    // TWCC sender runs before the NACK responder so retransmissions get a
    // fresh transport-wide sequence number.
    registry.add(Box::new(
        webrtc::interceptor::twcc::sender::Sender::builder(),
    ));
    registry.add(Box::new(
        webrtc::interceptor::nack::responder::Responder::builder().with_log2_size(8),
    ));
    registry.add(Box::new(
        webrtc::interceptor::nack::generator::Generator::builder()
            .with_log2_size_minus_6(3)
            .with_skip_last_n(2)
            .with_interval(Duration::from_millis(40)),
    ));
    registry.add(Box::new(
        webrtc::interceptor::twcc::receiver::Receiver::builder(),
    ));
    registry
}

async fn new_peer() -> webrtc::error::Result<(RTCPeerConnection, Arc<TrackLocalStaticSample>)> {
    let codec = opus_capability();
    let mut engine = MediaEngine::default();
    engine.register_codec(
        RTCRtpCodecParameters {
            capability: codec.clone(),
            payload_type: 111,
            ..Default::default()
        },
        RTPCodecType::Audio,
    )?;
    engine.register_header_extension(
        RTCRtpHeaderExtensionCapability {
            uri: TRANSPORT_CC_URI.to_owned(),
        },
        RTPCodecType::Audio,
        None,
    )?;
    screen::register(&mut engine)?;
    camera::register(&mut engine)?;
    let mut settings = SettingEngine::default();
    settings.set_network_types(vec![NetworkType::Udp4, NetworkType::Udp6]);
    settings.set_include_loopback_candidate(true);
    settings.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);
    let peer = APIBuilder::new()
        .with_setting_engine(settings)
        .with_media_engine(engine)
        .with_interceptor_registry(audio_interceptors())
        .build()
        .new_peer_connection(RTCConfiguration::default())
        .await?;
    let track = Arc::new(TrackLocalStaticSample::new(
        codec,
        "microphone".into(),
        "voice".into(),
    ));
    Ok((peer, track))
}

#[allow(clippy::too_many_arguments)]
async fn signaling(
    socket: &mut Socket,
    peer: &RTCPeerConnection,
    uplink: &RTCRtpTransceiver,
    publish: Option<&RTCRtpTransceiver>,
    publish_camera: Option<&RTCRtpTransceiver>,
    advertise_publish: bool,
    advertise_audio: bool,
    advertise_camera: bool,
    channel_id: String,
    mut capture: watch::Receiver<CaptureSetting>,
    mut input_error: watch::Receiver<Option<String>>,
    mut speaking: watch::Receiver<bool>,
    screen: &mut screen::Signaling,
    camera: &mut camera::Signaling,
    e2ee: Option<Arc<e2ee::E2ee>>,
    updates: &mpsc::UnboundedSender<Update>,
    listener_feedback: &mpsc::UnboundedSender<ListenerQuality>,
) -> End {
    if let Err(end) = send(
        socket,
        VoiceRequest::Join {
            channel_id,
            screen: ScreenCapabilities {
                publish: advertise_publish,
                watch: true,
                audio: advertise_audio,
            },
            camera: CameraCapabilities {
                publish: advertise_camera,
                watch: true,
            },
            e2ee: e2ee.is_some(),
            audio_feedback: true,
            screen_feedback: advertise_publish,
        },
    )
    .await
    {
        return end;
    }
    let mut muted = capture.borrow().mode != CaptureMode::Sending || input_error.borrow().is_some();
    if let Err(end) = send(socket, VoiceRequest::SetMuted { muted }).await {
        return end;
    }
    let initial_speaking = !muted && *speaking.borrow();
    if let Err(end) = send(
        socket,
        VoiceRequest::Speaking {
            active: initial_speaking,
        },
    )
    .await
    {
        return end;
    }
    let mut speaking_open = true;
    let mut answered = false;
    let offer_deadline = time::sleep(IO_TIMEOUT);
    tokio::pin!(offer_deadline);
    let idle = time::sleep(IDLE_TIMEOUT);
    tokio::pin!(idle);
    let mut heartbeat = time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
    heartbeat.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = &mut offer_deadline, if !answered => return End::unavailable(SIGNAL_STALLED),
            _ = &mut idle => return End::unavailable(SIGNAL_STALLED),
            _ = heartbeat.tick() => {
                if let Err(end) = write(socket, Message::Ping(Default::default())).await {
                    return end;
                }
            }
            changed = async {
                tokio::select! {
                    result = capture.changed() => result,
                    result = input_error.changed() => result,
                }
            } => {
                if changed.is_err() {
                    return End::unavailable(SIGNAL_CLOSED);
                }
                let muted_now =
                    capture.borrow().mode != CaptureMode::Sending || input_error.borrow().is_some();
                if muted_now != muted {
                    muted = muted_now;
                    if let Err(end) = send(socket, VoiceRequest::SetMuted { muted }).await {
                        return end;
                    }
                    if muted
                        && let Err(end) = send(socket, VoiceRequest::Speaking { active: false }).await
                    {
                        return end;
                    }
                }
            }
            changed = speaking.changed(), if speaking_open => {
                if changed.is_err() {
                    // The audio thread owns the sender; its exit is reported
                    // through Media errors, not as a signaling failure.
                    speaking_open = false;
                } else {
                    let active = capture.borrow().mode == CaptureMode::Sending
                        && input_error.borrow().is_none() && *speaking.borrow();
                    if let Err(end) = send(socket, VoiceRequest::Speaking { active }).await {
                        return end;
                    }
                }
            }
            changed = screen.requests.changed() => {
                if changed.is_err() {
                    return End::Left;
                }
                screen.requested();
            }
            Some(command) = screen.share_commands.recv() => screen.command(command),
            Some((id, error)) = screen.publish_finished.recv() => screen.publisher_finished(id, error),
            Some((target, error)) = screen.failures.recv() => screen.failed(target, error),
            Some(command) = camera.commands.recv() => camera.command(command),
            Some((id, error)) = camera.publish_finished.recv() => camera.publisher_finished(id, error),
            Some((target, error)) = camera.failures.recv() => camera.failed(target, error),
            frame = socket.next() => {
                idle.as_mut().reset(Instant::now() + IDLE_TIMEOUT);
                match frame {
                    Some(Ok(Message::Text(body))) => match serde_json::from_str(&body) {
                        Ok(VoiceEvent::Offer { sdp }) => {
                            if let Some(e2ee) = &e2ee {
                                e2ee.on_offer_received();
                            }
                            let (sdp, format, camera_format) =
                                match time::timeout(
                                    IO_TIMEOUT,
                                    answer(peer, uplink, publish, publish_camera, sdp),
                                )
                                .await
                                {
                                    Ok(Ok(answer)) => answer,
                                    _ => return End::unavailable(RTC_SETUP),
                                };
                            screen.set_format(format);
                            camera.set_format(camera_format);
                            if let Err(end) = send(socket, VoiceRequest::Answer { sdp }).await {
                                return end;
                            }
                            answered = true;
                        }
                        Ok(VoiceEvent::Ended { message }) => return End::Server(message),
                        Ok(VoiceEvent::ScreenCapabilities { screen: caps }) => screen.enable(caps, updates),
                        Ok(VoiceEvent::ScreenState { share, watching }) => screen.state(share, watching),
                        Ok(VoiceEvent::ScreenError { message }) => screen.rejected(message),
                        Ok(VoiceEvent::CameraCapabilities { camera: caps }) => {
                            camera.enable(caps, updates)
                        }
                        Ok(VoiceEvent::CameraState { cameras, watching }) => {
                            camera.state(cameras, watching)
                        }
                        Ok(VoiceEvent::CameraError { message }) => camera.rejected(message),
                        Ok(VoiceEvent::E2eeCapabilities { supported }) => {
                            if let Some(e2ee) = &e2ee {
                                e2ee.on_capabilities(supported);
                            }
                        }
                        Ok(VoiceEvent::E2eeRoster {
                            version,
                            members,
                            leader,
                        }) => {
                            if let Some(e2ee) = &e2ee {
                                e2ee.on_roster(version, members, leader);
                            }
                        }
                        Ok(VoiceEvent::E2eeKeyPackage {
                            version,
                            member_id,
                            package,
                        }) => {
                            if let Some(e2ee) = &e2ee {
                                e2ee.on_key_package(version, &member_id, package);
                            }
                        }
                        Ok(VoiceEvent::E2eeWelcome {
                            version,
                            from,
                            members,
                            welcome,
                        }) => {
                            if let Some(e2ee) = &e2ee {
                                e2ee.on_welcome(version, &from, members, welcome);
                            }
                        }
                        Ok(VoiceEvent::E2eeError { message }) => {
                            if let Some(e2ee) = &e2ee {
                                e2ee.on_error(message);
                            }
                        }
                        Ok(VoiceEvent::ListenerQuality { quality }) => {
                            let _ = listener_feedback.send(quality);
                        }
                        Ok(VoiceEvent::ScreenQuality { quality }) => {
                            screen.viewer_quality(quality.fraction_lost);
                        }
                        Err(_) => return End::unavailable(SIGNAL_UNEXPECTED),
                    },
                    Some(Ok(Message::Ping(_))) => {
                        match time::timeout(IO_TIMEOUT, socket.flush()).await {
                            Ok(Ok(())) => {},
                            Ok(Err(_)) => return End::unavailable(SIGNAL_CLOSED),
                            Err(_) => return End::unavailable(SIGNAL_STALLED),
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {},
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        return End::unavailable(SIGNAL_CLOSED);
                    }
                    Some(Ok(_)) => return End::unavailable(SIGNAL_UNEXPECTED),
                }
            }
        }
        if let Some(request) = screen.next_request()
            && let Err(end) = send(socket, request).await
        {
            return end;
        }
        if let Some(request) = camera.next_request()
            && let Err(end) = send(socket, request).await
        {
            return end;
        }
        if let Some(request) = e2ee.as_ref().and_then(|e2ee| e2ee.next_request())
            && let Err(end) = send(socket, request).await
        {
            return end;
        }
    }
}

async fn answer(
    peer: &RTCPeerConnection,
    uplink: &RTCRtpTransceiver,
    publish: Option<&RTCRtpTransceiver>,
    publish_camera: Option<&RTCRtpTransceiver>,
    sdp: String,
) -> Result<
    (
        String,
        Option<screen::PublishFormat>,
        Option<screen::PublishFormat>,
    ),
    (),
> {
    let offer = RTCSessionDescription::offer(sdp).map_err(|_| ())?;
    peer.set_remote_description(offer).await.map_err(|_| ())?;
    let answer = peer.create_answer(None).await.map_err(|_| ())?;
    let mut gathered = peer.gathering_complete_promise().await;
    peer.set_local_description(answer).await.map_err(|_| ())?;
    if uplink.current_direction() != RTCRtpTransceiverDirection::Sendonly {
        return Err(());
    }
    gathered.recv().await;
    let local = peer.local_description().await.ok_or(())?;
    let format = publish.and_then(|transceiver| {
        if transceiver.current_direction() != RTCRtpTransceiverDirection::Sendonly {
            return None;
        }
        let mid = transceiver.mid()?;
        screen::parse_publish_format(&local.sdp, &mid)
    });
    let camera_format = publish_camera.and_then(|transceiver| {
        if transceiver.current_direction() != RTCRtpTransceiverDirection::Sendonly {
            return None;
        }
        let mid = transceiver.mid()?;
        screen::parse_publish_format_for(&local.sdp, &mid, CAMERA_RTP_EXTENSION)
    });
    Ok((local.sdp, format, camera_format))
}

async fn send(socket: &mut Socket, request: VoiceRequest) -> Result<(), End> {
    let body = serde_json::to_string(&request).map_err(|_| End::unavailable(SIGNAL_UNEXPECTED))?;
    write(socket, Message::Text(body.into())).await
}

async fn write(socket: &mut Socket, frame: Message) -> Result<(), End> {
    time::timeout(IO_TIMEOUT, socket.send(frame))
        .await
        .map_err(|_| End::unavailable(SIGNAL_STALLED))?
        .map_err(|_| End::unavailable(SIGNAL_CLOSED))
}

struct Media {
    track: Arc<TrackLocalStaticSample>,
    sender: Arc<RTCRtpSender>,
    states: mpsc::UnboundedReceiver<RTCPeerConnectionState>,
    tracks: mpsc::UnboundedReceiver<Arc<TrackRemote>>,
    capture: watch::Receiver<CaptureSetting>,
    deafened: watch::Receiver<bool>,
    speaking: watch::Sender<bool>,
    input_error_tx: watch::Sender<Option<String>>,
    input_error: watch::Receiver<Option<String>>,
    devices: AudioSettings,
    noise_suppression: Arc<AtomicU8>,
    agc: Arc<AtomicBool>,
    gains: audio::GainTable,
    gain_origin: String,
    listener_feedback: mpsc::UnboundedReceiver<ListenerQuality>,
    reference_tap: audio::ReferenceTap,
    media_sync: Arc<sync::MediaSync>,
    e2ee: Option<Arc<e2ee::E2ee>>,
}

impl Media {
    async fn run(
        self,
        updates: &mpsc::UnboundedSender<Update>,
        starting_audio: &mut Option<AudioStartup>,
        active_audio: &mut Option<audio::Session>,
    ) -> End {
        let Self {
            track,
            sender,
            mut states,
            mut tracks,
            mut capture,
            mut deafened,
            speaking,
            input_error_tx,
            mut input_error,
            devices,
            noise_suppression,
            agc,
            gains,
            gain_origin,
            mut listener_feedback,
            reference_tap,
            media_sync,
            e2ee,
        } = self;
        if !matches!(
            time::timeout(UDP_TIMEOUT, connected(&mut states)).await,
            Ok(true)
        ) {
            return End::unavailable(UDP_UNAVAILABLE);
        }
        let (outgoing, mut packets) = mpsc::channel(4);
        let (report_error, mut errors) = mpsc::unbounded_channel();
        let audio = starting_audio
            .insert(tokio::task::spawn_blocking(move || {
                audio::Session::start(
                    outgoing,
                    report_error,
                    input_error_tx,
                    speaking,
                    devices,
                    noise_suppression,
                    agc,
                    gains,
                    gain_origin,
                    reference_tap,
                )
            }))
            .await;
        *starting_audio = None;
        let audio = match audio {
            Ok(Ok(audio)) => audio,
            Ok(Err(message)) => return End::Unavailable(message),
            Err(_) => return End::unavailable("Could not initialize the audio devices."),
        };
        let audio = active_audio.insert(audio);
        audio.set_capture(*capture.borrow_and_update());
        audio.set_deafened(*deafened.borrow());
        if updates.send(Update::Connected).is_err() {
            return End::Left;
        }
        let playback = audio.playback();
        let mut listeners = JoinSet::new();
        let uplink_stats = Arc::new(Mutex::new(LegStats::default()));
        let rtcp = drain_rtcp(sender, uplink_stats.clone());
        tokio::pin!(rtcp);
        let mut rtcp_open = true;
        let mut connection = ConnectionHealth::Connected(None);
        let mut timed_out_writes = 0_u64;
        let stats_logging = audio_stats_enabled();
        let mut stats_log = time::interval(STATS_LOG_INTERVAL);
        stats_log.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let mut quality_control = time::interval(QUALITY_INTERVAL);
        quality_control.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let mut listener_quality = ListenerQuality::default();
        let mut listener_feedback_open = true;
        loop {
            tokio::select! {
                biased;
                quality = listener_feedback.recv(), if listener_feedback_open => match quality {
                    Some(quality) => listener_quality = quality,
                    None => listener_feedback_open = false,
                },
                 _ = quality_control.tick() => {
                     media_sync.set_playback_delay(playback.target_delay());
                     let (uplink_loss, uplink_jitter, uplink_rtt, uplink_reports) = {
                        let uplink = uplink_stats.lock().unwrap();
                        (
                            uplink.fraction_lost,
                            uplink.jitter,
                            uplink.rtt.map(|rtt| rtt.as_millis().try_into().unwrap_or(u32::MAX)),
                            uplink.reports,
                        )
                    };
                    let loss = uplink_loss.max(listener_quality.fraction_lost);
                    let jitter = uplink_jitter.max(listener_quality.jitter);
                    let rtt = match (uplink_rtt, listener_quality.rtt_ms) {
                        (Some(a), Some(b)) => Some(a.max(b)),
                        (Some(a), None) => Some(a),
                        (None, Some(b)) => Some(b),
                        (None, None) => None,
                    };
                    let reports = uplink_reports.saturating_add(listener_quality.reports);
                    audio.set_uplink_quality(loss, jitter, rtt, reports);
                }
                _ = stats_log.tick(), if stats_logging => {
                    let uplink = uplink_stats.lock().unwrap().clone();
                    let playback = playback.stats().unwrap_or_default();
                    eprintln!(
                        "voice audio stats uplink={uplink:?} listener={listener_quality:?} playback={playback:?}"
                    );
                }
                state = states.recv() => {
                    connection.observe(state, Instant::now());
                    if connection == ConnectionHealth::Lost {
                        return End::unavailable(UDP_LOST);
                    }
                }
                _ = wait_for_deadline(connection.deadline()) => return End::unavailable(UDP_LOST),
                error = errors.recv() => {
                    return End::Unavailable(error.unwrap_or_else(|| "The audio devices disconnected.".to_owned()));
                }
                Ok(()) = input_error.changed() => {
                    let error = input_error.borrow_and_update().clone();
                    if error.is_some() {
                        connection.clear_write_failure();
                    }
                    if updates.send(Update::MicrophoneError(error)).is_err() {
                        return End::Left;
                    }
                }
                change = capture.changed() => {
                    if change.is_err() {
                        return End::Left;
                    }
                    audio.set_capture(*capture.borrow_and_update());
                    connection.clear_write_failure();
                }
                change = deafened.changed() => {
                    if change.is_err() {
                        return End::Left;
                    }
                    audio.set_deafened(*deafened.borrow_and_update());
                }
                _ = &mut rtcp, if rtcp_open => rtcp_open = false,
                 remote = tracks.recv() => if let Some(remote) = remote {
                     listeners.spawn(play_track(
                         remote,
                         playback.clone(),
                         Arc::clone(&media_sync),
                         e2ee.clone(),
                     ));
                 },
                _ = listeners.join_next(), if !listeners.is_empty() => {},
                packet = packets.recv() => {
                    let Some(packet) = packet else {
                        return End::unavailable("The audio devices disconnected.");
                    };
                    if matches!(connection, ConnectionHealth::Connected(_))
                        && input_error.borrow().is_none()
                        && can_send_capture(*capture.borrow(), packet.revision, packet.encoded_at.elapsed())
                    {
                        let encoded = match &e2ee {
                            Some(e2ee) => match e2ee.encrypt_audio(&packet.encoded) {
                                Some(encoded) => encoded,
                                None => continue,
                            },
                            None => packet.encoded,
                        };
                        let sample = Sample {
                            data: encoded.into(),
                            duration: PACKET_DURATION,
                            ..Default::default()
                        };
                        tokio::select! {
                            biased;
                            change = capture.changed() => {
                                if change.is_err() {
                                    return End::Left;
                                }
                                audio.set_capture(*capture.borrow_and_update());
                                connection.clear_write_failure();
                            }
                            outcome = write_with_timeout(AUDIO_WRITE_TIMEOUT, track.write_sample(&sample)) => {
                                handle_write_outcome(
                                    outcome,
                                    AUDIO_WRITE_TIMEOUT,
                                    &mut timed_out_writes,
                                    &mut connection,
                                    Instant::now(),
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

async fn connected(states: &mut mpsc::UnboundedReceiver<RTCPeerConnectionState>) -> bool {
    loop {
        let state = states.recv().await;
        if state == Some(RTCPeerConnectionState::Connected) {
            return true;
        }
        if terminal_connection(state) || state == Some(RTCPeerConnectionState::Disconnected) {
            return false;
        }
    }
}

fn terminal_connection(state: Option<RTCPeerConnectionState>) -> bool {
    matches!(
        state,
        None | Some(RTCPeerConnectionState::Failed | RTCPeerConnectionState::Closed)
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ConnectionHealth {
    Connected(Option<Instant>),
    Interrupted(Instant),
    Lost,
}

impl ConnectionHealth {
    fn observe(&mut self, state: Option<RTCPeerConnectionState>, now: Instant) {
        if terminal_connection(state) {
            *self = Self::Lost;
        } else if state == Some(RTCPeerConnectionState::Connected) {
            *self = Self::Connected(None);
        } else if state == Some(RTCPeerConnectionState::Disconnected)
            && matches!(self, Self::Connected(_))
        {
            *self = Self::Interrupted(now + DISCONNECT_GRACE);
        }
    }

    fn clear_write_failure(&mut self) {
        if let Self::Connected(retry_until) = self {
            *retry_until = None;
        }
    }

    fn deadline(self) -> Option<Instant> {
        match self {
            Self::Connected(retry_until) => retry_until,
            Self::Interrupted(deadline) => Some(deadline),
            Self::Lost => None,
        }
    }
}

async fn wait_for_deadline(deadline: Option<Instant>) {
    if let Some(deadline) = deadline {
        time::sleep_until(deadline).await;
    } else {
        std::future::pending().await
    }
}

async fn drain_rtcp(sender: Arc<RTCRtpSender>, stats: Arc<Mutex<LegStats>>) {
    let expected_ssrc = sender
        .get_parameters()
        .await
        .encodings
        .first()
        .map(|encoding| encoding.ssrc)
        .filter(|ssrc| *ssrc != 0);
    let mut buffer = [0; 1500];
    loop {
        match sender.read(&mut buffer).await {
            Ok((packets, _)) => {
                observe_receiver_reports(&packets, expected_ssrc, &stats, SystemTime::now());
                observe_transport_feedback(&packets, &stats);
            }
            Err(error) if malformed_rtcp(&error) => continue,
            Err(_) => return,
        }
    }
}

fn observe_transport_feedback(
    packets: &[Box<dyn RtcpPacket + Send + Sync>],
    stats: &Mutex<LegStats>,
) {
    for packet in packets {
        let Some(report) = packet.as_any().downcast_ref::<TransportLayerCc>() else {
            continue;
        };
        let mut symbols = Vec::new();
        for chunk in &report.packet_chunks {
            match chunk {
                PacketStatusChunk::RunLengthChunk(run) => {
                    symbols.extend(std::iter::repeat_n(
                        run.packet_status_symbol,
                        usize::from(run.run_length),
                    ));
                }
                PacketStatusChunk::StatusVectorChunk(vector) => {
                    symbols.extend(vector.symbol_list.iter().copied());
                }
            }
        }
        symbols.truncate(usize::from(report.packet_status_count));
        let mut deltas = report.recv_deltas.iter();
        let mut received = Vec::with_capacity(symbols.len());
        let mut aligned = Vec::with_capacity(symbols.len());
        for symbol in symbols {
            match symbol {
                SymbolTypeTcc::PacketNotReceived => {
                    received.push(false);
                    aligned.push(None);
                }
                SymbolTypeTcc::PacketReceivedSmallDelta
                | SymbolTypeTcc::PacketReceivedLargeDelta => {
                    received.push(true);
                    aligned.push(deltas.next().map(|delta| delta.delta));
                }
                SymbolTypeTcc::PacketReceivedWithoutDelta => {
                    received.push(true);
                    aligned.push(None);
                }
            }
        }
        let feedback =
            voice_protocol::media_stats::summarize_transport_feedback(&received, &aligned, 20_000);
        stats.lock().unwrap().observe_transport(feedback);
    }
}

fn observe_receiver_reports(
    packets: &[Box<dyn RtcpPacket + Send + Sync>],
    expected_ssrc: Option<u32>,
    stats: &Mutex<LegStats>,
    now: SystemTime,
) {
    let mut stats = stats.lock().unwrap();
    for packet in packets {
        let Some(report) = packet.as_any().downcast_ref::<ReceiverReport>() else {
            continue;
        };
        for block in &report.reports {
            if expected_ssrc.is_some_and(|ssrc| block.ssrc != ssrc) {
                continue;
            }
            stats.observe(
                ReceiverReportBlock {
                    fraction_lost: block.fraction_lost,
                    total_lost: block.total_lost,
                    jitter: block.jitter,
                    last_sender_report: block.last_sender_report,
                    delay: block.delay,
                },
                now,
            );
        }
    }
}

fn malformed_rtcp(error: &webrtc::Error) -> bool {
    use webrtc::{Error, interceptor::Error as InterceptorError, srtp::Error as SrtpError};

    match error {
        Error::Rtcp(_) | Error::Interceptor(InterceptorError::Rtcp(_)) => true,
        Error::Srtp(SrtpError::Rtcp(_))
        | Error::Interceptor(InterceptorError::Srtp(SrtpError::Rtcp(_))) => true,
        Error::Util(error) | Error::Interceptor(InterceptorError::Util(error)) => {
            error.downcast_ref::<Error>().is_some_and(malformed_rtcp)
        }
        Error::Srtp(SrtpError::Util(error))
        | Error::Interceptor(InterceptorError::Srtp(SrtpError::Util(error))) => {
            error.downcast_ref::<Error>().is_some_and(malformed_rtcp)
        }
        _ => false,
    }
}

async fn drain_receiver_rtcp(receiver: Arc<RTCRtpReceiver>, sync: Arc<sync::MediaSync>) {
    let clock_rate = receiver
        .get_parameters()
        .await
        .codecs
        .first()
        .map(|codec| codec.capability.clock_rate)
        .unwrap_or(0);
    let mut buffer = [0; 1500];
    loop {
        match receiver.read(&mut buffer).await {
            Ok((packets, _)) => {
                for packet in packets {
                    let Some(report) = packet
                        .as_any()
                        .downcast_ref::<webrtc::rtcp::sender_report::SenderReport>()
                    else {
                        continue;
                    };
                    let ntp_middle = (report.ntp_time >> 16) as u32;
                    sync.observe_sender_report(
                        report.ssrc,
                        ntp_middle,
                        report.rtp_time,
                        clock_rate,
                    );
                }
            }
            Err(error) if malformed_rtcp(&error) => continue,
            Err(_) => return,
        }
    }
}

async fn play_track(
    track: Arc<TrackRemote>,
    playback: audio::Playback,
    sync: Arc<sync::MediaSync>,
    e2ee: Option<Arc<e2ee::E2ee>>,
) {
    let ssrc = track.ssrc();
    let member_id = track.id();
    let channels = if member_id == "screen-audio" { 2 } else { 1 };
    while let Ok((packet, _)) = track.read_rtp().await {
        let payload = match &e2ee {
            Some(e2ee) => match e2ee.decrypt_audio(&packet.payload) {
                Some(payload) => payload,
                None => continue,
            },
            None => packet.payload.to_vec(),
        };
        sync.observe_audio(
            &member_id,
            ssrc,
            packet.header.timestamp,
            SystemTime::now(),
            std::time::Instant::now(),
        );
        playback.push_with_channels(
            ssrc,
            &member_id,
            packet.header.sequence_number,
            payload,
            channels,
        );
    }
    playback.remove(ssrc);
}

#[cfg(test)]
mod tests {
    use std::{
        future::Future,
        pin::Pin,
        sync::Mutex,
        task::{Context, Poll},
        time::{Duration, SystemTime},
    };

    use voice_protocol::media_stats::{LegStats, ntp_middle};
    use webrtc::rtcp::{
        packet::Packet as RtcpPacket,
        receiver_report::ReceiverReport,
        reception_report::ReceptionReport,
        transport_feedbacks::transport_layer_cc::{
            PacketStatusChunk, RecvDelta, RunLengthChunk, SymbolTypeTcc, TransportLayerCc,
        },
    };

    use super::{
        CaptureMode, CaptureSetting, ConnectionHealth, DISCONNECT_GRACE, Instant, MAX_ENCODED_AGE,
        RTCPeerConnectionState, WriteOutcome, can_send_capture, handle_write_outcome,
        malformed_rtcp, observe_receiver_reports, observe_transport_feedback, write_with_timeout,
    };

    struct Pending;

    impl Future for Pending {
        type Output = Result<(), ()>;

        fn poll(self: Pin<&mut Self>, _context: &mut Context<'_>) -> Poll<Self::Output> {
            Poll::Pending
        }
    }

    #[tokio::test]
    async fn write_outcomes_are_classified_after_timeout() {
        assert_eq!(
            write_with_timeout(Duration::from_millis(50), async { Ok::<(), ()>(()) }).await,
            WriteOutcome::Written
        );
        assert_eq!(
            write_with_timeout(Duration::from_millis(50), async { Err::<(), ()>(()) }).await,
            WriteOutcome::Failed
        );
        assert_eq!(
            write_with_timeout(Duration::from_millis(10), Pending).await,
            WriteOutcome::TimedOut
        );
    }

    #[test]
    fn failed_writes_get_one_recovery_window_until_a_packet_succeeds() {
        let timeout = Duration::from_millis(100);
        let now = Instant::now();
        let mut misses = 0;
        let mut connection = ConnectionHealth::Connected(None);
        handle_write_outcome(
            WriteOutcome::TimedOut,
            timeout,
            &mut misses,
            &mut connection,
            now,
        );
        assert_eq!(misses, 1);
        assert_eq!(connection.deadline(), None);
        handle_write_outcome(
            WriteOutcome::Failed,
            timeout,
            &mut misses,
            &mut connection,
            now,
        );
        handle_write_outcome(
            WriteOutcome::Failed,
            timeout,
            &mut misses,
            &mut connection,
            now + timeout,
        );
        assert_eq!(connection.deadline(), Some(now + DISCONNECT_GRACE));
        handle_write_outcome(
            WriteOutcome::Written,
            timeout,
            &mut misses,
            &mut connection,
            now + timeout,
        );
        assert_eq!(connection.deadline(), None);
    }

    #[test]
    fn captures_from_before_release_or_repress_are_not_sent() {
        let live = CaptureSetting {
            mode: CaptureMode::Sending,
            revision: 3,
        };
        assert!(can_send_capture(live, 3, MAX_ENCODED_AGE));
        assert!(!can_send_capture(
            live,
            3,
            MAX_ENCODED_AGE + Duration::from_millis(1)
        ));
        assert!(!can_send_capture(live, 1, Duration::ZERO));
        let released = CaptureSetting {
            mode: CaptureMode::Armed,
            revision: 2,
        };
        assert!(!can_send_capture(released, 2, Duration::ZERO));
        assert!(!can_send_capture(
            CaptureSetting::default(),
            0,
            Duration::ZERO
        ));
    }

    #[test]
    fn temporary_disconnect_uses_one_deadline_and_connected_cancels_it() {
        use RTCPeerConnectionState::{Connected, Disconnected, Failed};

        let now = Instant::now();
        let mut health = ConnectionHealth::Connected(Some(now + Duration::from_secs(1)));
        health.observe(Some(Disconnected), now);
        let deadline = now + DISCONNECT_GRACE;
        assert_eq!(health.deadline(), Some(deadline));
        assert_eq!(health, ConnectionHealth::Interrupted(deadline));
        health.observe(Some(Disconnected), now + Duration::from_secs(1));
        assert_eq!(health, ConnectionHealth::Interrupted(deadline));
        health.observe(Some(Connected), now + Duration::from_secs(2));
        assert_eq!(health, ConnectionHealth::Connected(None));
        health.observe(Some(Failed), now + Duration::from_secs(3));
        assert_eq!(health, ConnectionHealth::Lost);
    }

    #[test]
    fn receiver_reports_update_uplink_stats_for_the_sender_ssrc() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
        let now_middle = ntp_middle(now);
        let block =
            |ssrc, fraction_lost, total_lost, jitter, last_sender_report, delay| ReceptionReport {
                ssrc,
                fraction_lost,
                total_lost,
                jitter,
                last_sender_report,
                delay,
                last_sequence_number: 0,
            };
        let report: Box<dyn RtcpPacket + Send + Sync> = Box::new(ReceiverReport {
            ssrc: 7,
            reports: vec![
                block(42, 25, 7, 480, now_middle.wrapping_sub(2 * 65_536), 32_768),
                block(99, 200, 100, 9999, 0, 0),
            ],
            ..Default::default()
        });
        let stats = Mutex::new(LegStats::default());
        observe_receiver_reports(&[report], Some(42), &stats, now);
        {
            let observed = stats.lock().unwrap();
            assert_eq!(observed.reports, 1);
            assert_eq!(observed.fraction_lost, 25);
            assert_eq!(observed.cumulative_lost, 7);
            assert_eq!(observed.jitter, 480);
            assert_eq!(observed.rtt, Some(Duration::from_millis(1500)));
        }

        // Non-receiver-report packets are ignored.
        let other: Box<dyn RtcpPacket + Send + Sync> =
            Box::new(webrtc::rtcp::sender_report::SenderReport::default());
        observe_receiver_reports(&[other], None, &stats, now);
        assert_eq!(stats.lock().unwrap().reports, 1);
    }

    #[tokio::test]
    async fn client_audio_offer_advertises_nack_and_transport_cc() {
        let (peer, track) = super::new_peer().await.expect("peer");
        peer.add_track(track).await.expect("add audio track");
        let offer = peer.create_offer(None).await.expect("offer");
        assert!(
            offer
                .sdp
                .lines()
                .any(|line| line.starts_with("a=rtcp-fb:111 nack"))
        );
        assert!(
            offer
                .sdp
                .lines()
                .any(|line| line.starts_with("a=rtcp-fb:111 transport-cc"))
        );
        assert!(offer.sdp.lines().any(|line| {
            line.starts_with("a=extmap:") && line.contains("transport-wide-cc-extensions-01")
        }));
    }

    #[test]
    fn transport_feedback_updates_uplink_stats() {
        let report: Box<dyn RtcpPacket + Send + Sync> = Box::new(TransportLayerCc {
            sender_ssrc: 7,
            media_ssrc: 42,
            base_sequence_number: 10,
            packet_status_count: 4,
            packet_chunks: vec![PacketStatusChunk::RunLengthChunk(RunLengthChunk {
                packet_status_symbol: SymbolTypeTcc::PacketReceivedSmallDelta,
                run_length: 4,
                ..Default::default()
            })],
            recv_deltas: vec![20_000, 20_000, 30_000, 20_000]
                .into_iter()
                .map(|delta| RecvDelta {
                    type_tcc_packet: SymbolTypeTcc::PacketReceivedSmallDelta,
                    delta,
                })
                .collect(),
            ..Default::default()
        });
        let stats = Mutex::new(LegStats::default());
        observe_transport_feedback(&[report], &stats);
        let observed = stats.lock().unwrap();
        assert_eq!(observed.reports, 1);
        assert_eq!(observed.fraction_lost, 0);
        assert_eq!(observed.jitter, 120);
    }

    #[test]
    fn malformed_rtcp_errors_keep_the_drain_loop_alive() {
        use webrtc::{
            Error, interceptor::Error as InterceptorError, rtcp::Error as RtcpError,
            srtp::Error as SrtpError,
        };

        assert!(malformed_rtcp(&Error::Interceptor(InterceptorError::Rtcp(
            RtcpError::InvalidHeader
        ))));
        assert!(!malformed_rtcp(&Error::ErrClosedPipe));
        assert!(!malformed_rtcp(&Error::Srtp(SrtpError::SessionEof)));
        let closed = Error::Srtp(SrtpError::Util(webrtc::util::Error::ErrBufferClosed));
        let wrapped = Error::Interceptor(InterceptorError::Util(webrtc::util::Error::from_std(
            closed,
        )));
        assert!(!malformed_rtcp(&wrapped));
    }
}
