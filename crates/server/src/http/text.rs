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

const MAX_REQUEST_BYTES: usize = 64 * 1024;
const CHANNEL_POLL_INTERVAL: Duration = Duration::from_secs(1);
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
                if let Some(rest) = payload.strip_prefix("preview:") {
                    if let Some((channel_id, message_id)) = rest.split_once(':')
                        && let (Ok(channel_id), Ok(message_id)) =
                            (Uuid::parse_str(channel_id), message_id.parse())
                    {
                        let _ = state.text.live.send(LiveEvent::Preview {
                            channel_id,
                            message_id,
                        });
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
                            break;
                        }
                        Err(_) => time::sleep(CHANNEL_POLL_INTERVAL).await,
                    }
                }
            }
        }
    }
}

fn parse_mutation(payload: &str) -> Option<LiveEvent> {
    let mut parts = payload.split(':');
    let kind = parts.next()?;
    if !matches!(kind, "edit" | "delete" | "direct_edit" | "direct_delete") {
        return None;
    }
    let target = parts.next()?.parse().ok()?;
    let message_id = parts.next()?.parse().ok()?;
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

    let mut poll = time::interval(CHANNEL_POLL_INTERVAL);
    poll.reset();
    poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = poll.tick() => {
                match state.store.credential_member(digest).await {
                    Ok(MembershipAccess::Active(id)) if id == member_id => {}
                    Ok(MembershipAccess::Active(_)) | Ok(MembershipAccess::Unknown) => {
                        return Ok(());
                    }
                    Ok(MembershipAccess::Removed) => return Err(SessionEnd::MembershipRemoved),
                    Err(error) => return Err(SessionEnd::Database(error)),
                }
                refresh_channels(socket, state, member_id, &mut published_channels).await?;
            }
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
                                Err(TextError::Rejected(_)) => continue,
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
                                Err(TextError::Rejected(_)) => {}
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
                                    Err(TextError::Rejected(_)) => continue,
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
                                    Err(TextError::Rejected(_)) => continue,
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
        TextError::Rejected(_) => SessionEnd::Disconnected,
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

async fn handle_request(
    state: &AppState,
    member_id: Uuid,
    selection: &mut Option<Selection>,
    request: TextRequest,
) -> Result<TextEvent, SessionEnd> {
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
        } => match state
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
        },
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
        } => match state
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
        },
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
        error => Err(live_error(error)),
    }
}

fn mutation_error(error: TextError, request_id: String) -> Result<TextEvent, SessionEnd> {
    match error {
        TextError::Rejected(message) => Ok(TextEvent::MutationRejected {
            request_id,
            message: message.to_owned(),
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
mod tests {
    use super::*;
    use crate::previews::{PreviewConfig, PreviewError, PreviewFetcher, PreviewResponse};
    use futures_util::{SinkExt, StreamExt};
    use reqwest::Url;
    use std::{future::Future, pin::Pin, sync::Mutex, time::Duration};
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{Message as WsMessage, client::IntoClientRequest, http::header},
    };
    use voice_protocol::LinkPreview;

    type TestSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    #[test]
    fn typing_state_coalesces_expires_clears_and_switches() {
        let state = TextState::new(None, broadcast::channel(8).0);
        let member = Uuid::new_v4();
        let channel = Uuid::new_v4();
        let other = Uuid::new_v4();
        let start = Instant::now();
        let target = TypingTarget::Channel(channel);

        let first = state.typing_update_at(start, member, "Bob", target, true);
        assert!(matches!(
            first.as_slice(),
            [LiveEvent::Typing { typing: true, .. }]
        ));
        let repeat = state.typing_update_at(
            start + Duration::from_millis(100),
            member,
            "Bob",
            target,
            true,
        );
        assert!(repeat.is_empty());
        let refreshed = state.typing_update_at(
            start + Duration::from_millis(800),
            member,
            "Bob",
            target,
            true,
        );
        assert!(matches!(
            refreshed.as_slice(),
            [LiveEvent::Typing { typing: true, .. }]
        ));
        let switched = state.typing_update_at(
            start + Duration::from_millis(900),
            member,
            "Bob",
            TypingTarget::Direct(other),
            true,
        );
        assert_eq!(switched.len(), 2);
        assert!(matches!(
            switched[0],
            LiveEvent::Typing { typing: false, .. }
        ));
        assert!(matches!(
            switched[1],
            LiveEvent::Typing { typing: true, .. }
        ));

        let expired = state.typing_update_at(
            start + Duration::from_millis(900) + TYPING_TTL,
            member,
            "Bob",
            TypingTarget::Direct(other),
            false,
        );
        assert!(matches!(
            expired.as_slice(),
            [LiveEvent::Typing { typing: false, .. }]
        ));

        let mut live = state.live.subscribe();
        state.set_typing(member, "Bob", target, true);
        assert!(matches!(
            live.try_recv(),
            Ok(LiveEvent::Typing { typing: true, .. })
        ));
        state.clear_typing(member, Some(target));
        assert!(matches!(
            live.try_recv(),
            Ok(LiveEvent::Typing { typing: false, .. })
        ));
        assert!(live.try_recv().is_err());
    }

    #[tokio::test]
    async fn typing_requests_validate_access_coalesce_and_do_not_persist() {
        use voice_protocol::ChannelKind;

        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(store) = crate::store::Store::connect(&url).await else {
            return;
        };
        let state = AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::network(false),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: crate::http::hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        };
        let a = member(&state, "typa").await;
        let b = member(&state, "typb").await;
        let c = member(&state, "typc").await;
        let channel = state
            .store
            .create_channel(&tag("typing"), ChannelKind::Text)
            .await
            .unwrap();
        let channel2 = state
            .store
            .create_channel(&tag("typing2"), ChannelKind::Text)
            .await
            .unwrap();
        let mut selection = None;
        let mut live = state.text.live.subscribe();

        let ack = handle_request(
            &state,
            b,
            &mut selection,
            TextRequest::Typing {
                channel_id: channel.id.clone(),
                typing: true,
            },
        )
        .await
        .ok()
        .expect("typing ack");
        assert!(matches!(ack, TextEvent::TypingAccepted));
        assert!(matches!(
            live.try_recv(),
            Ok(LiveEvent::Typing {
                target: TypingTarget::Channel(id),
                member_id,
                typing: true,
                ..
            }) if id == Uuid::parse_str(&channel.id).unwrap() && member_id == b
        ));
        handle_request(
            &state,
            b,
            &mut selection,
            TextRequest::Typing {
                channel_id: channel.id.clone(),
                typing: true,
            },
        )
        .await
        .ok()
        .expect("repeat typing ack");
        assert!(live.try_recv().is_err());

        assert!(
            state
                .store
                .text_history(a, &channel.id, None, None)
                .await
                .unwrap()
                .messages
                .is_empty()
        );

        let conversation = state
            .store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let ack = handle_request(
            &state,
            a,
            &mut selection,
            TextRequest::DirectTyping {
                conversation_id: conversation.id.clone(),
                typing: true,
            },
        )
        .await
        .ok()
        .expect("typing ack");
        assert!(matches!(ack, TextEvent::TypingAccepted));
        assert!(matches!(
            live.try_recv(),
            Ok(LiveEvent::Typing {
                target: TypingTarget::Direct(_),
                member_id,
                typing: true,
                ..
            }) if member_id == a
        ));
        let rejected = handle_request(
            &state,
            c,
            &mut selection,
            TextRequest::DirectTyping {
                conversation_id: conversation.id.clone(),
                typing: true,
            },
        )
        .await
        .ok()
        .expect("ignored typing");
        assert!(matches!(rejected, TextEvent::TypingAccepted));
        assert!(live.try_recv().is_err());
        assert!(
            state
                .store
                .direct_history(a, &conversation.id, None, None)
                .await
                .unwrap()
                .messages
                .is_empty()
        );

        handle_request(&state, a, &mut selection, TextRequest::ClearSelection)
            .await
            .ok()
            .expect("clear selection");
        assert!(matches!(
            live.try_recv(),
            Ok(LiveEvent::Typing { typing: false, .. })
        ));

        state
            .store
            .set_channel_archived(Uuid::parse_str(&channel.id).unwrap(), true)
            .await
            .unwrap();
        let rejected = handle_request(
            &state,
            b,
            &mut selection,
            TextRequest::Typing {
                channel_id: channel.id.clone(),
                typing: true,
            },
        )
        .await
        .ok()
        .expect("ignored typing");
        assert!(matches!(rejected, TextEvent::TypingAccepted));
        assert!(live.try_recv().is_err());

        state.store.remove_member(b).await.unwrap();
        let removed = handle_request(
            &state,
            b,
            &mut selection,
            TextRequest::Typing {
                channel_id: channel2.id,
                typing: true,
            },
        )
        .await;
        assert!(matches!(removed, Err(SessionEnd::MembershipRemoved)));
    }

    #[tokio::test]
    async fn typing_websocket_broadcast_filters_participants_and_clears() {
        use voice_protocol::ChannelKind;

        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(store) = crate::store::Store::connect(&url).await else {
            return;
        };
        let state = Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::network(false),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: crate::http::hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        });
        let app = axum::Router::new()
            .route("/v1/text", axum::routing::get(upgrade))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let (a, a_token) = member_with_token(&state, "wa").await;
        let (b, b_token) = member_with_token(&state, "wb").await;
        let (_, c_token) = member_with_token(&state, "wc").await;
        let channel = state
            .store
            .create_channel(&tag("websocket-typing"), ChannelKind::Text)
            .await
            .unwrap();
        let conversation = state
            .store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let mut a_socket = ws_connect(addr, &a_token).await;
        let mut b_socket = ws_connect(addr, &b_token).await;
        let mut c_socket = ws_connect(addr, &c_token).await;
        for socket in [&mut a_socket, &mut b_socket, &mut c_socket] {
            wait_ws_event(socket, |event| {
                matches!(event, TextEvent::ChannelSummaries { .. })
            })
            .await;
            wait_ws_event(socket, |event| {
                matches!(event, TextEvent::OnlinePresence { .. })
            })
            .await;
        }

        send_ws(
            &mut a_socket,
            &TextRequest::Typing {
                channel_id: channel.id.clone(),
                typing: true,
            },
        )
        .await;
        wait_ws_event(&mut a_socket, |event| {
            matches!(event, TextEvent::TypingAccepted)
        })
        .await;
        for socket in [&mut b_socket, &mut c_socket] {
            wait_ws_event(socket, |event| {
                matches!(
                    event,
                    TextEvent::Typing { channel_id, member_id, typing: true, .. }
                        if channel_id == &channel.id && member_id == &a.to_string()
                )
            })
            .await;
        }

        send_ws(
            &mut a_socket,
            &TextRequest::DirectTyping {
                conversation_id: conversation.id.clone(),
                typing: true,
            },
        )
        .await;
        wait_ws_event(&mut a_socket, |event| {
            matches!(event, TextEvent::TypingAccepted)
        })
        .await;
        wait_ws_event(&mut c_socket, |event| {
            matches!(event, TextEvent::Typing { typing: false, .. })
        })
        .await;
        wait_ws_event(&mut b_socket, |event| {
            matches!(
                event,
                TextEvent::DirectTyping { conversation_id, member_id, typing: true, .. }
                    if conversation_id == &conversation.id && member_id == &a.to_string()
            )
        })
        .await;
        assert!(
            tokio::time::timeout(Duration::from_millis(200), c_socket.next())
                .await
                .is_err(),
            "nonparticipant received direct typing"
        );

        send_ws(&mut a_socket, &TextRequest::ClearSelection).await;
        wait_ws_event(&mut a_socket, |event| {
            matches!(event, TextEvent::SelectionCleared)
        })
        .await;
        wait_ws_event(&mut b_socket, |event| {
            matches!(event, TextEvent::DirectTyping { typing: false, .. })
        })
        .await;

        send_ws(
            &mut a_socket,
            &TextRequest::Typing {
                channel_id: channel.id.clone(),
                typing: true,
            },
        )
        .await;
        wait_ws_event(&mut a_socket, |event| {
            matches!(event, TextEvent::TypingAccepted)
        })
        .await;
        wait_ws_event(&mut b_socket, |event| {
            matches!(event, TextEvent::Typing { typing: true, .. })
        })
        .await;
        send_ws(
            &mut a_socket,
            &TextRequest::Send {
                channel_id: channel.id,
                send_id: Uuid::new_v4().to_string(),
                body: "done".into(),
                reply_to_id: None,
                mentions: Vec::new(),
                attachments: Vec::new(),
            },
        )
        .await;
        wait_ws_event(&mut b_socket, |event| {
            matches!(event, TextEvent::Typing { typing: false, .. })
        })
        .await;

        drop(a_socket);
        drop(b_socket);
        drop(c_socket);
        server.abort();
    }

    #[test]
    fn online_members_reference_count_sessions() {
        let state = TextState::new(None, broadcast::channel(8).0);
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let mut changes = state.online.subscribe();
        assert!(state.online_members().is_empty());

        state.connect_member(a);
        assert_eq!(state.online_members(), vec![a.to_string()]);
        assert!(changes.try_recv().is_ok());
        while changes.try_recv().is_ok() {}

        state.connect_member(a);
        assert_eq!(state.online_members(), vec![a.to_string()]);
        state.disconnect_member(a);
        assert_eq!(state.online_members(), vec![a.to_string()]);
        state.disconnect_member(a);
        assert!(state.online_members().is_empty());

        state.connect_member(b);
        assert_eq!(state.online_members(), vec![b.to_string()]);
        state.disconnect_member(b);
        assert!(state.online_members().is_empty());
    }

    #[tokio::test]
    async fn live_online_presence_snapshots_and_broadcasts_sessions() {
        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(store) = crate::store::Store::connect(&url).await else {
            return;
        };
        let state = Arc::new(crate::http::AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: PreviewConfig::network(false),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: crate::http::hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        });
        let app = axum::Router::new()
            .route("/v1/text", axum::routing::get(upgrade))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let (a, a_token) = member_with_token(&state, "ona").await;
        let (b, b_token) = member_with_token(&state, "onb").await;

        let mut a_socket = ws_connect(addr, &a_token).await;
        wait_ws_event(&mut a_socket, |event| {
            matches!(
                event,
                TextEvent::OnlinePresence { members }
                    if members.iter().any(|member| member == &a.to_string())
            )
        })
        .await;

        let mut b_socket = ws_connect(addr, &b_token).await;
        wait_ws_event(&mut b_socket, |event| {
            matches!(
                event,
                TextEvent::OnlinePresence { members }
                    if members.iter().any(|member| member == &a.to_string())
                        && members.iter().any(|member| member == &b.to_string())
            )
        })
        .await;
        wait_ws_event(&mut a_socket, |event| {
            matches!(
                event,
                TextEvent::OnlinePresence { members }
                    if members.iter().any(|member| member == &b.to_string())
            )
        })
        .await;

        drop(b_socket);
        wait_ws_event(&mut a_socket, |event| {
            matches!(
                event,
                TextEvent::OnlinePresence { members }
                    if members.iter().any(|member| member == &a.to_string())
                        && !members.iter().any(|member| member == &b.to_string())
            )
        })
        .await;

        let mut b_socket = ws_connect(addr, &b_token).await;
        wait_ws_event(&mut a_socket, |event| {
            matches!(
                event,
                TextEvent::OnlinePresence { members }
                    if members.iter().any(|member| member == &b.to_string())
            )
        })
        .await;
        wait_ws_event(&mut b_socket, |event| {
            matches!(
                event,
                TextEvent::OnlinePresence { members }
                    if members.iter().any(|member| member == &a.to_string())
                        && members.iter().any(|member| member == &b.to_string())
            )
        })
        .await;

        drop(a_socket);
        drop(b_socket);
        server.abort();
    }

    async fn ws_connect(addr: std::net::SocketAddr, token: &str) -> TestSocket {
        let url = format!("ws://{addr}/v1/text");
        let mut request = url.as_str().into_client_request().expect("ws request");
        request.headers_mut().insert(
            header::AUTHORIZATION,
            format!("Bearer {token}").parse().expect("auth header"),
        );
        connect_async(request).await.expect("ws connect").0
    }

    async fn send_ws(socket: &mut TestSocket, request: &TextRequest) {
        socket
            .send(WsMessage::Text(
                serde_json::to_string(request).unwrap().into(),
            ))
            .await
            .expect("send ws");
    }

    async fn next_ws_event(socket: &mut TestSocket) -> TextEvent {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
                .await
                .expect("socket timeout")
                .expect("socket closed")
                .expect("socket error");
            match frame {
                WsMessage::Text(text) => {
                    return serde_json::from_str(text.as_str()).expect("event json");
                }
                WsMessage::Ping(_) | WsMessage::Pong(_) => {}
                other => panic!("unexpected ws frame: {other:?}"),
            }
        }
    }

    async fn wait_ws_event(
        socket: &mut TestSocket,
        mut matches: impl FnMut(&TextEvent) -> bool,
    ) -> TextEvent {
        loop {
            let event = next_ws_event(socket).await;
            if matches(&event) {
                return event;
            }
        }
    }

    fn code() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!(
            "{:0>43}",
            nanos
                .wrapping_mul(1_000_003)
                .wrapping_add(u128::from(sequence))
        )
    }

    fn tag(name: &str) -> String {
        let suffix = Uuid::new_v4().simple().to_string();
        format!("{name}{}", &suffix[..16])
    }

    async fn member_with_token(state: &AppState, name: &str) -> (Uuid, String) {
        use crate::secret::provided_digest;
        let invite = code();
        let token = code();
        let username = tag(name);
        let display = format!("Dm {username}");
        let key = display.to_lowercase();
        let username_key = username.to_lowercase();
        state
            .store
            .create_invite(&provided_digest(&invite).unwrap(), 24)
            .await
            .unwrap();
        let home = state
            .store
            .signup(
                &provided_digest(&invite).unwrap(),
                &provided_digest(&token).unwrap(),
                display,
                &key,
                username,
                &username_key,
                "$argon2id$test-hash".to_owned(),
            )
            .await
            .ok()
            .expect("signup");
        (home.membership.id.parse().unwrap(), token)
    }

    async fn member(state: &AppState, name: &str) -> Uuid {
        member_with_token(state, name).await.0
    }

    fn rejected(event: TextEvent) -> (Option<String>, String) {
        match event {
            TextEvent::Rejected { send_id, message } => (send_id, message),
            _ => panic!("expected rejection"),
        }
    }

    #[tokio::test]
    async fn direct_requests_route_through_text_session_with_privacy() {
        use crate::{
            http::{AppState, hash_password, text::TextState},
            store::Store,
        };
        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(store) = Store::connect(&url).await else {
            return;
        };
        let state = AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::network(false),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        };
        let a = member(&state, "dma").await;
        let b = member(&state, "dmb").await;
        let c = member(&state, "dmc").await;
        let d = member(&state, "dmd").await;
        state.store.set_admin_by_id(a, true).await.unwrap();
        let mut selection: Option<Selection> = None;

        let opened = handle_request(
            &state,
            a,
            &mut selection,
            TextRequest::DirectOpen {
                member_id: b.to_string(),
            },
        )
        .await
        .ok()
        .expect("open dm");
        let conversation = match opened {
            TextEvent::DirectConversation { conversation } => conversation,
            _ => panic!("expected direct conversation"),
        };
        assert_eq!(conversation.member.id, b.to_string());
        let again = handle_request(
            &state,
            b,
            &mut selection,
            TextRequest::DirectOpen {
                member_id: a.to_string(),
            },
        )
        .await
        .ok()
        .expect("reopen dm");
        assert!(matches!(
            again,
            TextEvent::DirectConversation { conversation: again } if again.id == conversation.id
        ));

        let listed = handle_request(&state, a, &mut selection, TextRequest::DirectList)
            .await
            .ok()
            .expect("list");
        assert!(matches!(
            listed,
            TextEvent::DirectConversations { conversations }
                if conversations.len() == 1 && conversations[0].id == conversation.id
        ));
        let listed_c = handle_request(&state, c, &mut selection, TextRequest::DirectList)
            .await
            .ok()
            .expect("list c");
        assert!(matches!(
            listed_c,
            TextEvent::DirectConversations { conversations } if conversations.is_empty()
        ));

        let sent = handle_request(
            &state,
            a,
            &mut selection,
            TextRequest::DirectSend {
                conversation_id: conversation.id.clone(),
                send_id: Uuid::new_v4().to_string(),
                body: "hello".into(),
                reply_to_id: None,
                attachments: Vec::new(),
            },
        )
        .await
        .ok()
        .expect("send");
        assert!(matches!(
            sent,
            TextEvent::DirectAccepted { message: Some(message), .. } if message.body == "hello"
        ));
        let history = handle_request(
            &state,
            b,
            &mut selection,
            TextRequest::DirectRead {
                conversation_id: conversation.id.clone(),
                before: None,
            },
        )
        .await
        .ok()
        .expect("read");
        assert!(matches!(
            history,
            TextEvent::DirectHistory { messages, has_more: false, .. }
                if messages.len() == 1 && messages[0].body == "hello"
        ));

        // Admin A is not in B-C's conversation and gets the outsider rejection.
        let bc = match handle_request(
            &state,
            b,
            &mut selection,
            TextRequest::DirectOpen {
                member_id: c.to_string(),
            },
        )
        .await
        .ok()
        .expect("open bc")
        {
            TextEvent::DirectConversation { conversation } => conversation,
            _ => panic!("expected direct conversation"),
        };
        let read_admin = rejected(
            handle_request(
                &state,
                a,
                &mut selection,
                TextRequest::DirectRead {
                    conversation_id: bc.id.clone(),
                    before: None,
                },
            )
            .await
            .ok()
            .expect("rejected event"),
        );
        let read_outsider = rejected(
            handle_request(
                &state,
                d,
                &mut selection,
                TextRequest::DirectRead {
                    conversation_id: bc.id.clone(),
                    before: None,
                },
            )
            .await
            .ok()
            .expect("rejected event"),
        );
        assert_eq!(read_admin.1, read_outsider.1);
        let send_admin = rejected(
            handle_request(
                &state,
                a,
                &mut selection,
                TextRequest::DirectSend {
                    conversation_id: bc.id.clone(),
                    send_id: Uuid::new_v4().to_string(),
                    body: "peek".into(),
                    reply_to_id: None,
                    attachments: Vec::new(),
                },
            )
            .await
            .ok()
            .expect("rejected event"),
        );
        let send_outsider = rejected(
            handle_request(
                &state,
                d,
                &mut selection,
                TextRequest::DirectSend {
                    conversation_id: bc.id,
                    send_id: Uuid::new_v4().to_string(),
                    body: "peek".into(),
                    reply_to_id: None,
                    attachments: Vec::new(),
                },
            )
            .await
            .ok()
            .expect("rejected event"),
        );
        assert_eq!(send_admin.1, send_outsider.1);
        assert!(send_admin.0.is_some());

        // Removed participant: caller loses access; remaining can read but not send.
        assert!(state.store.remove_member(b).await.unwrap());
        let list_a = handle_request(&state, a, &mut selection, TextRequest::DirectList)
            .await
            .ok()
            .expect("list a");
        assert!(matches!(
            list_a,
            TextEvent::DirectConversations { conversations }
                if conversations.iter().any(|c| c.id == conversation.id && !c.available)
        ));
        let blocked = rejected(
            handle_request(
                &state,
                a,
                &mut selection,
                TextRequest::DirectSend {
                    conversation_id: conversation.id.clone(),
                    send_id: Uuid::new_v4().to_string(),
                    body: "blocked".into(),
                    reply_to_id: None,
                    attachments: Vec::new(),
                },
            )
            .await
            .ok()
            .expect("rejected event"),
        );
        assert!(blocked.1.contains("no longer available"));
        let removed = handle_request(&state, b, &mut selection, TextRequest::DirectList).await;
        assert!(matches!(removed, Err(SessionEnd::MembershipRemoved)));
    }

    #[tokio::test]
    async fn live_text_delivery_sends_selected_message_and_unselected_activity() {
        use voice_protocol::ChannelKind;

        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(store) = crate::store::Store::connect(&url).await else {
            return;
        };
        let state = Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::network(false),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: crate::http::hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        });
        let updates = state.store.listen_text().await.expect("listen");
        let forwarding = tokio::spawn(forward_live(Arc::clone(&state), updates));
        let app = axum::Router::new()
            .route("/v1/text", axum::routing::get(upgrade))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (a, a_token) = member_with_token(&state, "liva").await;
        let (b, b_token) = member_with_token(&state, "livb").await;
        let channel = state
            .store
            .create_channel(&tag("livea"), ChannelKind::Text)
            .await
            .unwrap();
        let other = state
            .store
            .create_channel(&tag("liveb"), ChannelKind::Text)
            .await
            .unwrap();
        let mut a_socket = ws_connect(addr, &a_token).await;
        let mut b_socket = ws_connect(addr, &b_token).await;

        let snapshot = wait_ws_event(&mut a_socket, |event| {
            matches!(event, TextEvent::ChannelSummaries { .. })
        })
        .await;
        match snapshot {
            TextEvent::ChannelSummaries { channels } => {
                let summary = channels
                    .iter()
                    .find(|summary| summary.channel_id == channel.id)
                    .expect("channel summary");
                assert!(summary.latest_message_id.is_none());
                assert!(summary.latest_mention_id.is_none());
            }
            _ => unreachable!(),
        }
        wait_ws_event(&mut b_socket, |event| {
            matches!(event, TextEvent::ChannelSummaries { .. })
        })
        .await;

        let refreshed = state
            .store
            .create_channel(&tag("livec"), ChannelKind::Text)
            .await
            .unwrap();
        wait_ws_event(&mut a_socket, |event| {
            matches!(event, TextEvent::ChannelSummaries { channels }
                if channels.iter().any(|summary| summary.channel_id == refreshed.id))
        })
        .await;
        wait_ws_event(&mut b_socket, |event| {
            matches!(event, TextEvent::ChannelSummaries { channels }
                if channels.iter().any(|summary| summary.channel_id == refreshed.id))
        })
        .await;

        send_ws(
            &mut a_socket,
            &TextRequest::Read {
                channel_id: channel.id.clone(),
                before: None,
            },
        )
        .await;
        wait_ws_event(&mut a_socket, |event| {
            matches!(event, TextEvent::History { channel_id, .. } if channel_id == &channel.id)
        })
        .await;
        send_ws(
            &mut b_socket,
            &TextRequest::Read {
                channel_id: other.id.clone(),
                before: None,
            },
        )
        .await;
        wait_ws_event(&mut b_socket, |event| {
            matches!(event, TextEvent::History { channel_id, .. } if channel_id == &other.id)
        })
        .await;

        let send_id = Uuid::new_v4().to_string();
        send_ws(
            &mut a_socket,
            &TextRequest::Send {
                channel_id: channel.id.clone(),
                send_id: send_id.clone(),
                body: "hello".into(),
                reply_to_id: None,
                mentions: vec![b.to_string()],
                attachments: Vec::new(),
            },
        )
        .await;
        let accepted = wait_ws_event(
            &mut a_socket,
            |event| matches!(event, TextEvent::Accepted { send_id: id, .. } if id == &send_id),
        )
        .await;
        let original = match accepted {
            TextEvent::Accepted {
                message: Some(message),
                ..
            } => message,
            _ => panic!("expected accepted message"),
        };
        assert_eq!(original.mentions, vec![b.to_string()]);

        let live = next_ws_event(&mut a_socket).await;
        match live {
            TextEvent::Message { message } => {
                assert_eq!(message.id, original.id);
                assert_eq!(message.mentions, vec![b.to_string()]);
            }
            other => panic!("selected channel expected full message, got {other:?}"),
        }
        let activity = next_ws_event(&mut b_socket).await;
        let activity_json = serde_json::to_string(&activity).unwrap();
        assert!(activity_json.contains("\"body\":\"hello\""));
        match activity {
            TextEvent::ChannelActivity {
                channel_id,
                message_id,
                mentions_caller,
                author_id,
                author_name,
                body,
                ..
            } => {
                assert_eq!(channel_id, channel.id);
                assert_eq!(message_id, original.id);
                assert!(mentions_caller);
                assert_eq!(author_id, a.to_string());
                assert!(!author_name.is_empty());
                assert_eq!(body, "hello");
            }
            other => panic!("unselected channel expected activity, got {other:?}"),
        }

        let reply_send_id = Uuid::new_v4().to_string();
        send_ws(
            &mut b_socket,
            &TextRequest::Send {
                channel_id: channel.id.clone(),
                send_id: reply_send_id.clone(),
                body: "reply".into(),
                reply_to_id: Some(original.id),
                mentions: Vec::new(),
                attachments: Vec::new(),
            },
        )
        .await;
        let accepted = wait_ws_event(&mut b_socket, |event| {
            matches!(event, TextEvent::Accepted { send_id: id, .. } if id == &reply_send_id)
        })
        .await;
        let reply_message = match accepted {
            TextEvent::Accepted {
                message: Some(message),
                ..
            } => message,
            _ => panic!("expected accepted reply"),
        };
        assert_eq!(
            reply_message.reply_to.as_ref().map(|preview| preview.id),
            Some(original.id)
        );

        let live = next_ws_event(&mut a_socket).await;
        match live {
            TextEvent::Message { message } => {
                assert_eq!(message.id, reply_message.id);
                let preview = message.reply_to.expect("reply preview");
                assert_eq!(preview.id, original.id);
                assert_eq!(preview.excerpt, "hello");
            }
            other => panic!("selected channel expected reply message, got {other:?}"),
        }

        let follow_send_id = Uuid::new_v4().to_string();
        send_ws(
            &mut a_socket,
            &TextRequest::Send {
                channel_id: channel.id.clone(),
                send_id: follow_send_id.clone(),
                body: "followup".into(),
                reply_to_id: None,
                mentions: Vec::new(),
                attachments: Vec::new(),
            },
        )
        .await;
        let _ = wait_ws_event(&mut a_socket, |event| {
            matches!(event, TextEvent::Accepted { send_id: id, .. } if id == &follow_send_id)
        })
        .await;
        // B's own reply must not produce activity; the next activity is A's
        // follow-up (not mentioning B).
        let activity = next_ws_event(&mut b_socket).await;
        match activity {
            TextEvent::ChannelActivity {
                channel_id,
                message_id,
                mentions_caller,
                ..
            } => {
                assert_eq!(channel_id, channel.id);
                assert_ne!(message_id, reply_message.id);
                assert!(!mentions_caller);
            }
            other => panic!("expected follow-up activity, got {other:?}"),
        }

        drop(a_socket);
        drop(b_socket);
        server.abort();
        forwarding.abort();
    }

    struct ImmediateFetcher {
        calls: Arc<Mutex<Vec<String>>>,
        title: String,
    }

    impl PreviewFetcher for ImmediateFetcher {
        fn fetch_once<'a>(
            &'a self,
            url: Url,
        ) -> Pin<Box<dyn Future<Output = Result<PreviewResponse, PreviewError>> + Send + 'a>>
        {
            let calls = Arc::clone(&self.calls);
            let title = self.title.clone();
            Box::pin(async move {
                calls.lock().unwrap().push(url.to_string());
                Ok(PreviewResponse {
                    status: 200,
                    content_type: Some("text/html; charset=utf-8".into()),
                    location: None,
                    body: format!("<html><title>{title}</title></html>").into_bytes(),
                })
            })
        }
    }

    struct GateFetcher {
        calls: Arc<Mutex<Vec<String>>>,
        gate: tokio::sync::watch::Receiver<bool>,
    }

    impl PreviewFetcher for GateFetcher {
        fn fetch_once<'a>(
            &'a self,
            url: Url,
        ) -> Pin<Box<dyn Future<Output = Result<PreviewResponse, PreviewError>> + Send + 'a>>
        {
            let calls = Arc::clone(&self.calls);
            let mut gate = self.gate.clone();
            Box::pin(async move {
                calls.lock().unwrap().push(url.to_string());
                let _ = gate.wait_for(|ready| *ready).await;
                Ok(PreviewResponse {
                    status: 200,
                    content_type: Some("text/html".into()),
                    location: None,
                    body: b"<title>Live Preview</title>".to_vec(),
                })
            })
        }
    }

    async fn next_mutation(socket: &mut TestSocket, channel: &str, direct: &str) -> TextEvent {
        wait_ws_event(socket, |event| match event {
            TextEvent::Message { message } | TextEvent::MessageEdited { message } => {
                message.channel_id == channel
            }
            TextEvent::MessageDeleted { channel_id, .. } => channel_id == channel,
            TextEvent::ChannelSummaryUpdated { summary } => summary.channel_id == channel,
            TextEvent::DirectMessageEdited { message } => message.conversation_id == direct,
            TextEvent::DirectMessageDeleted {
                conversation_id, ..
            } => conversation_id == direct,
            TextEvent::EditAccepted { .. }
            | TextEvent::DeleteAccepted { .. }
            | TextEvent::DirectEditAccepted { .. }
            | TextEvent::DirectDeleteAccepted { .. }
            | TextEvent::MutationRejected { .. }
            | TextEvent::MembershipRemoved => true,
            _ => false,
        })
        .await
    }

    #[tokio::test]
    async fn message_mutations_route_to_selected_channels_and_direct_participants() {
        use crate::store::Store;
        use voice_protocol::ChannelKind;

        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let store = Store::connect(&url).await.expect("test database");
        let state = preview_state(store, PreviewConfig::network(false));
        let (a, a_token) = member_with_token(&state, "mutationa").await;
        let (b, b_token) = member_with_token(&state, "mutationb").await;
        let (c, c_token) = member_with_token(&state, "mutationc").await;
        let channel = state
            .store
            .create_channel(&tag("mutation"), ChannelKind::Text)
            .await
            .unwrap()
            .id;
        let direct = state
            .store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap()
            .id;
        let initial = state
            .store
            .send_text(
                a,
                &channel,
                &Uuid::new_v4().to_string(),
                "Initial".into(),
                None,
                &[b.to_string()],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let first_dm = state
            .store
            .send_direct(
                a,
                &direct,
                &Uuid::new_v4().to_string(),
                "First DM".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let dm = state
            .store
            .send_direct(
                a,
                &direct,
                &Uuid::new_v4().to_string(),
                "Original DM".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();

        let listener = state.store.listen_text().await.unwrap();
        let forwarding = tokio::spawn(forward_live(Arc::clone(&state), listener));
        let app = axum::Router::new()
            .route("/v1/text", axum::routing::get(upgrade))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut author = ws_connect(addr, &a_token).await;
        let mut notified = ws_connect(addr, &b_token).await;
        let mut selected = ws_connect(addr, &c_token).await;
        let mut outsider = ws_connect(addr, &c_token).await;
        for socket in [&mut author, &mut notified, &mut selected, &mut outsider] {
            wait_ws_event(socket, |event| {
                matches!(event, TextEvent::VoicePresence { .. })
            })
            .await;
        }
        send_ws(
            &mut selected,
            &TextRequest::Read {
                channel_id: channel.clone(),
                before: None,
            },
        )
        .await;
        wait_ws_event(&mut selected, |event| {
            matches!(event, TextEvent::History { .. })
        })
        .await;

        send_ws(
            &mut author,
            &TextRequest::Edit {
                channel_id: channel.clone(),
                message_id: initial.id,
                request_id: "same-mentions".into(),
                body: "Body only".into(),
                mentions: vec![b.to_string()],
            },
        )
        .await;
        assert!(
            matches!(next_mutation(&mut author, &channel, &direct).await,
            TextEvent::EditAccepted { request_id, message } if request_id == "same-mentions" && message.edited_at_unix_ms.is_some())
        );
        assert!(
            matches!(next_mutation(&mut selected, &channel, &direct).await,
            TextEvent::MessageEdited { message } if message.body == "Body only")
        );
        assert!(
            tokio::time::timeout(
                Duration::from_millis(100),
                next_mutation(&mut notified, &channel, &direct)
            )
            .await
            .is_err()
        );

        send_ws(
            &mut author,
            &TextRequest::Edit {
                channel_id: channel.clone(),
                message_id: initial.id,
                request_id: "remove-mention".into(),
                body: "Removed mention".into(),
                mentions: vec![],
            },
        )
        .await;
        assert!(
            matches!(next_mutation(&mut author, &channel, &direct).await,
            TextEvent::EditAccepted { request_id, .. } if request_id == "remove-mention")
        );
        assert!(
            matches!(next_mutation(&mut selected, &channel, &direct).await,
            TextEvent::MessageEdited { message } if message.id == initial.id && message.mentions.is_empty())
        );
        assert!(
            matches!(next_mutation(&mut notified, &channel, &direct).await,
            TextEvent::ChannelSummaryUpdated { summary } if summary.channel_id == channel
                && summary.latest_message_id == Some(initial.id) && summary.latest_mention_id.is_none())
        );
        assert!(
            tokio::time::timeout(
                Duration::from_millis(100),
                next_mutation(&mut outsider, &channel, &direct)
            )
            .await
            .is_err()
        );

        send_ws(
            &mut author,
            &TextRequest::Edit {
                channel_id: channel.clone(),
                message_id: initial.id,
                request_id: "add-mention".into(),
                body: "Added mention".into(),
                mentions: vec![b.to_string()],
            },
        )
        .await;
        assert!(
            matches!(next_mutation(&mut author, &channel, &direct).await,
            TextEvent::EditAccepted { request_id, .. } if request_id == "add-mention")
        );
        assert!(
            matches!(next_mutation(&mut selected, &channel, &direct).await,
            TextEvent::MessageEdited { message } if message.id == initial.id && message.mentions == [b.to_string()])
        );
        assert!(
            matches!(next_mutation(&mut notified, &channel, &direct).await,
            TextEvent::ChannelSummaryUpdated { summary } if summary.channel_id == channel
                && summary.latest_mention_id == Some(initial.id))
        );

        send_ws(
            &mut author,
            &TextRequest::Delete {
                channel_id: channel.clone(),
                message_id: initial.id,
                request_id: "delete-channel".into(),
            },
        )
        .await;
        assert!(
            matches!(next_mutation(&mut author, &channel, &direct).await,
            TextEvent::DeleteAccepted { request_id, .. } if request_id == "delete-channel")
        );
        assert!(
            matches!(next_mutation(&mut selected, &channel, &direct).await,
            TextEvent::MessageDeleted { message_id, .. } if message_id == initial.id)
        );
        for socket in [&mut notified, &mut outsider] {
            assert!(matches!(next_mutation(socket, &channel, &direct).await,
                TextEvent::ChannelSummaryUpdated { summary } if summary.channel_id == channel
                    && summary.latest_message_id.is_none() && summary.latest_mention_id.is_none()));
        }

        send_ws(
            &mut outsider,
            &TextRequest::DirectEdit {
                conversation_id: direct.clone(),
                message_id: dm.id,
                request_id: "outside".into(),
                body: "Unauthorized".into(),
            },
        )
        .await;
        assert!(
            matches!(next_mutation(&mut outsider, &channel, &direct).await,
            TextEvent::MutationRejected { request_id, .. } if request_id == "outside")
        );
        send_ws(
            &mut author,
            &TextRequest::DirectEdit {
                conversation_id: direct.clone(),
                message_id: dm.id,
                request_id: "edit-dm".into(),
                body: "Edited DM".into(),
            },
        )
        .await;
        assert!(
            matches!(next_mutation(&mut author, &channel, &direct).await,
            TextEvent::DirectEditAccepted { request_id, message } if request_id == "edit-dm" && message.body == "Edited DM")
        );
        for socket in [&mut author, &mut notified] {
            assert!(matches!(next_mutation(socket, &channel, &direct).await,
                TextEvent::DirectMessageEdited { message } if message.id == dm.id && message.body == "Edited DM"));
        }
        send_ws(
            &mut author,
            &TextRequest::DirectDelete {
                conversation_id: direct.clone(),
                message_id: dm.id,
                request_id: "delete-dm".into(),
            },
        )
        .await;
        assert!(
            matches!(next_mutation(&mut author, &channel, &direct).await,
            TextEvent::DirectDeleteAccepted { request_id, .. } if request_id == "delete-dm")
        );
        for socket in [&mut author, &mut notified] {
            assert!(matches!(next_mutation(socket, &channel, &direct).await,
                TextEvent::DirectMessageDeleted { message_id, last_message: Some(message), .. }
                    if message_id == dm.id && message.id == first_dm.id));
        }
        assert!(
            tokio::time::timeout(
                Duration::from_millis(100),
                next_mutation(&mut outsider, &channel, &direct)
            )
            .await
            .is_err()
        );

        let next = state
            .store
            .send_text(
                a,
                &channel,
                &Uuid::new_v4().to_string(),
                "Before removal".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        wait_ws_event(&mut selected, |event| {
            matches!(event,
            TextEvent::Message { message } if message.id == next.id)
        })
        .await;
        state.store.remove_member(c).await.unwrap();
        state
            .store
            .edit_text(a, &channel, next.id, "After removal".into(), &[], None)
            .await
            .unwrap();
        assert!(matches!(
            next_mutation(&mut selected, &channel, &direct).await,
            TextEvent::MembershipRemoved
        ));
        forwarding.abort();
        server.abort();
    }

    fn preview_state(store: crate::store::Store, previews: PreviewConfig) -> Arc<AppState> {
        Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews,
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: crate::http::hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        })
    }

    async fn wait_text_preview(
        store: &crate::store::Store,
        member_id: Uuid,
        channel_id: &str,
        message_id: i64,
    ) -> LinkPreview {
        for _ in 0..200 {
            if let Ok(page) = store.text_history(member_id, channel_id, None, None).await
                && let Some(preview) = page
                    .messages
                    .iter()
                    .find(|message| message.id == message_id)
                    .and_then(|message| message.preview.clone())
            {
                return preview;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("text preview was not stored");
    }

    async fn wait_direct_preview(
        store: &crate::store::Store,
        member_id: Uuid,
        conversation_id: &str,
        message_id: i64,
    ) -> LinkPreview {
        for _ in 0..200 {
            if let Ok(page) = store
                .direct_history(member_id, conversation_id, None, None)
                .await
                && let Some(preview) = page
                    .messages
                    .iter()
                    .find(|message| message.id == message_id)
                    .and_then(|message| message.preview.clone())
            {
                return preview;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("direct preview was not stored");
    }

    async fn send_request(state: &AppState, member_id: Uuid, request: TextRequest) -> TextEvent {
        let mut selection = None;
        handle_request(state, member_id, &mut selection, request)
            .await
            .ok()
            .expect("request event")
    }

    #[tokio::test]
    async fn previews_fetch_once_async_persist_and_respect_mode_and_attachments() {
        use crate::store::Store;
        use voice_protocol::{Attachment, AttachmentKind, ChannelKind};

        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(store) = Store::connect(&url).await else {
            return;
        };
        let calls = Arc::new(Mutex::new(Vec::new()));
        let enabled = preview_state(
            store.clone(),
            PreviewConfig::with_fetcher(
                true,
                Arc::new(ImmediateFetcher {
                    calls: Arc::clone(&calls),
                    title: "Preview Title".into(),
                }),
            ),
        );
        let disabled = preview_state(
            store.clone(),
            PreviewConfig::with_fetcher(
                false,
                Arc::new(ImmediateFetcher {
                    calls: Arc::clone(&calls),
                    title: "Disabled Title".into(),
                }),
            ),
        );
        let a = member(&enabled, "preva").await;
        let b = member(&enabled, "prevb").await;
        let c = member(&enabled, "prevc").await;
        let channel = enabled
            .store
            .create_channel(&tag("prev"), ChannelKind::Text)
            .await
            .unwrap();
        let send_id = Uuid::new_v4().to_string();
        let accepted = send_request(
            &enabled,
            a,
            TextRequest::Send {
                channel_id: channel.id.clone(),
                send_id: send_id.clone(),
                body: "Read https://example.com/page, then https://second.example/".into(),
                reply_to_id: None,
                mentions: Vec::new(),
                attachments: Vec::new(),
            },
        )
        .await;
        let message = match accepted {
            TextEvent::Accepted {
                message: Some(message),
                ..
            } => {
                assert!(message.preview.is_none());
                message
            }
            other => panic!("expected accepted message, got {other:?}"),
        };
        let preview = wait_text_preview(&enabled.store, b, &channel.id, message.id).await;
        assert_eq!(preview.url, "https://example.com/page");
        assert_eq!(preview.domain, "example.com");
        assert_eq!(preview.title, "Preview Title");
        assert_eq!(calls.lock().unwrap().len(), 1);

        let resent = send_request(
            &enabled,
            a,
            TextRequest::Send {
                channel_id: channel.id.clone(),
                send_id,
                body: "Read https://example.com/page".into(),
                reply_to_id: None,
                mentions: Vec::new(),
                attachments: Vec::new(),
            },
        )
        .await;
        assert!(matches!(
            resent,
            TextEvent::Accepted { message: Some(message), .. }
                if message.preview.as_ref() == Some(&preview)
        ));
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(calls.lock().unwrap().len(), 1);

        let disabled_accepted = send_request(
            &disabled,
            a,
            TextRequest::Send {
                channel_id: channel.id.clone(),
                send_id: Uuid::new_v4().to_string(),
                body: "Disabled https://disabled.example/x".into(),
                reply_to_id: None,
                mentions: Vec::new(),
                attachments: Vec::new(),
            },
        )
        .await;
        let disabled_id = match disabled_accepted {
            TextEvent::Accepted {
                message: Some(message),
                ..
            } => {
                assert!(message.preview.is_none());
                message.id
            }
            other => panic!("expected disabled accepted, got {other:?}"),
        };
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(calls.lock().unwrap().len(), 1);
        let disabled_history = enabled
            .store
            .text_history(b, &channel.id, None, None)
            .await
            .unwrap();
        let disabled_message = disabled_history
            .messages
            .iter()
            .find(|message| message.id == disabled_id)
            .expect("disabled message is stored");
        assert!(disabled_message.preview.is_none());

        let attachment = Attachment {
            id: Uuid::new_v4().to_string(),
            kind: AttachmentKind::Image,
            name: "file.png".into(),
            media_type: "image/png".into(),
            size_bytes: 3,
            url: "/v1/attachments/example".into(),
            width: Some(1),
            height: Some(1),
        };
        spawn_text_preview(
            &enabled,
            &TextMessage {
                id: 1,
                channel_id: channel.id.clone(),
                author_id: a.to_string(),
                author_name: "A".into(),
                body: String::new(),
                sent_at_unix_ms: Some(1),
                edited_at_unix_ms: None,
                expires_in_ms: None,
                reply_to: None,
                mentions: Vec::new(),
                attachments: vec![attachment.clone()],
                preview: None,
            },
        );
        spawn_direct_preview(
            &enabled,
            &DirectMessage {
                id: 2,
                conversation_id: Uuid::new_v4().to_string(),
                author_id: a.to_string(),
                author_name: "A".into(),
                body: String::new(),
                sent_at_unix_ms: Some(1),
                edited_at_unix_ms: None,
                expires_in_ms: None,
                reply_to: None,
                attachments: vec![attachment],
                preview: None,
            },
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(calls.lock().unwrap().len(), 1);

        let conversation = enabled
            .store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let ac = enabled
            .store
            .open_direct_conversation(a, &c.to_string(), None)
            .await
            .unwrap();
        let direct = send_request(
            &enabled,
            a,
            TextRequest::DirectSend {
                conversation_id: conversation.id.clone(),
                send_id: Uuid::new_v4().to_string(),
                body: "DM https://dm.example/path.".into(),
                reply_to_id: None,
                attachments: Vec::new(),
            },
        )
        .await;
        let direct_id = match direct {
            TextEvent::DirectAccepted {
                message: Some(message),
                ..
            } => {
                assert!(message.preview.is_none());
                message.id
            }
            other => panic!("expected direct accepted, got {other:?}"),
        };
        let direct_preview =
            wait_direct_preview(&enabled.store, b, &conversation.id, direct_id).await;
        assert_eq!(direct_preview.url, "https://dm.example/path");
        assert_eq!(direct_preview.domain, "dm.example");
        assert_eq!(calls.lock().unwrap().len(), 2);
        let listed = enabled.store.direct_conversations(b, None).await.unwrap();
        assert_eq!(
            listed
                .iter()
                .find(|item| item.id == conversation.id)
                .unwrap()
                .last_message
                .as_ref()
                .unwrap()
                .preview,
            Some(direct_preview.clone())
        );
        assert!(matches!(
            enabled
                .store
                .direct_history(c, &conversation.id, None, None)
                .await,
            Err(TextError::Rejected(_))
        ));
        assert!(
            enabled
                .store
                .direct_history(a, &ac.id, None, None)
                .await
                .unwrap()
                .messages
                .is_empty()
        );

        let disabled_direct = send_request(
            &disabled,
            a,
            TextRequest::DirectSend {
                conversation_id: conversation.id.clone(),
                send_id: Uuid::new_v4().to_string(),
                body: "Disabled https://disabled.example/dm".into(),
                reply_to_id: None,
                attachments: Vec::new(),
            },
        )
        .await;
        store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let disabled_direct_id = match disabled_direct {
            TextEvent::DirectAccepted {
                message: Some(message),
                ..
            } => message.id,
            other => panic!("expected disabled direct accepted, got {other:?}"),
        };
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(calls.lock().unwrap().len(), 2);
        let direct_history = enabled
            .store
            .direct_history(b, &conversation.id, None, None)
            .await
            .unwrap();
        assert!(
            direct_history
                .messages
                .iter()
                .find(|message| message.id == disabled_direct_id)
                .is_some_and(|message| message.preview.is_none())
        );
    }

    #[tokio::test]
    async fn completed_preview_pushes_only_to_selected_active_readers() {
        use crate::store::Store;
        use tokio::sync::watch;
        use voice_protocol::ChannelKind;

        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(store) = Store::connect(&url).await else {
            return;
        };
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (gate_tx, gate_rx) = watch::channel(false);
        let state = preview_state(
            store,
            PreviewConfig::with_fetcher(
                true,
                Arc::new(GateFetcher {
                    calls: Arc::clone(&calls),
                    gate: gate_rx,
                }),
            ),
        );
        let updates = state.store.listen_text().await.expect("listen");
        let forwarding = tokio::spawn(forward_live(Arc::clone(&state), updates));
        let app = axum::Router::new()
            .route("/v1/text", axum::routing::get(upgrade))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let (_, a_token) = member_with_token(&state, "preva").await;
        let (_, b_token) = member_with_token(&state, "prevb").await;
        let (c, c_token) = member_with_token(&state, "prevc").await;
        let selected = state
            .store
            .create_channel(&tag("prevsel"), ChannelKind::Text)
            .await
            .unwrap();
        let other = state
            .store
            .create_channel(&tag("prevoth"), ChannelKind::Text)
            .await
            .unwrap();
        let mut a_socket = ws_connect(addr, &a_token).await;
        let mut b_socket = ws_connect(addr, &b_token).await;
        let mut c_socket = ws_connect(addr, &c_token).await;
        for socket in [&mut a_socket, &mut b_socket, &mut c_socket] {
            wait_ws_event(socket, |event| {
                matches!(event, TextEvent::ChannelSummaries { .. })
            })
            .await;
        }
        send_ws(
            &mut a_socket,
            &TextRequest::Read {
                channel_id: selected.id.clone(),
                before: None,
            },
        )
        .await;
        send_ws(
            &mut c_socket,
            &TextRequest::Read {
                channel_id: selected.id.clone(),
                before: None,
            },
        )
        .await;
        send_ws(
            &mut b_socket,
            &TextRequest::Read {
                channel_id: other.id.clone(),
                before: None,
            },
        )
        .await;
        for socket in [&mut a_socket, &mut b_socket, &mut c_socket] {
            wait_ws_event(socket, |event| matches!(event, TextEvent::History { .. })).await;
        }

        let send_id = Uuid::new_v4().to_string();
        send_ws(
            &mut a_socket,
            &TextRequest::Send {
                channel_id: selected.id.clone(),
                send_id: send_id.clone(),
                body: "Live https://live.example/page.".into(),
                reply_to_id: None,
                mentions: Vec::new(),
                attachments: Vec::new(),
            },
        )
        .await;
        let accepted = wait_ws_event(
            &mut a_socket,
            |event| matches!(event, TextEvent::Accepted { send_id: id, .. } if id == &send_id),
        )
        .await;
        let message_id = match accepted {
            TextEvent::Accepted {
                message: Some(message),
                ..
            } => {
                assert!(message.preview.is_none());
                message.id
            }
            other => panic!("expected accepted message, got {other:?}"),
        };
        let live = wait_ws_event(
            &mut a_socket,
            |event| matches!(event, TextEvent::Message { message } if message.id == message_id),
        )
        .await;
        assert!(matches!(
            live,
            TextEvent::Message { message } if message.preview.is_none()
        ));
        wait_ws_event(&mut b_socket, |event| {
            matches!(
                event,
                TextEvent::ChannelActivity { channel_id, message_id: id, .. }
                    if channel_id == &selected.id && *id == message_id
            )
        })
        .await;

        assert!(state.store.remove_member(c).await.unwrap());
        assert!(!*gate_tx.borrow());
        gate_tx.send(true).unwrap();
        let preview_event = wait_ws_event(&mut a_socket, |event| {
            matches!(
                event,
                TextEvent::PreviewUpdated { message_id: id, .. } if *id == message_id
            )
        })
        .await;
        match preview_event {
            TextEvent::PreviewUpdated {
                channel_id,
                message_id: id,
                preview,
            } => {
                assert_eq!(channel_id, selected.id);
                assert_eq!(id, message_id);
                assert_eq!(preview.url, "https://live.example/page");
                assert_eq!(preview.domain, "live.example");
                assert_eq!(preview.title, "Live Preview");
            }
            other => panic!("expected preview update, got {other:?}"),
        }

        loop {
            let event = next_ws_event(&mut c_socket).await;
            if let TextEvent::PreviewUpdated { message_id: id, .. } = event
                && id == message_id
            {
                panic!("removed member received preview update");
            }
            if matches!(event, TextEvent::MembershipRemoved) {
                break;
            }
        }

        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        loop {
            match tokio::time::timeout_at(deadline, next_ws_event(&mut b_socket)).await {
                Ok(TextEvent::PreviewUpdated { message_id: id, .. }) if id == message_id => {
                    panic!("unselected channel received preview update");
                }
                Ok(_) => continue,
                Err(_) => break,
            }
        }

        drop(a_socket);
        drop(b_socket);
        drop(c_socket);
        server.abort();
        forwarding.abort();
    }

    #[tokio::test]
    async fn mutation_event_refreshes_unselected_summary_counts_for_older_changes() {
        use voice_protocol::ChannelKind;
        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(store) = crate::store::Store::connect(&url).await else {
            return;
        };
        let state = Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::network(false),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: crate::http::hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        });
        let author = member(&state, "muta").await;
        let reader = member(&state, "mutb").await;
        let channel = state
            .store
            .create_channel(&tag("mut"), ChannelKind::Text)
            .await
            .unwrap();
        let channel_id = Uuid::parse_str(&channel.id).unwrap();
        let first = state
            .store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "older".into(),
                None,
                &[reader.to_string()],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        state
            .store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "newer".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        state
            .store
            .delete_text(author, &channel.id, first.id, None)
            .await
            .unwrap();
        let event = mutation_event(
            &state,
            reader,
            None,
            LiveEvent::ChannelMutation {
                channel_id,
                message_id: first.id,
                deleted_author: Some(author),
                mentions_changed: Arc::from([]),
            },
        )
        .await
        .ok()
        .expect("mutation event")
        .expect("summary update");
        match event {
            TextEvent::ChannelSummaryUpdated { summary } => {
                assert_eq!(summary.channel_id, channel.id);
                assert_eq!(summary.unread_count, 1);
                assert_eq!(summary.mention_count, 0);
            }
            other => panic!("expected summary update, got {other:?}"),
        }
        let renamed = mutation_event(
            &state,
            reader,
            None,
            LiveEvent::ChannelMutation {
                channel_id,
                message_id: first.id,
                deleted_author: None,
                mentions_changed: Arc::from([reader]),
            },
        )
        .await
        .ok()
        .expect("mention mutation event");
        assert!(matches!(
            renamed,
            Some(TextEvent::ChannelSummaryUpdated { .. })
        ));
    }

    #[tokio::test]
    async fn read_markers_sync_same_membership_sessions_and_isolate_other_members() {
        use voice_protocol::ChannelKind;

        let Ok(url) = std::env::var("DATABASE_URL") else {
            return;
        };
        let Ok(store) = crate::store::Store::connect(&url).await else {
            return;
        };
        let state = Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::network(false),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: crate::http::hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        });
        let app = axum::Router::new()
            .route("/v1/text", axum::routing::get(upgrade))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let (a, a_token) = member_with_token(&state, "marka").await;
        let (b, b_token) = member_with_token(&state, "markb").await;
        let channel = state
            .store
            .create_channel(&tag("mark"), ChannelKind::Text)
            .await
            .unwrap();
        let message = state
            .store
            .send_text(
                b,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "hello a".into(),
                None,
                &[a.to_string()],
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("message");

        let mut a_one = ws_connect(addr, &a_token).await;
        let mut a_two = ws_connect(addr, &a_token).await;
        let mut b_socket = ws_connect(addr, &b_token).await;
        wait_ws_event(&mut a_one, |event| {
            matches!(event, TextEvent::ChannelSummaries { .. })
        })
        .await;
        wait_ws_event(&mut a_two, |event| {
            matches!(event, TextEvent::ChannelSummaries { .. })
        })
        .await;
        wait_ws_event(&mut b_socket, |event| {
            matches!(event, TextEvent::ChannelSummaries { .. })
        })
        .await;

        send_ws(
            &mut a_one,
            &TextRequest::MarkRead {
                channel_id: channel.id.clone(),
                message_id: Some(message.id),
            },
        )
        .await;
        let expected = |event: &TextEvent| {
            matches!(
                event,
                TextEvent::ChannelSummaryUpdated { summary }
                    if summary.channel_id == channel.id
                        && summary.last_read_message_id == Some(message.id)
                        && summary.unread_count == 0
                        && summary.mention_count == 0
            )
        };
        wait_ws_event(&mut a_one, expected).await;
        wait_ws_event(&mut a_two, expected).await;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        loop {
            match tokio::time::timeout_at(deadline, next_ws_event(&mut b_socket)).await {
                Ok(event) => assert!(
                    !matches!(
                        event,
                        TextEvent::ChannelSummaryUpdated { .. }
                            | TextEvent::DirectConversationUpdated { .. }
                    ),
                    "other members must not receive private read markers"
                ),
                Err(_) => break,
            }
        }
        let b_summary = state
            .store
            .channel_summaries(b, None)
            .await
            .unwrap()
            .unwrap()
            .into_iter()
            .find(|summary| summary.channel_id == channel.id)
            .unwrap();
        assert_eq!(b_summary.last_read_message_id, None);

        send_ws(
            &mut a_one,
            &TextRequest::MarkUnread {
                channel_id: channel.id.clone(),
                message_id: message.id,
            },
        )
        .await;
        let expected_unread = |event: &TextEvent| {
            matches!(
                event,
                TextEvent::ChannelSummaryUpdated { summary }
                    if summary.channel_id == channel.id
                        && summary.last_read_message_id == None
                        && summary.unread_count == 1
                        && summary.mention_count == 1
            )
        };
        wait_ws_event(&mut a_one, expected_unread).await;
        wait_ws_event(&mut a_two, expected_unread).await;

        let conversation = state
            .store
            .open_direct_conversation(a, &b.to_string(), None)
            .await
            .unwrap();
        let direct = state
            .store
            .send_direct(
                b,
                &conversation.id,
                &Uuid::new_v4().to_string(),
                "hello dm".into(),
                None,
                &[],
                None,
            )
            .await
            .unwrap()
            .expect("direct message");
        send_ws(
            &mut a_one,
            &TextRequest::DirectMarkRead {
                conversation_id: conversation.id.clone(),
                message_id: Some(direct.id),
            },
        )
        .await;
        let expected_direct = |event: &TextEvent| {
            matches!(
                event,
                TextEvent::DirectConversationUpdated { conversation: updated }
                    if updated.id == conversation.id
                        && updated.last_read_message_id == Some(direct.id)
                        && updated.unread_count == 0
            )
        };
        wait_ws_event(&mut a_one, expected_direct).await;
        wait_ws_event(&mut a_two, expected_direct).await;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
        loop {
            match tokio::time::timeout_at(deadline, next_ws_event(&mut b_socket)).await {
                Ok(event) => assert!(
                    !matches!(event, TextEvent::DirectConversationUpdated { .. }),
                    "the other direct participant must not receive this marker"
                ),
                Err(_) => break,
            }
        }
        let b_conversation = state
            .store
            .direct_conversation(b, &conversation.id, None)
            .await
            .unwrap();
        assert_eq!(b_conversation.last_read_message_id, None);

        send_ws(
            &mut a_one,
            &TextRequest::DirectMarkUnread {
                conversation_id: conversation.id.clone(),
                message_id: direct.id,
            },
        )
        .await;
        let expected_direct_unread = |event: &TextEvent| {
            matches!(
                event,
                TextEvent::DirectConversationUpdated { conversation: updated }
                    if updated.id == conversation.id
                        && updated.last_read_message_id == None
                        && updated.unread_count == 1
            )
        };
        wait_ws_event(&mut a_one, expected_direct_unread).await;
        wait_ws_event(&mut a_two, expected_direct_unread).await;

        drop(a_one);
        drop(a_two);
        drop(b_socket);
        server.abort();
    }
}
