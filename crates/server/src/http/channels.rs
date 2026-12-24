use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use uuid::Uuid;
use voice_protocol::{Channel, ChannelKind, CreateChannelRequest, RenameChannelRequest};

use super::{ApiError, AppState, require_admin};
use crate::name::{self, NameError};

fn channel_name(input: &str) -> Result<String, ApiError> {
    name::normalize(input).map_err(|error| match error {
        NameError::Length => ApiError(
            StatusCode::BAD_REQUEST,
            "Enter a channel name between 1 and 64 characters.",
        ),
        NameError::Control => ApiError(
            StatusCode::BAD_REQUEST,
            "Channel names cannot contain control characters.",
        ),
    })
}

fn not_found() -> ApiError {
    ApiError(StatusCode::NOT_FOUND, "No channel has that ID.")
}

fn parse_id(id: &str) -> Result<Uuid, ApiError> {
    Uuid::parse_str(id).map_err(|_| not_found())
}

fn notify_members(state: &AppState) {
    state.text.notify_channels_changed();
}

pub(crate) async fn list(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<Vec<Channel>>, ApiError> {
    require_admin(&state, &headers).await?;
    let channels = state
        .store
        .list_all_channels()
        .await
        .map_err(|error| ApiError::database("list channels", error))?;
    Ok(Json(channels))
}

pub(crate) async fn create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request: Result<Json<CreateChannelRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin(&state, &headers).await?;
    let Json(request) = request.map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "Send a channel name and kind as JSON.",
        )
    })?;
    let name = channel_name(&request.name)?;
    let channel = state
        .store
        .create_channel(&name, request.kind)
        .await
        .map_err(|error| ApiError::database("create the channel", error))?;
    notify_members(&state);
    Ok((StatusCode::CREATED, Json(channel)))
}

pub(crate) async fn rename(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    request: Result<Json<RenameChannelRequest>, JsonRejection>,
) -> Result<Json<Channel>, ApiError> {
    require_admin(&state, &headers).await?;
    let id = parse_id(&id)?;
    let Json(request) =
        request.map_err(|_| ApiError(StatusCode::BAD_REQUEST, "Send a channel name as JSON."))?;
    let name = channel_name(&request.name)?;
    let channel = state
        .store
        .rename_channel(id, &name)
        .await
        .map_err(|error| ApiError::database("rename the channel", error))?
        .ok_or_else(not_found)?;
    notify_members(&state);
    Ok(Json(channel))
}

pub(crate) async fn archive(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Channel>, ApiError> {
    require_admin(&state, &headers).await?;
    let id = parse_id(&id)?;
    let channel = state
        .store
        .set_channel_archived(id, true)
        .await
        .map_err(|error| ApiError::database("archive the channel", error))?
        .ok_or_else(not_found)?;
    if channel.kind == ChannelKind::Voice
        && let Some(voice) = &state.voice
    {
        voice.rooms.archive_channel(id);
    }
    notify_members(&state);
    Ok(Json(channel))
}

pub(crate) async fn restore(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Channel>, ApiError> {
    require_admin(&state, &headers).await?;
    let id = parse_id(&id)?;
    let channel = state
        .store
        .set_channel_archived(id, false)
        .await
        .map_err(|error| ApiError::database("restore the channel", error))?
        .ok_or_else(not_found)?;
    notify_members(&state);
    Ok(Json(channel))
}

#[cfg(test)]
mod tests {
    use std::{sync::Arc, time::Duration};

    use axum::{
        Router,
        routing::{get, patch, post},
    };
    use futures_util::StreamExt;
    use tokio::sync::broadcast;
    use tokio_tungstenite::{
        MaybeTlsStream, WebSocketStream, connect_async,
        tungstenite::{Message as WsMessage, client::IntoClientRequest, http::header as ws_header},
    };
    use voice_protocol::{CreateChannelRequest, RenameChannelRequest, TextEvent};

    use super::*;
    use crate::{
        http::{AppState, hash_password, text::TextState},
        secret::provided_digest,
        store::Store,
    };

    type TestSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

    fn test_code() -> String {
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

    fn test_name(tag: &str) -> String {
        let suffix = Uuid::new_v4().simple().to_string();
        format!("{tag}{}", &suffix[..16])
    }

    fn test_key(value: &str) -> String {
        use caseless::Caseless;
        use unicode_normalization::UnicodeNormalization;
        value.nfd().default_case_fold().nfc().collect()
    }

    fn test_bearer(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
        headers
    }

    async fn test_state() -> Option<Arc<AppState>> {
        test_state_with_voice(None).await
    }

    async fn test_state_with_voice(
        voice: Option<crate::http::voice::VoiceState>,
    ) -> Option<Arc<AppState>> {
        let url = std::env::var("DATABASE_URL").ok()?;
        let store = Store::connect(&url).await.ok()?;
        Some(Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::disabled(),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        }))
    }

    async fn member(state: &Arc<AppState>, tag: &str) -> (Uuid, String) {
        let invite = test_code();
        let token = test_code();
        let username = test_name(tag);
        let display = test_name(tag);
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
                display.clone(),
                &test_key(&display),
                username.clone(),
                &test_key(&username),
                "$argon2id$test-hash".to_owned(),
            )
            .await
            .unwrap_or_else(|_| panic!("signup {tag}"));
        (home.membership.id.parse().unwrap(), token)
    }

    fn response<T: IntoResponse>(result: Result<T, ApiError>) -> axum::response::Response {
        match result {
            Ok(value) => value.into_response(),
            Err(error) => error.into_response(),
        }
    }

    async fn json_body<T: serde::de::DeserializeOwned>(response: axum::response::Response) -> T {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn json(value: impl serde::Serialize) -> String {
        serde_json::to_string(&value).unwrap()
    }

    async fn http_call(
        client: &reqwest::Client,
        method: reqwest::Method,
        url: String,
        token: &str,
        body: Option<String>,
    ) -> (reqwest::StatusCode, String) {
        let mut request = client.request(method, url).bearer_auth(token);
        if let Some(body) = body {
            request = request
                .header("content-type", "application/json")
                .body(body);
        }
        let response = request.send().await.expect("http request");
        let status = response.status();
        (status, response.text().await.expect("response body"))
    }

    async fn ws_connect(addr: std::net::SocketAddr, token: &str) -> TestSocket {
        let url = format!("ws://{addr}/v1/text");
        let mut request = url.as_str().into_client_request().expect("ws request");
        request.headers_mut().insert(
            ws_header::AUTHORIZATION,
            format!("Bearer {token}").parse().expect("auth header"),
        );
        request.headers_mut().insert(
            ws_header::HeaderName::from_static(voice_protocol::PROTOCOL_HEADER),
            voice_protocol::PROTOCOL_VERSION
                .to_string()
                .parse()
                .expect("protocol header"),
        );
        request.headers_mut().insert(
            ws_header::HeaderName::from_static(voice_protocol::CLIENT_VERSION_HEADER),
            voice_protocol::APP_VERSION
                .parse()
                .expect("client version header"),
        );
        connect_async(request).await.expect("ws connect").0
    }

    async fn wait_ws_event(
        socket: &mut TestSocket,
        mut matches: impl FnMut(&TextEvent) -> bool,
    ) -> TextEvent {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(5), socket.next())
                .await
                .expect("socket timeout")
                .expect("socket closed")
                .expect("socket error");
            let event = match frame {
                WsMessage::Text(text) => serde_json::from_str(text.as_str()).expect("event json"),
                WsMessage::Ping(_) | WsMessage::Pong(_) => continue,
                other => panic!("unexpected ws frame: {other:?}"),
            };
            if matches(&event) {
                return event;
            }
        }
    }

    #[tokio::test]
    async fn archiving_voice_channel_ends_active_voice_sessions() {
        if std::env::var("DATABASE_URL").is_err() {
            return;
        }
        let voice = crate::http::voice::test_voice_state(broadcast::channel(8).0).await;
        let Some(state) = test_state_with_voice(Some(voice)).await else {
            return;
        };
        let (admin, admin_token) = member(&state, "chvoiceadmin").await;
        state.store.set_admin_by_id(admin, true).await.unwrap();
        let channel = state
            .store
            .create_channel(&test_name("chvoice"), ChannelKind::Voice)
            .await
            .unwrap();
        let voice = state.voice.as_ref().expect("voice state");
        let session = crate::http::voice::test_voice_session(
            voice,
            admin,
            Uuid::parse_str(&channel.id).unwrap(),
        );
        assert!(!session.is_archived());
        let archived = response(
            archive(
                State(state.clone()),
                test_bearer(&admin_token),
                Path(channel.id.clone()),
            )
            .await,
        );
        assert_eq!(archived.status(), StatusCode::OK);
        assert!(session.is_archived());
    }

    #[tokio::test]
    async fn admin_channel_endpoints_require_admin_and_validate_names() {
        let Some(state) = test_state().await else {
            return;
        };
        let (admin, admin_token) = member(&state, "chadmin").await;
        let (_non_admin, non_admin_token) = member(&state, "chmember").await;
        state.store.set_admin_by_id(admin, true).await.unwrap();

        let existing = state
            .store
            .create_channel(&test_name("chkeep"), ChannelKind::Text)
            .await
            .unwrap();
        let denied_name = test_name("chdenied");
        let denied_amend = test_name("chhacked");

        for (token, expected) in [
            (None, StatusCode::UNAUTHORIZED),
            (Some(non_admin_token.as_str()), StatusCode::FORBIDDEN),
        ] {
            let headers = token.map(test_bearer).unwrap_or_default();
            let list_response = response(list(State(state.clone()), headers.clone()).await);
            assert_eq!(list_response.status(), expected);
            let create_response = response(
                create(
                    State(state.clone()),
                    headers.clone(),
                    Ok(Json(CreateChannelRequest {
                        name: denied_name.clone(),
                        kind: ChannelKind::Text,
                    })),
                )
                .await,
            );
            assert_eq!(create_response.status(), expected);
            let rename_response = response(
                rename(
                    State(state.clone()),
                    headers.clone(),
                    Path(existing.id.clone()),
                    Ok(Json(RenameChannelRequest {
                        name: denied_amend.clone(),
                    })),
                )
                .await,
            );
            assert_eq!(rename_response.status(), expected);
            let archive_response = response(
                archive(
                    State(state.clone()),
                    headers.clone(),
                    Path(existing.id.clone()),
                )
                .await,
            );
            assert_eq!(archive_response.status(), expected);
            let restore_response = response(
                restore(
                    State(state.clone()),
                    headers.clone(),
                    Path(existing.id.clone()),
                )
                .await,
            );
            assert_eq!(restore_response.status(), expected);
        }

        // Rejected requests leave channel state untouched.
        let unchanged = state
            .store
            .list_all_channels()
            .await
            .unwrap()
            .into_iter()
            .find(|channel| channel.id == existing.id)
            .unwrap();
        assert_eq!(unchanged.name, existing.name);
        assert!(!unchanged.archived);
        assert!(
            state
                .store
                .list_all_channels()
                .await
                .unwrap()
                .iter()
                .all(|channel| channel.name != denied_name && channel.name != denied_amend)
        );

        // Admin access is checked on every request, not cached from an earlier success.
        let admin_headers = test_bearer(&admin_token);
        assert_eq!(
            response(list(State(state.clone()), admin_headers.clone()).await).status(),
            StatusCode::OK
        );
        state.store.set_admin_by_id(admin, false).await.unwrap();
        assert_eq!(
            response(list(State(state.clone()), admin_headers.clone()).await).status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            response(
                create(
                    State(state.clone()),
                    admin_headers.clone(),
                    Ok(Json(CreateChannelRequest {
                        name: denied_name.clone(),
                        kind: ChannelKind::Text,
                    })),
                )
                .await,
            )
            .status(),
            StatusCode::FORBIDDEN
        );
        state.store.set_admin_by_id(admin, true).await.unwrap();

        // Names use the CLI rules: 1-64 characters after trim, no control characters.
        let long_name = "x".repeat(65);
        for bad in ["", "   ", long_name.as_str(), "bad\u{7}name"] {
            let create_response = response(
                create(
                    State(state.clone()),
                    admin_headers.clone(),
                    Ok(Json(CreateChannelRequest {
                        name: bad.to_owned(),
                        kind: ChannelKind::Text,
                    })),
                )
                .await,
            );
            assert_eq!(create_response.status(), StatusCode::BAD_REQUEST);
            let rename_response = response(
                rename(
                    State(state.clone()),
                    admin_headers.clone(),
                    Path(existing.id.clone()),
                    Ok(Json(RenameChannelRequest {
                        name: bad.to_owned(),
                    })),
                )
                .await,
            );
            assert_eq!(rename_response.status(), StatusCode::BAD_REQUEST);
        }

        let created = response(
            create(
                State(state.clone()),
                admin_headers.clone(),
                Ok(Json(CreateChannelRequest {
                    name: "  Valid  ".to_owned(),
                    kind: ChannelKind::Text,
                })),
            )
            .await,
        );
        assert_eq!(created.status(), StatusCode::CREATED);
        let created: Channel = json_body(created).await;
        assert_eq!(created.name, "Valid");

        let renamed = response(
            rename(
                State(state.clone()),
                admin_headers.clone(),
                Path(created.id.clone()),
                Ok(Json(RenameChannelRequest {
                    name: "  Renamed  ".to_owned(),
                })),
            )
            .await,
        );
        assert_eq!(renamed.status(), StatusCode::OK);
        let renamed: Channel = json_body(renamed).await;
        assert_eq!(renamed.name, "Renamed");

        // Unknown or malformed IDs are not found.
        let missing = response(
            archive(
                State(state.clone()),
                admin_headers.clone(),
                Path(Uuid::new_v4().to_string()),
            )
            .await,
        );
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        let malformed = response(
            restore(
                State(state.clone()),
                admin_headers,
                Path("not-an-id".to_owned()),
            )
            .await,
        );
        assert_eq!(malformed.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn admin_channel_changes_broadcast_live_and_archive_keeps_history() {
        let Some(state) = test_state().await else {
            return;
        };
        let (admin, admin_token) = member(&state, "chcrudadmin").await;
        let (member_id, member_token) = member(&state, "chcrudmember").await;
        state.store.set_admin_by_id(admin, true).await.unwrap();

        let app = Router::new()
            .route("/v1/admin/channels", get(list).post(create))
            .route("/v1/admin/channels/{id}", patch(rename))
            .route("/v1/admin/channels/{id}/archive", post(archive))
            .route("/v1/admin/channels/{id}/restore", post(restore))
            .route("/v1/text", get(crate::http::text::upgrade))
            .with_state(Arc::clone(&state));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut socket = ws_connect(addr, &member_token).await;
        wait_ws_event(&mut socket, |event| {
            matches!(event, TextEvent::Channels { .. })
        })
        .await;

        let client = reqwest::Client::new();
        let url = |path: &str| format!("http://{addr}{path}");

        let name = test_name("chcrud");
        let (status, body) = http_call(
            &client,
            reqwest::Method::POST,
            url("/v1/admin/channels"),
            &admin_token,
            Some(json(CreateChannelRequest {
                name: name.clone(),
                kind: ChannelKind::Text,
            })),
        )
        .await;
        assert_eq!(status, reqwest::StatusCode::CREATED, "{body}");
        let channel: Channel = serde_json::from_str(&body).unwrap();
        assert_eq!(channel.name, name);
        assert_eq!(channel.kind, ChannelKind::Text);
        assert!(!channel.archived);
        wait_ws_event(&mut socket, |event| {
            matches!(event, TextEvent::Channels { channels }
                if channels.iter().any(|item| item.id == channel.id
                    && item.name == name
                    && !item.archived))
        })
        .await;

        let message = state
            .store
            .send_text(
                admin,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "before archive".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(message.body, "before archive");

        let renamed = test_name("chrenamed");
        let (status, body) = http_call(
            &client,
            reqwest::Method::PATCH,
            url(&format!("/v1/admin/channels/{}", channel.id)),
            &admin_token,
            Some(json(RenameChannelRequest {
                name: renamed.clone(),
            })),
        )
        .await;
        assert_eq!(status, reqwest::StatusCode::OK, "{body}");
        let renamed_channel: Channel = serde_json::from_str(&body).unwrap();
        assert_eq!(renamed_channel.name, renamed);
        wait_ws_event(&mut socket, |event| {
            matches!(event, TextEvent::Channels { channels }
                if channels.iter().any(|item| item.id == channel.id
                    && item.name == renamed
                    && !item.archived))
        })
        .await;

        // Non-admins cannot mutate channels over the live router.
        let (status, _) = http_call(
            &client,
            reqwest::Method::POST,
            url("/v1/admin/channels"),
            &member_token,
            Some(json(CreateChannelRequest {
                name: test_name("chforbidden"),
                kind: ChannelKind::Text,
            })),
        )
        .await;
        assert_eq!(status, reqwest::StatusCode::FORBIDDEN);

        let (status, body) = http_call(
            &client,
            reqwest::Method::POST,
            url(&format!("/v1/admin/channels/{}/archive", channel.id)),
            &admin_token,
            None,
        )
        .await;
        assert_eq!(status, reqwest::StatusCode::OK, "{body}");
        let archived: Channel = serde_json::from_str(&body).unwrap();
        assert!(archived.archived);
        wait_ws_event(&mut socket, |event| {
            matches!(event, TextEvent::Channels { channels }
                if channels.iter().any(|item| item.id == channel.id && item.archived))
        })
        .await;

        // Admin listing includes archived channels alongside active ones.
        let (status, body) = http_call(
            &client,
            reqwest::Method::GET,
            url("/v1/admin/channels"),
            &admin_token,
            None,
        )
        .await;
        assert_eq!(status, reqwest::StatusCode::OK, "{body}");
        let all: Vec<Channel> = serde_json::from_str(&body).unwrap();
        assert!(
            all.iter()
                .any(|item| item.id == channel.id && item.archived)
        );

        // Archived text channels keep history readable and reject sends.
        let history = state
            .store
            .text_history(member_id, &channel.id, None, None)
            .await
            .unwrap();
        assert_eq!(history.messages.len(), 1);
        assert_eq!(history.messages[0].body, "before archive");
        let rejected = state
            .store
            .send_text(
                member_id,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "blocked".into(),
                None,
                &[],
                &[],
                None,
            )
            .await;
        assert!(matches!(
            rejected,
            Err(crate::store::TextError::Rejected(_))
        ));

        let (status, body) = http_call(
            &client,
            reqwest::Method::POST,
            url(&format!("/v1/admin/channels/{}/restore", channel.id)),
            &admin_token,
            None,
        )
        .await;
        assert_eq!(status, reqwest::StatusCode::OK, "{body}");
        let restored: Channel = serde_json::from_str(&body).unwrap();
        assert!(!restored.archived);
        wait_ws_event(&mut socket, |event| {
            matches!(event, TextEvent::Channels { channels }
                if channels.iter().any(|item| item.id == channel.id && !item.archived))
        })
        .await;

        let after = state
            .store
            .send_text(
                member_id,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "after restore".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(after.body, "after restore");

        // Voice channels follow the same create/archive/restore contract.
        let voice_name = test_name("chvoice");
        let (status, body) = http_call(
            &client,
            reqwest::Method::POST,
            url("/v1/admin/channels"),
            &admin_token,
            Some(json(CreateChannelRequest {
                name: voice_name.clone(),
                kind: ChannelKind::Voice,
            })),
        )
        .await;
        assert_eq!(status, reqwest::StatusCode::CREATED, "{body}");
        let voice: Channel = serde_json::from_str(&body).unwrap();
        assert_eq!(voice.kind, ChannelKind::Voice);
        let (status, body) = http_call(
            &client,
            reqwest::Method::POST,
            url(&format!("/v1/admin/channels/{}/archive", voice.id)),
            &admin_token,
            None,
        )
        .await;
        assert_eq!(status, reqwest::StatusCode::OK, "{body}");
        let voice_archived: Channel = serde_json::from_str(&body).unwrap();
        assert!(voice_archived.archived);
        let (status, body) = http_call(
            &client,
            reqwest::Method::POST,
            url(&format!("/v1/admin/channels/{}/restore", voice.id)),
            &admin_token,
            None,
        )
        .await;
        assert_eq!(status, reqwest::StatusCode::OK, "{body}");
        let voice_restored: Channel = serde_json::from_str(&body).unwrap();
        assert!(!voice_restored.archived);

        drop(socket);
        server.abort();
    }
}
