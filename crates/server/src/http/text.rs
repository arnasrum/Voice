use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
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
use sqlx::postgres::PgListener;
use tokio::{
    sync::broadcast,
    time::{self, Instant, MissedTickBehavior},
};
use uuid::Uuid;
use voice_protocol::{DirectMessage, TextEvent, TextMessage, TextRequest};

use super::{ApiError, AppState, bearer_digest};
use crate::{
    previews::{extract_first_url, preview_from_fetch},
    store::{DatabaseError, MembershipAccess, TextError},
};

const MAX_REQUEST_BYTES: usize = 4 * 1024 * 1024;
const LISTENER_RETRY_INTERVAL: Duration = Duration::from_secs(1);
const PRUNE_INTERVAL: Duration = Duration::from_secs(60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const LIVE_BUFFER: usize = 256;
const TYPING_TTL: Duration = Duration::from_secs(5);
const TYPING_COALESCE: Duration = Duration::from_millis(750);
const TYPING_SWEEP_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TypingTarget {
    Channel(Uuid),
    Direct(Uuid),
}

#[derive(Clone)]
struct TypingEntry {
    member_name: String,
    target: TypingTarget,
    expires_at: Instant,
    last_emitted: Instant,
}

pub(super) struct TextState {
    retention_days: Option<i32>,
    live: broadcast::Sender<LiveEvent>,
    presence: broadcast::Sender<()>,
    online: broadcast::Sender<()>,
    online_sessions: Mutex<HashMap<Uuid, usize>>,
    typing: Mutex<HashMap<Uuid, TypingEntry>>,
}

impl TextState {
    pub(super) fn new(retention_days: Option<i32>, presence: broadcast::Sender<()>) -> Self {
        Self {
            retention_days,
            live: broadcast::channel(LIVE_BUFFER).0,
            presence,
            online: broadcast::channel(LIVE_BUFFER).0,
            online_sessions: Mutex::new(HashMap::new()),
            typing: Mutex::new(HashMap::new()),
        }
    }

    fn typing_event(
        member_id: Uuid,
        member_name: &str,
        target: TypingTarget,
        typing: bool,
    ) -> LiveEvent {
        LiveEvent::Typing {
            target,
            member_id,
            member_name: member_name.to_owned(),
            typing,
        }
    }

    fn expire_typing_locked(
        entries: &mut HashMap<Uuid, TypingEntry>,
        now: Instant,
    ) -> Vec<LiveEvent> {
        let expired: Vec<Uuid> = entries
            .iter()
            .filter(|(_, entry)| entry.expires_at <= now)
            .map(|(member_id, _)| *member_id)
            .collect();
        let mut events = Vec::new();
        for member_id in expired {
            if let Some(entry) = entries.remove(&member_id) {
                events.push(Self::typing_event(
                    member_id,
                    &entry.member_name,
                    entry.target,
                    false,
                ));
            }
        }
        events
    }

    fn typing_update_at(
        &self,
        now: Instant,
        member_id: Uuid,
        member_name: &str,
        target: TypingTarget,
        typing: bool,
    ) -> Vec<LiveEvent> {
        let mut entries = self
            .typing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut events = Self::expire_typing_locked(&mut entries, now);
        if typing {
            if let Some(entry) = entries.get_mut(&member_id) {
                if entry.target == target {
                    entry.expires_at = now + TYPING_TTL;
                    if now.duration_since(entry.last_emitted) >= TYPING_COALESCE {
                        entry.last_emitted = now;
                        entry.member_name = member_name.to_owned();
                        events.push(Self::typing_event(member_id, member_name, target, true));
                    }
                } else {
                    let old = std::mem::replace(
                        entry,
                        TypingEntry {
                            member_name: member_name.to_owned(),
                            target,
                            expires_at: now + TYPING_TTL,
                            last_emitted: now,
                        },
                    );
                    events.push(Self::typing_event(
                        member_id,
                        &old.member_name,
                        old.target,
                        false,
                    ));
                    events.push(Self::typing_event(member_id, member_name, target, true));
                }
            } else {
                entries.insert(
                    member_id,
                    TypingEntry {
                        member_name: member_name.to_owned(),
                        target,
                        expires_at: now + TYPING_TTL,
                        last_emitted: now,
                    },
                );
                events.push(Self::typing_event(member_id, member_name, target, true));
            }
        } else if entries
            .get(&member_id)
            .is_some_and(|entry| Some(entry.target) == Some(target))
        {
            if let Some(entry) = entries.remove(&member_id) {
                events.push(Self::typing_event(
                    member_id,
                    &entry.member_name,
                    entry.target,
                    false,
                ));
            }
        }
        events
    }

    fn publish_typing(&self, events: Vec<LiveEvent>) {
        for event in events {
            let _ = self.live.send(event);
        }
    }

    fn set_typing(&self, member_id: Uuid, member_name: &str, target: TypingTarget, typing: bool) {
        let events = self.typing_update_at(Instant::now(), member_id, member_name, target, typing);
        self.publish_typing(events);
    }

    pub(super) fn clear_member_typing(&self, member_id: Uuid) {
        self.clear_typing(member_id, None);
    }

    pub(super) fn notify_channels_changed(&self) {
        let _ = self.live.send(LiveEvent::ChannelsChanged);
    }

    fn clear_typing(&self, member_id: Uuid, target: Option<TypingTarget>) {
        let now = Instant::now();
        let events = {
            let mut entries = self
                .typing
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let mut events = Self::expire_typing_locked(&mut entries, now);
            let matches = entries
                .get(&member_id)
                .is_some_and(|entry| target.is_none_or(|target| entry.target == target));
            if matches && let Some(entry) = entries.remove(&member_id) {
                events.push(Self::typing_event(
                    member_id,
                    &entry.member_name,
                    entry.target,
                    false,
                ));
            }
            events
        };
        self.publish_typing(events);
    }

    fn expire_typing(&self, now: Instant) {
        let events = {
            let mut entries = self
                .typing
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            Self::expire_typing_locked(&mut entries, now)
        };
        self.publish_typing(events);
    }

    fn connect_member(&self, member_id: Uuid) {
        {
            let mut sessions = self
                .online_sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *sessions.entry(member_id).or_default() += 1;
        }
        let _ = self.online.send(());
    }

    fn disconnect_member(&self, member_id: Uuid) {
        {
            let mut sessions = self
                .online_sessions
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(count) = sessions.get_mut(&member_id) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    sessions.remove(&member_id);
                }
            }
        }
        let _ = self.online.send(());
    }

    fn online_members(&self) -> Vec<String> {
        let sessions = self
            .online_sessions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut members: Vec<String> = sessions.keys().map(Uuid::to_string).collect();
        members.sort();
        members
    }

    pub(super) fn retention_days(&self) -> Option<i32> {
        self.retention_days
    }
}

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy)]
enum MarkerTarget {
    Channel(Uuid),
    Direct(Uuid),
}

#[derive(Clone)]
enum LiveEvent {
    Message {
        channel_id: Uuid,
        id: i64,
    },
    Preview {
        channel_id: Uuid,
        message_id: i64,
    },
    ChannelMutation {
        channel_id: Uuid,
        message_id: i64,
        deleted_author: Option<Uuid>,
        mentions_changed: Arc<[Uuid]>,
    },
    DirectMutation {
        conversation_id: Uuid,
        message_id: i64,
        participants: [Uuid; 2],
        deleted: bool,
    },
    DirectSend {
        conversation_id: Uuid,
        message_id: i64,
        participants: [Uuid; 2],
    },
    ReadMarker {
        member_id: Uuid,
        origin_session: u64,
        target: MarkerTarget,
    },
    Typing {
        target: TypingTarget,
        member_id: Uuid,
        member_name: String,
        typing: bool,
    },
    ChannelsChanged,
    MembershipChanged {
        member_id: Uuid,
    },
    Reload,
}

struct Selection {
    channel_id: Uuid,
    history_through: i64,
}

enum SessionEnd {
    Disconnected,
    MembershipRemoved,
    Database(DatabaseError),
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
    let (member_id, _) = ApiError::require_membership(
        state
            .store
            .authenticate(&digest)
            .await
            .map_err(|error| ApiError::database("authorize text access", error))?,
    )?;
    let upgrade = upgrade.map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "Open text using a WebSocket connection.",
        )
    })?;
    Ok(upgrade
        .max_message_size(MAX_REQUEST_BYTES)
        .max_frame_size(MAX_REQUEST_BYTES)
        .on_upgrade(move |socket| session(socket, state, member_id, digest)))
}

pub(super) async fn forward_live(state: Arc<AppState>, mut listener: PgListener) {
    loop {
        match listener.try_recv().await {
            Ok(Some(notification)) => {
                let payload = notification.payload();
                if payload == "channels" {
                    let _ = state.text.live.send(LiveEvent::ChannelsChanged);
                    if let Some(voice) = &state.voice {
                        voice.notify_recheck();
                    }
                } else if let Some(rest) = payload.strip_prefix("preview:") {
                    if let Some((channel_id, message_id)) = rest.split_once(':')
                        && let (Ok(channel_id), Ok(message_id)) =
                            (Uuid::parse_str(channel_id), message_id.parse())
                    {
                        let _ = state.text.live.send(LiveEvent::Preview {
                            channel_id,
                            message_id,
                        });
                    }
                } else if let Some(rest) = payload.strip_prefix("membership:") {
                    if let Ok(member_id) = rest.parse() {
                        let _ = state
                            .text
                            .live
                            .send(LiveEvent::MembershipChanged { member_id });
                        if let Some(voice) = &state.voice {
                            voice.notify_membership_changed(member_id);
                        }
                    }
                } else if let Some(event) = parse_mutation(payload) {
                    let _ = state.text.live.send(event);
                } else if let Some((channel_id, id)) = payload.split_once(':')
                    && let (Ok(channel_id), Ok(id)) = (Uuid::parse_str(channel_id), id.parse())
                {
                    let _ = state.text.live.send(LiveEvent::Message { channel_id, id });
                }
            }
            Ok(None) => {
                // The listener resubscribed; reconnect clients to repair the gap from history.
                let _ = state.text.live.send(LiveEvent::Reload);
                if let Some(voice) = &state.voice {
                    voice.notify_recheck();
                }
            }
            Err(error) => {
                let error = DatabaseError::from(error);
                eprintln!("Could not listen for committed text: {error}");
                drop(listener);
                loop {
                    match state.store.listen_text().await {
                        Ok(active) => {
                            listener = active;
                            let _ = state.text.live.send(LiveEvent::Reload);
                            if let Some(voice) = &state.voice {
                                voice.notify_recheck();
                            }
                            break;
                        }
                        Err(_) => time::sleep(LISTENER_RETRY_INTERVAL).await,
                    }
                }
            }
        }
    }
}

fn parse_mutation(payload: &str) -> Option<LiveEvent> {
    let mut parts = payload.split(':');
    let kind = parts.next()?;
    if !matches!(
        kind,
        "edit" | "delete" | "direct_edit" | "direct_delete" | "direct_send"
    ) {
        return None;
    }
    let target = parts.next()?.parse().ok()?;
    let message_id = parts.next()?.parse().ok()?;
    if kind == "direct_send" {
        return Some(LiveEvent::DirectSend {
            conversation_id: target,
            message_id,
            participants: [parts.next()?.parse().ok()?, parts.next()?.parse().ok()?],
        });
    }
    if matches!(kind, "direct_edit" | "direct_delete") {
        return Some(LiveEvent::DirectMutation {
            conversation_id: target,
            message_id,
            participants: [parts.next()?.parse().ok()?, parts.next()?.parse().ok()?],
            deleted: kind == "direct_delete",
        });
    }
    let deleted_author = if kind == "delete" {
        Some(parts.next()?.parse().ok()?)
    } else {
        None
    };
    let mentions = parts.next()?;
    let mentions_changed = if mentions.is_empty() {
        Arc::from([])
    } else {
        mentions
            .split(',')
            .map(str::parse)
            .collect::<Result<Arc<[_]>, _>>()
            .ok()?
    };
    Some(LiveEvent::ChannelMutation {
        channel_id: target,
        message_id,
        deleted_author,
        mentions_changed,
    })
}

pub(super) async fn expire_typing_periodically(state: Arc<AppState>) {
    let mut interval = time::interval_at(
        Instant::now() + TYPING_SWEEP_INTERVAL,
        TYPING_SWEEP_INTERVAL,
    );
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        state.text.expire_typing(Instant::now());
    }
}

pub(super) async fn prune_periodically(state: Arc<AppState>, retention_days: i32) {
    let mut interval = time::interval_at(Instant::now() + PRUNE_INTERVAL, PRUNE_INTERVAL);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        match state.store.prune_text(retention_days).await {
            Ok(true) => {
                // Pruning can change unread/mention counts and remove marker targets.
                let _ = state.text.live.send(LiveEvent::Reload);
            }
            Ok(false) => {}
            Err(error) => eprintln!("Could not prune expired text: {error}"),
        }
    }
}

async fn session(
    mut socket: WebSocket,
    state: Arc<AppState>,
    member_id: Uuid,
    digest: crate::secret::Digest,
) {
    let session_id = NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed);
    state.text.connect_member(member_id);
    let result = session_events(&mut socket, &state, member_id, &digest, session_id).await;
    state.text.disconnect_member(member_id);
    state.text.clear_typing(member_id, None);
    match result {
        Ok(()) | Err(SessionEnd::Disconnected) => {}
        Err(SessionEnd::MembershipRemoved) => {
            let _ = write_event(&mut socket, &TextEvent::MembershipRemoved).await;
        }
        Err(SessionEnd::Database(error)) => eprintln!("Could not serve text: {error}"),
    }
    let _ = time::timeout(WRITE_TIMEOUT, socket.send(Message::Close(None))).await;
}

async fn session_events(
    socket: &mut WebSocket,
    state: &AppState,
    member_id: Uuid,
    digest: &crate::secret::Digest,
    session_id: u64,
) -> Result<(), SessionEnd> {
    let mut live = state.text.live.subscribe();
    let mut presence = state.text.presence.subscribe();
    let mut online = state.text.online.subscribe();
    let mut selection = None;
    let mut published_channels = None;
    refresh_channels(socket, state, member_id, &mut published_channels).await?;
    let rooms = state
        .voice
        .as_ref()
        .map(|voice| voice.rooms.presence_snapshot())
        .unwrap_or_default();
    write_event(socket, &TextEvent::VoicePresence { rooms }).await?;
    write_event(
        socket,
        &TextEvent::OnlinePresence {
            members: state.text.online_members(),
        },
    )
    .await?;

    loop {
        tokio::select! {
            frame = socket.recv() => {
                let (event, marker) = match frame {
                    Some(Ok(Message::Text(json))) => match serde_json::from_str(json.as_str()) {
                        Ok(request) => {
                            let marker = marker_target(&request);
                            (handle_request(state, member_id, &mut selection, request).await?, marker)
                        }
                        Err(_) => (invalid_request(state, member_id).await?, None),
                    },
                    Some(Ok(Message::Binary(_))) => (invalid_request(state, member_id).await?, None),
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Ok(()),
                };
                let accepted = matches!(
                    &event,
                    TextEvent::ChannelSummaryUpdated { .. }
                        | TextEvent::DirectConversationUpdated { .. }
                );
                write_event(socket, &event).await?;
                if accepted && let Some(target) = marker {
                    let _ = state.text.live.send(LiveEvent::ReadMarker {
                        member_id,
                        origin_session: session_id,
                        target,
                    });
                }
            }
            notification = live.recv() => {
                match notification {
                    Ok(LiveEvent::Message { channel_id, id }) => {
                        let reading = selection
                            .as_ref()
                            .is_some_and(|selected| selected.channel_id == channel_id);
                        if reading {
                            if selection
                                .as_ref()
                                .is_some_and(|selected| id > selected.history_through)
                            {
                                let event = match state.store
                                    .live_text_message(member_id, id, state.text.retention_days).await
                                {
                                    Ok(Some(message)) => TextEvent::Message { message },
                                    Ok(None) => continue,
                                    Err(error) => text_error(error, None)?,
                                };
                                write_event(socket, &event).await?;
                            }
                        } else {
                            match state.store
                                .live_text_activity(member_id, id, state.text.retention_days).await
                            {
                                Ok(Some(activity)) => {
                                    write_event(socket, &TextEvent::ChannelActivity {
                                        channel_id: channel_id.to_string(),
                                        message_id: id,
                                        mentions_caller: activity.mentions_caller,
                                        unread_count: activity.unread_count,
                                        mention_count: activity.mention_count,
                                        author_id: activity.author_id,
                                        author_name: activity.author_name,
                                        body: activity.body,
                                    })
                                    .await?;
                                }
                                Ok(None) => continue,
                                Err(TextError::MembershipRemoved) => {
                                    return Err(SessionEnd::MembershipRemoved);
                                }
                                Err(TextError::Database(error)) => {
                                    return Err(SessionEnd::Database(error));
                                }
                                Err(TextError::Rejected(_) | TextError::RejectedOwned(_)) => continue,
                            }
                        }
                    }
                    Ok(LiveEvent::Preview { channel_id, message_id }) => {
                        let selected = selection
                            .as_ref()
                            .is_some_and(|selected| selected.channel_id == channel_id);
                        if selected {
                            match state.store.live_text_preview(
                                member_id,
                                message_id,
                                channel_id,
                                state.text.retention_days,
                            ).await {
                                Ok(Some(preview)) => {
                                    write_event(
                                        socket,
                                        &TextEvent::PreviewUpdated {
                                            channel_id: channel_id.to_string(),
                                            message_id,
                                            preview,
                                        },
                                    )
                                    .await?;
                                }
                                Ok(None) => {}
                                Err(TextError::MembershipRemoved) => {
                                    return Err(SessionEnd::MembershipRemoved);
                                }
                                Err(TextError::Database(error)) => {
                                    return Err(SessionEnd::Database(error));
                                }
                                Err(TextError::Rejected(_) | TextError::RejectedOwned(_)) => {}
                            }
                        }
                    }
                    Ok(event @ (LiveEvent::ChannelMutation { .. } | LiveEvent::DirectMutation { .. })) => {
                        if let Some(event) = mutation_event(
                            state,
                            member_id,
                            selection.as_ref(),
                            event,
                        ).await? {
                            write_event(socket, &event).await?;
                        }
                    }
                    Ok(LiveEvent::DirectSend {
                        conversation_id,
                        message_id,
                        participants,
                    }) => {
                        if let Some(event) = direct_send_event(
                            state,
                            member_id,
                            conversation_id,
                            message_id,
                            participants,
                        )
                        .await?
                        {
                            write_event(socket, &event).await?;
                        }
                    }
                    Ok(LiveEvent::Typing {
                        target,
                        member_id: sender_id,
                        member_name,
                        typing,
                    }) => {
                        if sender_id == member_id {
                            continue;
                        }
                        match target {
                            TypingTarget::Channel(channel_id) => {
                                match state
                                    .store
                                    .typing_channel_access(member_id, &channel_id.to_string())
                                    .await
                                {
                                    Ok(_) => {
                                        write_event(
                                            socket,
                                            &TextEvent::Typing {
                                                channel_id: channel_id.to_string(),
                                                member_id: sender_id.to_string(),
                                                member_name,
                                                typing,
                                            },
                                        )
                                        .await?;
                                    }
                                    Err(TextError::MembershipRemoved) => {
                                        return Err(SessionEnd::MembershipRemoved);
                                    }
                                    Err(TextError::Database(error)) => {
                                        return Err(SessionEnd::Database(error));
                                    }
                                    Err(TextError::Rejected(_) | TextError::RejectedOwned(_)) => continue,
                                }
                            }
                            TypingTarget::Direct(conversation_id) => {
                                match state
                                    .store
                                    .typing_direct_access(member_id, &conversation_id.to_string())
                                    .await
                                {
                                    Ok(_) => {
                                        write_event(
                                            socket,
                                            &TextEvent::DirectTyping {
                                                conversation_id: conversation_id.to_string(),
                                                member_id: sender_id.to_string(),
                                                member_name,
                                                typing,
                                            },
                                        )
                                        .await?;
                                    }
                                    Err(TextError::MembershipRemoved) => {
                                        return Err(SessionEnd::MembershipRemoved);
                                    }
                                    Err(TextError::Database(error)) => {
                                        return Err(SessionEnd::Database(error));
                                    }
                                    Err(TextError::Rejected(_) | TextError::RejectedOwned(_)) => continue,
                                }
                            }
                        }
                    }
                    Ok(LiveEvent::ChannelsChanged) => {
                        refresh_channels(
                            socket,
                            state,
                            member_id,
                            &mut published_channels,
                        )
                        .await?;
                    }
                    Ok(LiveEvent::MembershipChanged {
                        member_id: changed_member,
                    }) if changed_member == member_id => {
                        match state.store.credential_member(digest).await {
                            Ok(MembershipAccess::Active(id)) if id == member_id => {}
                            Ok(MembershipAccess::Removed) => {
                                return Err(SessionEnd::MembershipRemoved);
                            }
                            Ok(_) => return Ok(()),
                            Err(error) => return Err(SessionEnd::Database(error)),
                        }
                    }
                    Ok(LiveEvent::MembershipChanged { .. }) => {}
                    Ok(LiveEvent::ReadMarker {
                        member_id: target_member,
                        origin_session,
                        target,
                    }) => {
                        if target_member != member_id || origin_session == session_id {
                            continue;
                        }
                        match target {
                            MarkerTarget::Channel(channel_id) => {
                                let summary = state
                                    .store
                                    .channel_summary(
                                        member_id,
                                        channel_id,
                                        state.text.retention_days(),
                                    )
                                    .await
                                    .map_err(live_error)?
                                    .ok_or(SessionEnd::Disconnected)?;
                                write_event(
                                    socket,
                                    &TextEvent::ChannelSummaryUpdated { summary },
                                )
                                .await?;
                            }
                            MarkerTarget::Direct(conversation_id) => {
                                let conversation = state
                                    .store
                                    .direct_conversation(
                                        member_id,
                                        &conversation_id.to_string(),
                                        state.text.retention_days(),
                                    )
                                    .await
                                    .map_err(live_error)?;
                                write_event(
                                    socket,
                                    &TextEvent::DirectConversationUpdated { conversation },
                                )
                                .await?;
                            }
                        }
                    }
                    Err(_) | Ok(LiveEvent::Reload) => {
                        // Reconnect and reload history rather than silently skipping lost live messages.
                        return Ok(());
                    }
                }
            }
            changed = presence.recv() => {
                // Recompute instead of forwarding the queued payload so writes never regress.
                if matches!(changed, Err(broadcast::error::RecvError::Closed)) {
                    return Ok(());
                }
                let rooms = state
                    .voice
                    .as_ref()
                    .map(|voice| voice.rooms.presence_snapshot())
                    .unwrap_or_default();
                write_event(socket, &TextEvent::VoicePresence { rooms }).await?;
            }
            changed = online.recv() => {
                if matches!(changed, Err(broadcast::error::RecvError::Closed)) {
                    return Ok(());
                }
                write_event(
                    socket,
                    &TextEvent::OnlinePresence {
                        members: state.text.online_members(),
                    },
                )
                .await?;
            }
        }
    }
}

async fn direct_send_event(
    state: &AppState,
    member_id: Uuid,
    conversation_id: Uuid,
    message_id: i64,
    participants: [Uuid; 2],
) -> Result<Option<TextEvent>, SessionEnd> {
    if !participants.contains(&member_id) {
        return Ok(None);
    }
    let retention = state.text.retention_days();
    let message = state
        .store
        .live_direct_message(member_id, conversation_id, message_id, retention)
        .await
        .map_err(live_error)?;
    let mut conversation = state
        .store
        .direct_conversation(member_id, &conversation_id.to_string(), retention)
        .await
        .map_err(live_error)?;
    if let Some(message) = message {
        conversation.last_message = Some(message);
    }
    Ok(Some(TextEvent::DirectConversationUpdated { conversation }))
}

async fn mutation_event(
    state: &AppState,
    member_id: Uuid,
    selection: Option<&Selection>,
    event: LiveEvent,
) -> Result<Option<TextEvent>, SessionEnd> {
    let retention = state.text.retention_days();
    let event = match event {
        LiveEvent::ChannelMutation {
            channel_id,
            message_id,
            deleted_author,
            mentions_changed,
        } => {
            if selection.is_some_and(|selected| selected.channel_id == channel_id) {
                if deleted_author.is_some() {
                    if !state
                        .store
                        .is_text_member_active(member_id)
                        .await
                        .map_err(SessionEnd::Database)?
                    {
                        return Err(SessionEnd::MembershipRemoved);
                    }
                    let summary = state
                        .store
                        .channel_summary(member_id, channel_id, retention)
                        .await
                        .map_err(live_error)?;
                    Some(TextEvent::MessageDeleted {
                        channel_id: channel_id.to_string(),
                        message_id,
                        summary,
                    })
                } else {
                    state
                        .store
                        .live_text_message(member_id, message_id, retention)
                        .await
                        .map_err(live_error)?
                        .map(|message| TextEvent::MessageEdited { message })
                }
            } else {
                let deletion_changes_counts =
                    deleted_author.is_some_and(|author| author != member_id);
                let mention_changes_counts = mentions_changed.contains(&member_id);
                if !deletion_changes_counts && !mention_changes_counts {
                    return Ok(None);
                }
                let summary = state
                    .store
                    .channel_summary(member_id, channel_id, retention)
                    .await
                    .map_err(live_error)?;
                summary.map(|summary| TextEvent::ChannelSummaryUpdated { summary })
            }
        }
        LiveEvent::DirectMutation {
            conversation_id,
            message_id,
            participants,
            deleted,
        } => {
            if !participants.contains(&member_id) {
                return Ok(None);
            }
            if deleted {
                match state
                    .store
                    .live_direct_last_message(member_id, conversation_id, retention)
                    .await
                    .map_err(live_error)?
                {
                    Some(last_message) => {
                        let conversation = state
                            .store
                            .direct_conversation(member_id, &conversation_id.to_string(), retention)
                            .await
                            .map_err(live_error)?;
                        Some(TextEvent::DirectMessageDeleted {
                            conversation_id: conversation_id.to_string(),
                            message_id,
                            last_message,
                            last_read_message_id: conversation.last_read_message_id,
                            unread_count: conversation.unread_count,
                            mention_count: conversation.mention_count,
                        })
                    }
                    None => None,
                }
            } else {
                state
                    .store
                    .live_direct_message(member_id, conversation_id, message_id, retention)
                    .await
                    .map_err(live_error)?
                    .map(|message| TextEvent::DirectMessageEdited { message })
            }
        }
        _ => unreachable!(),
    };
    Ok(event)
}

fn marker_target(request: &TextRequest) -> Option<MarkerTarget> {
    match request {
        TextRequest::MarkRead { channel_id, .. } | TextRequest::MarkUnread { channel_id, .. } => {
            Uuid::parse_str(channel_id).ok().map(MarkerTarget::Channel)
        }
        TextRequest::DirectMarkRead {
            conversation_id, ..
        }
        | TextRequest::DirectMarkUnread {
            conversation_id, ..
        } => Uuid::parse_str(conversation_id)
            .ok()
            .map(MarkerTarget::Direct),
        _ => None,
    }
}

fn live_error(error: TextError) -> SessionEnd {
    match error {
        TextError::MembershipRemoved => SessionEnd::MembershipRemoved,
        TextError::Database(error) => SessionEnd::Database(error),
        TextError::Rejected(_) | TextError::RejectedOwned(_) => SessionEnd::Disconnected,
    }
}

async fn refresh_channels(
    socket: &mut WebSocket,
    state: &AppState,
    member_id: Uuid,
    published: &mut Option<TextEvent>,
) -> Result<(), SessionEnd> {
    let current = state
        .store
        .channels_for_text_member(member_id)
        .await
        .map_err(SessionEnd::Database)?
        .ok_or(SessionEnd::MembershipRemoved)?;
    if matches!(published, Some(TextEvent::Channels { channels }) if *channels == current) {
        return Ok(());
    }
    let event = published.insert(TextEvent::Channels { channels: current });
    write_event(socket, event).await?;
    let summaries = state
        .store
        .channel_summaries(member_id, state.text.retention_days)
        .await
        .map_err(SessionEnd::Database)?
        .ok_or(SessionEnd::MembershipRemoved)?;
    write_event(
        socket,
        &TextEvent::ChannelSummaries {
            channels: summaries,
        },
    )
    .await
}

async fn invalid_request(state: &AppState, member_id: Uuid) -> Result<TextEvent, SessionEnd> {
    if !state
        .store
        .is_text_member_active(member_id)
        .await
        .map_err(SessionEnd::Database)?
    {
        return Err(SessionEnd::MembershipRemoved);
    }
    Ok(TextEvent::Rejected {
        send_id: None,
        message: "Send a valid text request as JSON.".to_owned(),
    })
}

fn validate_message_length(body: &str, max_bytes: u64) -> Result<(), TextError> {
    if body.len() as u64 > max_bytes {
        return Err(TextError::RejectedOwned(format!(
            "Messages must be at most {max_bytes} UTF-8 bytes."
        )));
    }
    Ok(())
}

async fn handle_request(
    state: &AppState,
    member_id: Uuid,
    selection: &mut Option<Selection>,
    request: TextRequest,
) -> Result<TextEvent, SessionEnd> {
    let message_max_bytes = state.attachments.read().unwrap().message_max_bytes;
    let retention = state.text.retention_days;
    match request {
        TextRequest::ClearSelection => {
            state.text.clear_typing(member_id, None);
            *selection = None;
            Ok(TextEvent::SelectionCleared)
        }
        TextRequest::Read { channel_id, before } => {
            let page = match state
                .store
                .text_history(member_id, &channel_id, before, retention)
                .await
            {
                Ok(page) => page,
                Err(error) => return text_error(error, None),
            };
            if before.is_none() {
                // Notifications received after the history snapshot may already be in the page.
                *selection = Some(Selection {
                    channel_id: page.channel_id,
                    history_through: page.messages.last().map_or(0, |message| message.id),
                });
            }
            Ok(TextEvent::History {
                channel_id: page.channel_id.to_string(),
                before,
                messages: page.messages,
                has_more: page.has_more,
            })
        }
        TextRequest::Send {
            channel_id,
            send_id,
            body,
            reply_to_id,
            mentions,
            attachments,
        } => {
            if let Err(error) = validate_message_length(&body, message_max_bytes) {
                return text_error(error, Some(send_id));
            }
            if let Ok(channel_id) = Uuid::parse_str(&channel_id) {
                state
                    .text
                    .clear_typing(member_id, Some(TypingTarget::Channel(channel_id)));
            }
            let message = match state
                .store
                .send_text(
                    member_id,
                    &channel_id,
                    &send_id,
                    body,
                    reply_to_id,
                    &mentions,
                    &attachments,
                    retention,
                )
                .await
            {
                Ok(message) => message,
                Err(error) => return text_error(error, Some(send_id)),
            };
            if let Some(message) = &message {
                spawn_text_preview(state, message);
            }
            Ok(TextEvent::Accepted { send_id, message })
        }
        TextRequest::Edit {
            channel_id,
            message_id,
            request_id,
            body,
            mentions,
        } => {
            if let Err(error) = validate_message_length(&body, message_max_bytes) {
                return mutation_error(error, request_id);
            }
            match state
                .store
                .edit_text(
                    member_id,
                    &channel_id,
                    message_id,
                    body,
                    &mentions,
                    retention,
                )
                .await
            {
                Ok(message) => {
                    spawn_text_preview(state, &message);
                    Ok(TextEvent::EditAccepted {
                        request_id,
                        message,
                    })
                }
                Err(error) => mutation_error(error, request_id),
            }
        }
        TextRequest::Delete {
            channel_id,
            message_id,
            request_id,
        } => match state
            .store
            .delete_text(member_id, &channel_id, message_id, retention)
            .await
        {
            Ok(()) => Ok(TextEvent::DeleteAccepted {
                request_id,
                channel_id,
                message_id,
            }),
            Err(error) => mutation_error(error, request_id),
        },
        TextRequest::Reconcile { send_ids } => {
            match state.store.reconcile_text(member_id, send_ids).await {
                Ok(confirmed) => Ok(TextEvent::Reconciled { confirmed }),
                Err(error) => text_error(error, None),
            }
        }
        TextRequest::DirectOpen {
            member_id: other_id,
        } => {
            match state
                .store
                .open_direct_conversation(member_id, &other_id, retention)
                .await
            {
                Ok(conversation) => Ok(TextEvent::DirectConversation { conversation }),
                Err(error) => text_error(error, None),
            }
        }
        TextRequest::DirectList => {
            match state.store.direct_conversations(member_id, retention).await {
                Ok(conversations) => Ok(TextEvent::DirectConversations { conversations }),
                Err(error) => text_error(error, None),
            }
        }
        TextRequest::DirectRead {
            conversation_id,
            before,
        } => match state
            .store
            .direct_history(member_id, &conversation_id, before, retention)
            .await
        {
            Ok(page) => Ok(TextEvent::DirectHistory {
                conversation_id: page.conversation_id.to_string(),
                before,
                messages: page.messages,
                has_more: page.has_more,
            }),
            Err(error) => text_error(error, None),
        },
        TextRequest::DirectSend {
            conversation_id,
            send_id,
            body,
            reply_to_id,
            attachments,
        } => {
            if let Err(error) = validate_message_length(&body, message_max_bytes) {
                return text_error(error, Some(send_id));
            }
            if let Ok(conversation_id) = Uuid::parse_str(&conversation_id) {
                state
                    .text
                    .clear_typing(member_id, Some(TypingTarget::Direct(conversation_id)));
            }
            match state
                .store
                .send_direct(
                    member_id,
                    &conversation_id,
                    &send_id,
                    body,
                    reply_to_id,
                    &attachments,
                    retention,
                )
                .await
            {
                Ok(message) => {
                    if let Some(message) = &message {
                        spawn_direct_preview(state, message);
                    }
                    Ok(TextEvent::DirectAccepted { send_id, message })
                }
                Err(error) => text_error(error, Some(send_id)),
            }
        }
        TextRequest::DirectEdit {
            conversation_id,
            message_id,
            request_id,
            body,
        } => {
            if let Err(error) = validate_message_length(&body, message_max_bytes) {
                return mutation_error(error, request_id);
            }
            match state
                .store
                .edit_direct(member_id, &conversation_id, message_id, body, retention)
                .await
            {
                Ok(message) => {
                    spawn_direct_preview(state, &message);
                    Ok(TextEvent::DirectEditAccepted {
                        request_id,
                        message,
                    })
                }
                Err(error) => mutation_error(error, request_id),
            }
        }
        TextRequest::DirectDelete {
            conversation_id,
            message_id,
            request_id,
        } => match state
            .store
            .delete_direct(member_id, &conversation_id, message_id, retention)
            .await
        {
            Ok(()) => Ok(TextEvent::DirectDeleteAccepted {
                request_id,
                conversation_id,
                message_id,
            }),
            Err(error) => mutation_error(error, request_id),
        },
        TextRequest::Search { request_id, query } => {
            match state
                .store
                .search_messages(member_id, &query, retention)
                .await
            {
                Ok(results) => Ok(TextEvent::SearchResults {
                    request_id,
                    query,
                    results,
                }),
                Err(TextError::Rejected(message)) => Ok(TextEvent::SearchRejected {
                    request_id,
                    message: message.to_owned(),
                }),
                Err(other) => text_error(other, None),
            }
        }
        TextRequest::Typing { channel_id, typing } => {
            let (channel_id, member_name) = match state
                .store
                .typing_channel_access(member_id, &channel_id)
                .await
            {
                Ok(access) => access,
                Err(TextError::Rejected(_)) => return Ok(TextEvent::TypingAccepted),
                Err(error) => return text_error(error, None),
            };
            state.text.set_typing(
                member_id,
                &member_name,
                TypingTarget::Channel(channel_id),
                typing,
            );
            Ok(TextEvent::TypingAccepted)
        }
        TextRequest::DirectTyping {
            conversation_id,
            typing,
        } => {
            let (conversation_id, member_name) = match state
                .store
                .typing_direct_access(member_id, &conversation_id)
                .await
            {
                Ok(access) => access,
                Err(TextError::Rejected(_)) => return Ok(TextEvent::TypingAccepted),
                Err(error) => return text_error(error, None),
            };
            state.text.set_typing(
                member_id,
                &member_name,
                TypingTarget::Direct(conversation_id),
                typing,
            );
            Ok(TextEvent::TypingAccepted)
        }
        TextRequest::MarkRead {
            channel_id,
            message_id,
        } => match state
            .store
            .mark_channel_read(member_id, &channel_id, message_id, retention)
            .await
        {
            Ok(summary) => Ok(TextEvent::ChannelSummaryUpdated { summary }),
            Err(error) => marker_error(error, Some(channel_id), None),
        },
        TextRequest::MarkUnread {
            channel_id,
            message_id,
        } => match state
            .store
            .mark_channel_unread(member_id, &channel_id, message_id, retention)
            .await
        {
            Ok(summary) => Ok(TextEvent::ChannelSummaryUpdated { summary }),
            Err(error) => marker_error(error, Some(channel_id), None),
        },
        TextRequest::DirectMarkRead {
            conversation_id,
            message_id,
        } => match state
            .store
            .mark_direct_read(member_id, &conversation_id, message_id, retention)
            .await
        {
            Ok(conversation) => Ok(TextEvent::DirectConversationUpdated { conversation }),
            Err(error) => marker_error(error, None, Some(conversation_id)),
        },
        TextRequest::DirectMarkUnread {
            conversation_id,
            message_id,
        } => match state
            .store
            .mark_direct_unread(member_id, &conversation_id, message_id, retention)
            .await
        {
            Ok(conversation) => Ok(TextEvent::DirectConversationUpdated { conversation }),
            Err(error) => marker_error(error, None, Some(conversation_id)),
        },
    }
}

fn marker_error(
    error: TextError,
    channel_id: Option<String>,
    conversation_id: Option<String>,
) -> Result<TextEvent, SessionEnd> {
    match error {
        TextError::Rejected(message) => Ok(TextEvent::ReadMarkerRejected {
            channel_id,
            conversation_id,
            message: message.to_owned(),
        }),
        TextError::RejectedOwned(message) => Ok(TextEvent::ReadMarkerRejected {
            channel_id,
            conversation_id,
            message,
        }),
        error => Err(live_error(error)),
    }
}

fn mutation_error(error: TextError, request_id: String) -> Result<TextEvent, SessionEnd> {
    match error {
        TextError::Rejected(message) => Ok(TextEvent::MutationRejected {
            request_id,
            message: message.to_owned(),
        }),
        TextError::RejectedOwned(message) => Ok(TextEvent::MutationRejected {
            request_id,
            message,
        }),
        error => Err(live_error(error)),
    }
}

fn spawn_text_preview(state: &AppState, message: &TextMessage) {
    if !state.previews.enabled {
        return;
    }
    let Some(channel_id) = Uuid::parse_str(&message.channel_id).ok() else {
        return;
    };
    let Some(source_url) = extract_first_url(&message.body) else {
        return;
    };
    let store = state.store.clone();
    let previews = state.previews.clone();
    let retention = state.text.retention_days();
    let message_id = message.id;
    let revision = message.edited_at_unix_ms;
    let fetch_url = source_url.clone();
    tokio::spawn(async move {
        match store
            .claim_text_preview_attempt(message_id, revision, retention)
            .await
        {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                eprintln!("Could not claim link preview attempt: {error}");
                return;
            }
        }
        let Some(fetched) = previews.fetch(&fetch_url).await else {
            return;
        };
        let preview = preview_from_fetch(source_url, fetched);
        if let Err(error) = store
            .save_text_preview(message_id, channel_id, &preview, revision, retention)
            .await
        {
            eprintln!("Could not store text link preview: {error}");
        }
    });
}

fn spawn_direct_preview(state: &AppState, message: &DirectMessage) {
    if !state.previews.enabled {
        return;
    }
    let Some(conversation_id) = Uuid::parse_str(&message.conversation_id).ok() else {
        return;
    };
    let Some(source_url) = extract_first_url(&message.body) else {
        return;
    };
    let store = state.store.clone();
    let previews = state.previews.clone();
    let retention = state.text.retention_days();
    let message_id = message.id;
    let revision = message.edited_at_unix_ms;
    let fetch_url = source_url.clone();
    tokio::spawn(async move {
        match store
            .claim_direct_preview_attempt(message_id, revision, retention)
            .await
        {
            Ok(true) => {}
            Ok(false) => return,
            Err(error) => {
                eprintln!("Could not claim direct-message preview attempt: {error}");
                return;
            }
        }
        let Some(fetched) = previews.fetch(&fetch_url).await else {
            return;
        };
        let preview = preview_from_fetch(source_url, fetched);
        if let Err(error) = store
            .save_direct_preview(message_id, conversation_id, &preview, revision, retention)
            .await
        {
            eprintln!("Could not store direct-message link preview: {error}");
        }
    });
}

fn text_error(error: TextError, send_id: Option<String>) -> Result<TextEvent, SessionEnd> {
    match error {
        TextError::MembershipRemoved => Err(SessionEnd::MembershipRemoved),
        TextError::Rejected(message) => Ok(TextEvent::Rejected {
            send_id,
            message: message.to_owned(),
        }),
        TextError::RejectedOwned(message) => Ok(TextEvent::Rejected { send_id, message }),
        // A lost database connection during commit can leave its outcome unknown.
        TextError::Database(error) => Err(SessionEnd::Database(error)),
    }
}

async fn write_event(socket: &mut WebSocket, event: &TextEvent) -> Result<(), SessionEnd> {
    let json = serde_json::to_string(event).map_err(|_| SessionEnd::Disconnected)?;
    time::timeout(WRITE_TIMEOUT, socket.send(Message::Text(json.into())))
        .await
        .map_err(|_| SessionEnd::Disconnected)?
        .map_err(|_| SessionEnd::Disconnected)
}

#[cfg(test)]
mod tests;
