mod camera;
mod media;
mod room;
mod screen;

#[cfg(test)]
mod tests;

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use axum::{
    extract::{
        State,
        ws::{Message, WebSocket, WebSocketUpgrade, rejection::WebSocketUpgradeRejection},
    },
    http::{HeaderMap, StatusCode},
    response::Response,
};
use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use tokio::{
    sync::{Mutex, Notify, broadcast, mpsc},
    time::{self, Instant, MissedTickBehavior},
};
use uuid::Uuid;
use voice_protocol::{VoiceEvent, VoiceRequest, media_stats::ListenerQuality};
use webrtc::peer_connection::{
    peer_connection_state::RTCPeerConnectionState as ConnectionState,
    sdp::session_description::RTCSessionDescription,
};

use super::{ApiError, AppState, MediaSettings, bearer_digest};
use crate::store::{Store, VoiceAccess};
use camera::CameraSession;
use media::{ForwardTracks, Media, Peer, Uplink};
use room::{E2eeRelay, Participation, Rooms, Source};
use screen::{ScreenSession, ScreenState};

const MAX_SIGNAL_BYTES: usize = 1024 * 1024;
const JOIN_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const DISCONNECT_GRACE: Duration = Duration::from_secs(5);
const SDP_TIMEOUT: Duration = Duration::from_secs(8);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const ACCESS_RECHECK: Duration = Duration::from_secs(30);
const ACCESS_TIMEOUT: Duration = Duration::from_secs(2);
const PING_INTERVAL: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const FEEDBACK_INTERVAL: Duration = Duration::from_millis(200);

const UNAVAILABLE: &str = "Voice media is unavailable.";
const LOST_MEDIA: &str = "The voice media connection was lost.";
const REMOVED: &str = "The host removed this membership.";
const ARCHIVED: &str = "The host archived this voice channel.";
const MISSING: &str = "That voice channel does not exist.";
const INVALID_SIGNAL: &str = "The voice signaling request is invalid.";
const INVALID_ANSWER: &str = "The voice media answer is invalid.";

type Input = SplitStream<WebSocket>;
type Output = SplitSink<WebSocket, Message>;
type Result<T, E = End> = std::result::Result<T, E>;

struct Writer<'a>(Mutex<&'a mut Output>);

impl Writer<'_> {
    async fn event(&self, event: VoiceEvent) -> Result<()> {
        write_event(&mut **self.0.lock().await, event).await
    }

    async fn ping(&self) -> Result<()> {
        write_message(
            &mut **self.0.lock().await,
            Message::Ping(Default::default()),
        )
        .await
    }
}

enum Rejection {
    Screen(&'static str),
    Camera(&'static str),
    E2ee(&'static str),
}

struct ScreenRejections {
    reports: mpsc::Sender<Rejection>,
    overload: Notify,
}

impl ScreenRejections {
    fn record(&self, message: &'static str) {
        self.send_rejection(Rejection::Screen(message));
    }

    fn record_camera(&self, message: &'static str) {
        self.send_rejection(Rejection::Camera(message));
    }

    fn record_e2ee(&self, message: &'static str) {
        self.send_rejection(Rejection::E2ee(message));
    }

    fn send_rejection(&self, rejection: Rejection) {
        if matches!(
            self.reports.try_send(rejection),
            Err(mpsc::error::TrySendError::Full(_))
        ) {
            self.overload.notify_one();
        }
    }

    async fn send(
        &self,
        mut reports: mpsc::Receiver<Rejection>,
        output: &Writer<'_>,
    ) -> Result<()> {
        loop {
            let rejection = tokio::select! {
                message = reports.recv() => message.ok_or(End::Closed)?,
                _ = self.overload.notified() => Rejection::Screen("Too many pending video requests."),
            };
            // Video rejections must not block reading SDP answers or end healthy audio.
            let event = match rejection {
                Rejection::Screen(message) => VoiceEvent::ScreenError {
                    message: message.into(),
                },
                Rejection::Camera(message) => VoiceEvent::CameraError {
                    message: message.into(),
                },
                Rejection::E2ee(message) => VoiceEvent::E2eeError {
                    message: message.into(),
                },
            };
            let _ = output.event(event).await;
        }
    }
}

enum End {
    Closed,
    Message(&'static str),
}

#[derive(Clone, Copy)]
pub(super) enum AccessEvent {
    MembershipChanged(Uuid),
    Recheck,
}

pub(super) struct VoiceState {
    media: Media,
    pub(super) rooms: Rooms,
    access: broadcast::Sender<AccessEvent>,
}

#[cfg(test)]
pub(super) struct TestVoiceSession<'a>(room::Participation<'a>);

#[cfg(test)]
impl TestVoiceSession<'_> {
    pub(super) fn is_archived(&self) -> bool {
        self.0.archived.is_cancelled()
    }
}

#[cfg(test)]
pub(super) async fn test_voice_state(presence: broadcast::Sender<()>) -> VoiceState {
    VoiceState::start(
        MediaSettings {
            listen: "127.0.0.1:0".parse().expect("loopback address"),
            advertise: None,
        },
        presence,
    )
    .await
    .expect("test voice state")
}

#[cfg(test)]
pub(super) fn test_voice_session<'a>(
    voice: &'a VoiceState,
    member_id: Uuid,
    channel_id: Uuid,
) -> TestVoiceSession<'a> {
    TestVoiceSession(voice.rooms.join(member_id, "Test".into(), (channel_id, 1)))
}

impl VoiceState {
    pub(super) async fn start(
        settings: MediaSettings,
        presence: broadcast::Sender<()>,
    ) -> anyhow::Result<Self> {
        let (access, _) = broadcast::channel(64);
        Ok(Self {
            media: Media::listen(settings).await?,
            rooms: Rooms::new(presence),
            access,
        })
    }

    pub(super) fn access_events(&self) -> broadcast::Receiver<AccessEvent> {
        self.access.subscribe()
    }

    pub(super) fn notify_membership_changed(&self, member_id: Uuid) {
        let _ = self.access.send(AccessEvent::MembershipChanged(member_id));
    }

    pub(super) fn notify_recheck(&self) {
        let _ = self.access.send(AccessEvent::Recheck);
    }
}

pub(super) async fn upgrade(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Result<Response, ApiError> {
    if let Some(response) = super::protocol_error(&headers) {
        return Ok(response);
    }
    let digest = bearer_digest(&headers).ok_or(ApiError::UNAUTHORIZED)?;
    let (member_id, display_name) = ApiError::require_membership(
        time::timeout(ACCESS_TIMEOUT, state.store.authenticate(&digest))
            .await
            .map_err(|_| ApiError::INTERNAL)?
            .map_err(|error| ApiError::database("authorize voice access", error))?,
    )?;
    let upgrade = upgrade.map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "Open voice using a WebSocket connection.",
        )
    })?;
    if state.voice.is_none() {
        return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE, UNAVAILABLE));
    }
    Ok(upgrade
        .max_message_size(MAX_SIGNAL_BYTES)
        .max_frame_size(MAX_SIGNAL_BYTES)
        .write_buffer_size(0)
        .max_write_buffer_size(MAX_SIGNAL_BYTES + 1024)
        .on_upgrade(move |socket| session(socket, state, member_id, display_name, digest)))
}

async fn session(
    socket: WebSocket,
    state: Arc<AppState>,
    member_id: Uuid,
    display_name: String,
    digest: crate::secret::Digest,
) {
    let (mut output, mut input) = socket.split();
    if let Err(End::Message(message)) = serve_session(
        &mut input,
        &mut output,
        &state,
        member_id,
        display_name,
        &digest,
    )
    .await
    {
        let _ = write_event(
            &mut output,
            VoiceEvent::Ended {
                message: message.to_owned(),
            },
        )
        .await;
    }
    let _ = write_message(&mut output, Message::Close(None)).await;
}

async fn serve_session(
    input: &mut Input,
    output: &mut Output,
    state: &AppState,
    member_id: Uuid,
    display_name: String,
    digest: &crate::secret::Digest,
) -> Result<()> {
    let voice = state.voice.as_ref().expect("upgrade requires voice media");
    let access_events = voice.access_events();
    let first = time::timeout(JOIN_TIMEOUT, read_request(input))
        .await
        .map_err(|_| End::Message("Join a voice channel to start a voice session."))??;
    let (
        channel_id,
        screen_requested,
        camera_requested,
        e2ee_requested,
        audio_feedback,
        screen_feedback,
    ) = match first {
        VoiceRequest::Join {
            channel_id,
            screen,
            camera,
            e2ee,
            audio_feedback,
            screen_feedback,
        } => (
            Uuid::parse_str(&channel_id)
                .map_err(|_| End::Message("The voice channel ID is invalid."))?,
            screen,
            camera,
            e2ee,
            audio_feedback,
            screen_feedback,
        ),
        VoiceRequest::Leave => return Ok(()),
        _ => {
            return Err(End::Message(
                "Join a voice channel to start a voice session.",
            ));
        }
    };
    let revision =
        require_active_channel(check_access(&state.store, member_id, channel_id).await?)?;
    let peer = time::timeout(SDP_TIMEOUT, voice.media.peer())
        .await
        .map_err(|_| End::Message(UNAVAILABLE))?
        .map_err(|_| End::Message(UNAVAILABLE))?;
    let participation = match time::timeout(
        ACCESS_TIMEOUT,
        state
            .store
            .admit_voice(member_id, channel_id, revision, || {
                voice
                    .rooms
                    .join(member_id, display_name.clone(), (channel_id, revision))
            }),
    )
    .await
    .map_err(|_| End::Message(UNAVAILABLE))?
    .map_err(|error| {
        eprintln!("Could not admit voice session: {error}");
        End::Message(UNAVAILABLE)
    })? {
        Ok(participation) => participation,
        Err(access) => return Err(rejected_channel(access)),
    };
    participation
        .enable_e2ee(e2ee_requested)
        .map_err(End::Message)?;
    let (uplink, media) = time::timeout(
        SDP_TIMEOUT,
        peer.uplink(
            Arc::clone(&participation.source),
            screen_requested,
            camera_requested,
        ),
    )
    .await
    .map_err(|_| End::Message(UNAVAILABLE))?
    .map_err(|_| End::Message(UNAVAILABLE))?;
    let media = Arc::new(media);
    let screen = (!screen_requested.is_empty()).then(|| ScreenSession::new(Arc::clone(&media)));
    let camera = (!camera_requested.is_empty()).then(|| CameraSession::new(media));
    let awaiting_answer = AtomicBool::new(false);
    let (answer_tx, answer_rx) = mpsc::channel(1);
    let (rejections, reports) = mpsc::channel(16);
    let rejections = ScreenRejections {
        reports: rejections,
        overload: Notify::new(),
    };
    let output = Writer(Mutex::new(output));
    let mut signaling = Signaling {
        output: &output,
        awaiting_answer: &awaiting_answer,
        answers: answer_rx,
    };
    // Dropping participation stops media before any closing message is written to the socket.
    tokio::select! {
        biased;
        _ = participation.archived.cancelled() => Err(End::Message(ARCHIVED)),
        access = monitor_access(
            &state.store,
            member_id,
            channel_id,
            revision,
            &participation,
            digest,
            access_events,
        ) => access,
        _ = participation.source.stopped.cancelled() => Err(End::Message(
            if participation.source.revoked.load(Ordering::Acquire) {
                REMOVED
            } else {
                "This membership joined another voice session."
            },
        )),
        request = read_answers(input, answer_tx, &awaiting_answer, &participation, screen.as_ref(), camera.as_ref(), &rejections) => request,
        media = monitor_media(uplink, &participation) => media,
        result = signaling.run(&peer, &participation, screen.as_ref(), camera.as_ref(), audio_feedback, screen_feedback) => result,
        result = rejections.send(reports, &output) => result,
    }
}

async fn check_access(store: &Store, member_id: Uuid, channel_id: Uuid) -> Result<VoiceAccess> {
    time::timeout(ACCESS_TIMEOUT, store.voice_access(member_id, channel_id))
        .await
        .map_err(|_| End::Message("The server could not check voice access."))?
        .map_err(|error| {
            eprintln!("Could not check voice access: {error}");
            End::Message("The server could not check voice access.")
        })
}

fn require_active_channel(access: VoiceAccess) -> Result<i64> {
    match access {
        VoiceAccess::Active(revision) => Ok(revision),
        other => Err(rejected_channel(other)),
    }
}

fn rejected_channel(access: VoiceAccess) -> End {
    End::Message(match access {
        VoiceAccess::MembershipRemoved => REMOVED,
        VoiceAccess::ChannelMissing => MISSING,
        VoiceAccess::Active(_) | VoiceAccess::ChannelArchived => ARCHIVED,
    })
}

async fn monitor_access(
    store: &Store,
    member_id: Uuid,
    channel_id: Uuid,
    revision: i64,
    participation: &Participation<'_>,
    digest: &crate::secret::Digest,
    mut events: broadcast::Receiver<AccessEvent>,
) -> Result<()> {
    let mut recheck = time::interval_at(Instant::now() + ACCESS_RECHECK, ACCESS_RECHECK);
    recheck.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = recheck.tick() => {}
            event = events.recv() => match event {
                Ok(AccessEvent::MembershipChanged(changed)) if changed != member_id => continue,
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    return Err(End::Message(UNAVAILABLE));
                }
            },
        }
        match time::timeout(ACCESS_TIMEOUT, store.credential_member(digest)).await {
            Ok(Ok(crate::store::MembershipAccess::Active(id))) if id == member_id => {}
            Ok(Ok(crate::store::MembershipAccess::Active(_)))
            | Ok(Ok(crate::store::MembershipAccess::Unknown)) => {
                return Err(End::Message("Your session has ended. Sign in again."));
            }
            Ok(Ok(crate::store::MembershipAccess::Removed)) => {
                return Err(End::Message(REMOVED));
            }
            _ => return Err(End::Message(UNAVAILABLE)),
        }
        let access = check_access(store, member_id, channel_id).await?;
        match access {
            VoiceAccess::Active(current) if current == revision => {}
            VoiceAccess::Active(_) | VoiceAccess::ChannelArchived => {
                participation.archived.cancel();
                return Err(End::Message(ARCHIVED));
            }
            VoiceAccess::MembershipRemoved => return Err(End::Message(REMOVED)),
            VoiceAccess::ChannelMissing => return Err(End::Message(MISSING)),
        }
    }
}

enum MediaConnection {
    Starting(Instant),
    Active,
    Recovering(Instant),
}

impl MediaConnection {
    // Only the first connection activates participation.
    fn observe(&mut self, state: ConnectionState, now: Instant) -> Result<bool> {
        match state {
            ConnectionState::Connected => {
                let activate = matches!(self, Self::Starting(_));
                *self = Self::Active;
                Ok(activate)
            }
            ConnectionState::Disconnected => match self {
                Self::Starting(_) => Err(self.failure()),
                Self::Active => {
                    *self = Self::Recovering(now + DISCONNECT_GRACE);
                    Ok(false)
                }
                Self::Recovering(_) => Ok(false),
            },
            ConnectionState::Failed | ConnectionState::Closed => Err(self.failure()),
            _ => Ok(false),
        }
    }

    fn deadline(&self) -> Option<Instant> {
        match *self {
            Self::Starting(deadline) | Self::Recovering(deadline) => Some(deadline),
            Self::Active => None,
        }
    }

    fn failure(&self) -> End {
        End::Message(if matches!(self, Self::Starting(_)) {
            UNAVAILABLE
        } else {
            LOST_MEDIA
        })
    }

    async fn wait_for_change(&self, uplink: &mut Uplink) -> Result<()> {
        let deadline = self.deadline();
        tokio::select! {
            biased;
            _ = uplink.lost.cancelled() => Err(End::Message(LOST_MEDIA)),
            changed = uplink.state.changed() => changed.map_err(|_| End::Message(LOST_MEDIA)),
            _ = async {
                match deadline {
                    Some(at) => time::sleep_until(at).await,
                    None => std::future::pending().await,
                }
            } => Err(self.failure()),
        }
    }
}

async fn monitor_media(mut uplink: Uplink, participation: &Participation<'_>) -> Result<()> {
    let mut connection = MediaConnection::Starting(Instant::now() + CONNECT_TIMEOUT);
    loop {
        if connection.observe(*uplink.state.borrow_and_update(), Instant::now())? {
            participation.activate();
        }
        connection.wait_for_change(&mut uplink).await?;
    }
}

async fn read_request(input: &mut Input) -> Result<VoiceRequest> {
    loop {
        match time::timeout(READ_TIMEOUT, input.next()).await {
            Ok(Some(Ok(Message::Text(json)))) => {
                return serde_json::from_str(&json).map_err(|_| End::Message(INVALID_SIGNAL));
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            Ok(Some(Ok(Message::Binary(_)))) => return Err(End::Message(INVALID_SIGNAL)),
            _ => return Err(End::Closed),
        }
    }
}

async fn read_answers(
    input: &mut Input,
    answers: mpsc::Sender<String>,
    awaiting_answer: &AtomicBool,
    participation: &Participation<'_>,
    screen: Option<&ScreenSession>,
    camera: Option<&CameraSession>,
    rejections: &ScreenRejections,
) -> Result<()> {
    loop {
        match read_request(input).await? {
            VoiceRequest::Leave => return Ok(()),
            VoiceRequest::SetMuted { muted } => participation.set_muted(muted),
            VoiceRequest::Speaking { active } => participation.set_speaking(active),
            VoiceRequest::Answer { sdp } if awaiting_answer.swap(false, Ordering::Relaxed) => {
                answers
                    .try_send(sdp)
                    .map_err(|_| End::Message(INVALID_ANSWER))?;
            }
            request @ (VoiceRequest::StartScreenShare
            | VoiceRequest::StopScreenShare { .. }
            | VoiceRequest::WatchScreenShare { .. }
            | VoiceRequest::UnwatchScreenShare { .. }) => {
                if let Err(message) = screen
                    .ok_or("This voice session did not opt into screen sharing.")
                    .and_then(|screen| screen.handle(participation, request))
                {
                    rejections.record(message);
                }
            }
            request @ (VoiceRequest::StartCamera
            | VoiceRequest::StopCamera { .. }
            | VoiceRequest::WatchCamera { .. }
            | VoiceRequest::UnwatchCamera { .. }) => {
                if let Err(message) = camera
                    .ok_or("This voice session did not opt into camera video.")
                    .and_then(|camera| camera.handle(participation, request))
                {
                    rejections.record_camera(message);
                }
            }
            VoiceRequest::E2eeKeyPackage { version, package } => {
                if let Err(message) = participation.relay_key_package(version, package) {
                    rejections.record_e2ee(message);
                }
            }
            VoiceRequest::E2eeWelcome {
                version,
                members,
                welcome,
            } => {
                if let Err(message) = participation.relay_welcome(version, members, welcome) {
                    rejections.record_e2ee(message);
                }
            }
            _ => return Err(End::Message(INVALID_SIGNAL)),
        }
    }
}

struct Signaling<'a, 'socket> {
    output: &'a Writer<'socket>,
    awaiting_answer: &'a AtomicBool,
    answers: mpsc::Receiver<String>,
}

impl Signaling<'_, '_> {
    async fn run(
        &mut self,
        peer: &Peer,
        participation: &Participation<'_>,
        screen: Option<&ScreenSession>,
        camera: Option<&CameraSession>,
        audio_feedback: bool,
        screen_feedback: bool,
    ) -> Result<()> {
        let e2ee = participation.e2ee_active();
        if e2ee {
            self.output
                .event(VoiceEvent::E2eeCapabilities { supported: true })
                .await?;
        }
        // Audio sources are announced only once ICE and DTLS have connected.
        self.exchange_offer(peer).await?;
        participation.source.ready.cancelled().await;
        let mut changes = participation.changes.clone();
        let mut screen_changes = participation.screen_changes.clone();
        let mut camera_changes = participation.camera_changes.clone();
        let mut last_screen = None;
        let screen_state = if let Some(screen) = screen {
            let caps = screen.negotiate().await;
            self.output
                .event(VoiceEvent::ScreenCapabilities { screen: caps })
                .await?;
            !caps.is_empty()
        } else {
            false
        };
        if let Some(screen) = screen.filter(|_| screen_state) {
            self.update_screen(screen, participation, &mut last_screen)
                .await?;
        }
        let mut last_camera = None;
        let camera_state = if let Some(camera) = camera {
            let caps = camera.negotiate().await;
            self.output
                .event(VoiceEvent::CameraCapabilities { camera: caps })
                .await?;
            !caps.is_empty()
        } else {
            false
        };
        if let Some(camera) = camera.filter(|_| camera_state) {
            self.update_camera(camera, participation, &mut last_camera)
                .await?;
        }
        let mut last_e2ee = None;
        if e2ee {
            self.update_e2ee(participation, &mut last_e2ee).await?;
        }
        let mut e2ee_events = participation.e2ee_events();
        let mut tracks = ForwardTracks::new(participation.id());
        let mut feedback = participation.source.quality.subscribe();
        let mut quality_events =
            screen_feedback.then(|| screen_quality(Arc::clone(&participation.source)));
        let mut feedback_tick = time::interval(FEEDBACK_INTERVAL);
        feedback_tick.set_missed_tick_behavior(MissedTickBehavior::Skip);
        let mut ping = time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
        ping.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            changes.borrow_and_update();
            camera_changes.borrow_and_update();
            let changed = time::timeout(SDP_TIMEOUT, tracks.update(peer, participation))
                .await
                .map_err(|_| End::Message(LOST_MEDIA))?
                .map_err(|_| End::Message(LOST_MEDIA))?;
            tracks.sync_feedback();
            if changed {
                self.exchange_offer(peer).await?;
            }
            if let Some(camera) = camera.filter(|_| camera_state) {
                self.update_camera(camera, participation, &mut last_camera)
                    .await?;
            }
            if e2ee {
                self.update_e2ee(participation, &mut last_e2ee).await?;
            }
            loop {
                tokio::select! {
                    changed = changes.changed() => {
                        changed.map_err(|_| End::Closed)?;
                        break;
                    }
                    _ = ping.tick() => self.output.ping().await?,
                    _ = feedback_tick.tick() => tracks.sync_feedback(),
                    changed = feedback.changed(), if audio_feedback => {
                        changed.map_err(|_| End::Closed)?;
                        let quality = *feedback.borrow_and_update();
                        self.output.event(VoiceEvent::ListenerQuality { quality }).await?;
                    }
                    quality = async {
                        match quality_events.as_mut() {
                            Some(events) => events.recv().await,
                            None => std::future::pending().await,
                        }
                    }, if screen_feedback => {
                        let Some(quality) = quality else { continue };
                        self.output.event(VoiceEvent::ScreenQuality { quality }).await?;
                    }
                    _ = screen_changes.changed(), if screen_state => {
                        self.update_screen(screen.unwrap(), participation, &mut last_screen).await?;
                    }
                    _ = camera_changes.changed(), if camera_state => {
                        self.update_camera(camera.unwrap(), participation, &mut last_camera).await?;
                    }
                    _ = async { screen.unwrap().changed.notified().await }, if screen_state => {
                        self.update_screen(screen.unwrap(), participation, &mut last_screen).await?;
                    }
                    _ = async { camera.unwrap().changed.notified().await }, if camera_state => {
                        self.update_camera(camera.unwrap(), participation, &mut last_camera).await?;
                    }
                    event = e2ee_events.recv(), if e2ee => {
                        let event = match event {
                            Ok(E2eeRelay::KeyPackage { version, member_id, package }) => {
                                VoiceEvent::E2eeKeyPackage {
                                    version,
                                    member_id: member_id.to_string(),
                                    package,
                                }
                            }
                            Ok(E2eeRelay::Welcome { version, from, members, welcome }) => {
                                VoiceEvent::E2eeWelcome {
                                    version,
                                    from: from.to_string(),
                                    members,
                                    welcome,
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => continue,
                            Err(broadcast::error::RecvError::Closed) => return Err(End::Closed),
                        };
                        self.output.event(event).await?;
                    }
                }
            }
        }
    }

    async fn update_screen(
        &mut self,
        screen: &ScreenSession,
        participation: &Participation<'_>,
        last: &mut Option<ScreenState>,
    ) -> Result<()> {
        let state = screen.state(participation);
        if last.as_ref() != Some(&state) {
            let (share, watching) = state.clone();
            *last = Some(state);
            self.output
                .event(VoiceEvent::ScreenState { share, watching })
                .await?;
        }
        Ok(())
    }

    async fn update_e2ee(
        &mut self,
        participation: &Participation<'_>,
        last: &mut Option<u64>,
    ) -> Result<()> {
        if let Some((version, members, leader, _)) = participation.e2ee_roster()
            && *last != Some(version)
        {
            *last = Some(version);
            self.output
                .event(VoiceEvent::E2eeRoster {
                    version,
                    members,
                    leader: leader.map(|id| id.to_string()),
                })
                .await?;
        }
        Ok(())
    }

    async fn update_camera(
        &mut self,
        camera: &CameraSession,
        participation: &Participation<'_>,
        last: &mut Option<(Vec<voice_protocol::CameraInfo>, Option<String>)>,
    ) -> Result<()> {
        let state = camera.state(participation);
        if last.as_ref() != Some(&state) {
            let (cameras, watching) = state.clone();
            *last = Some(state);
            self.output
                .event(VoiceEvent::CameraState { cameras, watching })
                .await?;
        }
        Ok(())
    }

    async fn exchange_offer(&mut self, peer: &Peer) -> Result<()> {
        let sdp = time::timeout(SDP_TIMEOUT, peer.offer())
            .await
            .map_err(|_| End::Message(UNAVAILABLE))?
            .map_err(|_| End::Message(UNAVAILABLE))?;
        self.awaiting_answer.store(true, Ordering::Relaxed);
        self.output.event(VoiceEvent::Offer { sdp }).await?;
        let sdp = time::timeout(SDP_TIMEOUT, self.answers.recv())
            .await
            .map_err(|_| End::Message("The voice media answer timed out."))?
            .ok_or(End::Closed)?;
        let answer =
            RTCSessionDescription::answer(sdp).map_err(|_| End::Message(INVALID_ANSWER))?;
        time::timeout(SDP_TIMEOUT, peer.set_answer(answer))
            .await
            .map_err(|_| End::Message(INVALID_ANSWER))?
            .map_err(|_| End::Message(INVALID_ANSWER))
    }
}

/// Forwards the worst viewer's quality for the member's own share while it is active.
fn screen_quality(source: Arc<Source>) -> mpsc::Receiver<ListenerQuality> {
    let (tx, rx) = mpsc::channel(4);
    tokio::spawn(async move {
        let mut own_share = source.screen.subscribe();
        loop {
            let share = own_share
                .borrow_and_update()
                .clone()
                .filter(|share| !share.stopped.is_cancelled() && share.owner == source.member_id);
            let Some(share) = share else {
                tokio::select! {
                    biased;
                    _ = source.stopped.cancelled() => return,
                    _ = tx.closed() => return,
                    changed = own_share.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        continue;
                    }
                }
            };
            let mut quality = share.quality.subscribe();
            loop {
                let next = *quality.borrow_and_update();
                if tx.send(next).await.is_err() {
                    return;
                }
                tokio::select! {
                    biased;
                    _ = source.stopped.cancelled() => return,
                    _ = tx.closed() => return,
                    changed = own_share.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        break;
                    }
                    changed = quality.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                }
            }
        }
    });
    rx
}

async fn write_event(output: &mut Output, event: VoiceEvent) -> Result<()> {
    let json = serde_json::to_string(&event).map_err(|_| End::Closed)?;
    write_message(output, Message::Text(json.into())).await
}

async fn write_message(output: &mut Output, message: Message) -> Result<()> {
    time::timeout(WRITE_TIMEOUT, output.send(message))
        .await
        .map_err(|_| End::Closed)?
        .map_err(|_| End::Closed)
}
