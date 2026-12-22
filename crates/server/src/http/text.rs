use std::{sync::Arc, time::Duration};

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
use voice_protocol::{TextEvent, TextRequest};

use super::{ApiError, AppState, bearer_digest};
use crate::store::{DatabaseError, MembershipAccess, TextError};

const MAX_REQUEST_BYTES: usize = 64 * 1024;
const CHANNEL_POLL_INTERVAL: Duration = Duration::from_secs(1);
const PRUNE_INTERVAL: Duration = Duration::from_secs(60);
const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const LIVE_BUFFER: usize = 256;

pub(super) struct TextState {
    retention_days: Option<i32>,
    live: broadcast::Sender<LiveEvent>,
    presence: broadcast::Sender<()>,
}

impl TextState {
    pub(super) fn new(retention_days: Option<i32>, presence: broadcast::Sender<()>) -> Self {
        Self {
            retention_days,
            live: broadcast::channel(LIVE_BUFFER).0,
            presence,
        }
    }

    pub(super) fn retention_days(&self) -> Option<i32> {
        self.retention_days
    }
}

#[derive(Clone, Copy)]
enum LiveEvent {
    Message { channel_id: Uuid, id: i64 },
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
                if let Some((channel_id, id)) = notification.payload().split_once(':')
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

pub(super) async fn prune_periodically(state: Arc<AppState>, retention_days: i32) {
    let mut interval = time::interval_at(Instant::now() + PRUNE_INTERVAL, PRUNE_INTERVAL);
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        if let Err(error) = state.store.prune_text(retention_days).await {
            eprintln!("Could not prune expired text: {error}");
        }
    }
}

async fn session(
    mut socket: WebSocket,
    state: Arc<AppState>,
    member_id: Uuid,
    digest: crate::secret::Digest,
) {
    match session_events(&mut socket, &state, member_id, &digest).await {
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
) -> Result<(), SessionEnd> {
    let mut live = state.text.live.subscribe();
    let mut presence = state.text.presence.subscribe();
    let mut selection = None;
    let mut published_channels = None;
    refresh_channels(socket, state, member_id, &mut published_channels).await?;
    let rooms = state
        .voice
        .as_ref()
        .map(|voice| voice.rooms.presence_snapshot())
        .unwrap_or_default();
    write_event(socket, &TextEvent::VoicePresence { rooms }).await?;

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
                let event = match frame {
                    Some(Ok(Message::Text(json))) => match serde_json::from_str(json.as_str()) {
                        Ok(request) => handle_request(state, member_id, &mut selection, request).await?,
                        Err(_) => invalid_request(state, member_id).await?,
                    },
                    Some(Ok(Message::Binary(_))) => invalid_request(state, member_id).await?,
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => return Ok(()),
                };
                write_event(socket, &event).await?;
            }
            notification = live.recv() => {
                let Ok(LiveEvent::Message { channel_id, id }) = notification else {
                    // Reconnect and reload history rather than silently skipping lost live messages.
                    return Ok(());
                };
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
                        Ok(Some(mentions_caller)) => {
                            write_event(socket, &TextEvent::ChannelActivity {
                                channel_id: channel_id.to_string(),
                                message_id: id,
                                mentions_caller,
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
        }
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
            Ok(TextEvent::Accepted { send_id, message })
        }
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
        } => match state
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
            Ok(message) => Ok(TextEvent::DirectAccepted { send_id, message }),
            Err(error) => text_error(error, Some(send_id)),
        },
    }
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
    use std::time::Duration;

    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{Message as WsMessage, client::IntoClientRequest, http::header},
    };

    type TestSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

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
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        format!(
            "{name}{}{}",
            nanos % 100_000,
            COUNTER.fetch_add(1, Ordering::Relaxed)
        )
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
            attachments: crate::http::AttachmentLimits::default(),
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
            attachments: crate::http::AttachmentLimits::default(),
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

        let (_, a_token) = member_with_token(&state, "liva").await;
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
        assert!(!activity_json.contains("\"body\""));
        match activity {
            TextEvent::ChannelActivity {
                channel_id,
                message_id,
                mentions_caller,
            } => {
                assert_eq!(channel_id, channel.id);
                assert_eq!(message_id, original.id);
                assert!(mentions_caller);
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
}
