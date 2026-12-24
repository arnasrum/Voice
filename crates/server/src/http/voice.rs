mod media;
mod room;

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
    sync::{broadcast, mpsc},
    time::{self, Instant, MissedTickBehavior},
};
use uuid::Uuid;
use voice_protocol::{VoiceEvent, VoiceRequest};
use webrtc::peer_connection::{
    peer_connection_state::RTCPeerConnectionState as ConnectionState,
    sdp::session_description::RTCSessionDescription,
};

use super::{ApiError, AppState, MediaSettings, bearer_digest};
use crate::store::{Store, VoiceAccess};
use media::{ForwardTracks, Media, Peer, Uplink};
use room::{Participation, Rooms};

const MAX_SIGNAL_BYTES: usize = 1024 * 1024;
const JOIN_TIMEOUT: Duration = Duration::from_secs(5);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);
const SDP_TIMEOUT: Duration = Duration::from_secs(8);
const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
const ACCESS_POLL: Duration = Duration::from_millis(500);
const ACCESS_TIMEOUT: Duration = Duration::from_secs(2);
const PING_INTERVAL: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(30);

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

enum End {
    Closed,
    Message(&'static str),
}

pub(super) struct VoiceState {
    media: Media,
    pub(super) rooms: Rooms,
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
        Ok(Self {
            media: Media::listen(settings).await?,
            rooms: Rooms::new(presence),
        })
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
    let first = time::timeout(JOIN_TIMEOUT, read_request(input))
        .await
        .map_err(|_| End::Message("Join a voice channel to start a voice session."))??;
    let channel_id = match first {
        VoiceRequest::Join { channel_id } => Uuid::parse_str(&channel_id)
            .map_err(|_| End::Message("The voice channel ID is invalid."))?,
        VoiceRequest::Leave => return Ok(()),
        VoiceRequest::Answer { .. }
        | VoiceRequest::SetMuted { .. }
        | VoiceRequest::Speaking { .. } => {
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
    let uplink = time::timeout(SDP_TIMEOUT, peer.uplink(Arc::clone(&participation.source)))
        .await
        .map_err(|_| End::Message(UNAVAILABLE))?
        .map_err(|_| End::Message(UNAVAILABLE))?;
    let awaiting_answer = AtomicBool::new(false);
    let (answer_tx, answer_rx) = mpsc::channel(1);
    let mut signaling = Signaling {
        output,
        awaiting_answer: &awaiting_answer,
        answers: answer_rx,
    };
    // Dropping participation stops media before any closing message is written to the socket.
    tokio::select! {
        biased;
        _ = participation.archived.cancelled() => Err(End::Message(ARCHIVED)),
        access = monitor_access(&state.store, member_id, channel_id, revision, &participation, digest) => access,
        _ = participation.source.stopped.cancelled() => Err(End::Message("This membership joined another voice session.")),
        request = read_answers(input, answer_tx, &awaiting_answer, &participation) => request,
        media = monitor_media(uplink, &participation) => media,
        result = signaling.run(&peer, &participation) => result,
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
) -> Result<()> {
    let mut poll = time::interval_at(Instant::now() + ACCESS_POLL, ACCESS_POLL);
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        poll.tick().await;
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

async fn monitor_media(mut uplink: Uplink, participation: &Participation<'_>) -> Result<()> {
    let mut connected = false;
    let deadline = time::sleep(CONNECT_TIMEOUT);
    tokio::pin!(deadline);
    loop {
        match *uplink.state.borrow_and_update() {
            ConnectionState::Connected if !connected => {
                participation.activate();
                connected = true;
            }
            ConnectionState::Disconnected | ConnectionState::Failed | ConnectionState::Closed => {
                return Err(End::Message(if connected {
                    LOST_MEDIA
                } else {
                    UNAVAILABLE
                }));
            }
            _ => {}
        }
        tokio::select! {
            _ = &mut deadline, if !connected => return Err(End::Message(UNAVAILABLE)),
            _ = uplink.lost.cancelled() => return Err(End::Message(LOST_MEDIA)),
            changed = uplink.state.changed() => {
                if changed.is_err() {
                    return Err(End::Message(LOST_MEDIA));
                }
            }
        }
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
            _ => return Err(End::Message(INVALID_SIGNAL)),
        }
    }
}

struct Signaling<'a> {
    output: &'a mut Output,
    awaiting_answer: &'a AtomicBool,
    answers: mpsc::Receiver<String>,
}

impl Signaling<'_> {
    async fn run(&mut self, peer: &Peer, participation: &Participation<'_>) -> Result<()> {
        // The first offer contains only the uplink. Publish the source and add listeners
        // after ICE and DTLS connect, never just because signaling is available.
        self.exchange_offer(peer).await?;
        participation.source.ready.cancelled().await;
        let mut changes = participation.changes.clone();
        let mut tracks = ForwardTracks::default();
        let mut ping = time::interval_at(Instant::now() + PING_INTERVAL, PING_INTERVAL);
        ping.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            changes.borrow_and_update();
            let changed = time::timeout(SDP_TIMEOUT, tracks.update(peer, participation))
                .await
                .map_err(|_| End::Message(LOST_MEDIA))?
                .map_err(|_| End::Message(LOST_MEDIA))?;
            if changed {
                self.exchange_offer(peer).await?;
            }
            loop {
                tokio::select! {
                    changed = changes.changed() => {
                        changed.map_err(|_| End::Closed)?;
                        break;
                    }
                    _ = ping.tick() => write_message(self.output, Message::Ping(Default::default())).await?,
                }
            }
        }
    }

    async fn exchange_offer(&mut self, peer: &Peer) -> Result<()> {
        let sdp = time::timeout(SDP_TIMEOUT, peer.offer())
            .await
            .map_err(|_| End::Message(UNAVAILABLE))?
            .map_err(|_| End::Message(UNAVAILABLE))?;
        self.awaiting_answer.store(true, Ordering::Relaxed);
        write_event(self.output, VoiceEvent::Offer { sdp }).await?;
        let sdp = time::timeout(SDP_TIMEOUT, self.answers.recv())
            .await
            .map_err(|_| End::Message("The voice media answer timed out."))?
            .ok_or(End::Closed)?;
        let answer =
            RTCSessionDescription::answer(sdp).map_err(|_| End::Message(INVALID_ANSWER))?;
        time::timeout(
            SDP_TIMEOUT,
            peer.connection().set_remote_description(answer),
        )
        .await
        .map_err(|_| End::Message(INVALID_ANSWER))?
        .map_err(|_| End::Message(INVALID_ANSWER))
    }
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
