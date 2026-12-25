use super::*;
use crate::previews::PreviewConfig;
use futures_util::{SinkExt, StreamExt};
use std::time::Duration;
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{Message as WsMessage, client::IntoClientRequest, http::header},
};

mod direct_conversations;
mod link_previews;
mod live_delivery;
mod message_mutations;
mod online_presence;
mod read_markers;
mod search;
mod typing;

type TestSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

async fn ws_connect(addr: std::net::SocketAddr, token: &str) -> TestSocket {
    let url = format!("ws://{addr}/v1/text");
    let mut request = url.as_str().into_client_request().expect("ws request");
    request.headers_mut().insert(
        header::AUTHORIZATION,
        format!("Bearer {token}").parse().expect("auth header"),
    );
    request.headers_mut().insert(
        header::HeaderName::from_static(voice_protocol::PROTOCOL_HEADER),
        voice_protocol::PROTOCOL_VERSION
            .to_string()
            .parse()
            .expect("protocol header"),
    );
    request.headers_mut().insert(
        header::HeaderName::from_static(voice_protocol::CLIENT_VERSION_HEADER),
        voice_protocol::APP_VERSION
            .parse()
            .expect("client version header"),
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
