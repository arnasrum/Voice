mod text;
mod voice;

use std::{
    net::{IpAddr, SocketAddr},
    sync::Arc,
};

use anyhow::Context;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use caseless::Caseless;
use tokio::{net::TcpListener, sync::broadcast};
use unicode_normalization::UnicodeNormalization;
use voice_protocol::{ErrorResponse, Home, JoinRequest};

use crate::{
    name::{self, NameError},
    secret::{Digest, provided_digest},
    store::{DatabaseError, HomeContents, JoinError, MembershipAccess, Store},
};

const MAX_JOIN_BODY: usize = 4096;

struct AppState {
    store: Store,
    server_name: String,
    text: text::TextState,
    voice: Option<voice::VoiceState>,
}

pub(crate) struct MediaSettings {
    pub(crate) listen: SocketAddr,
    pub(crate) advertise: Option<IpAddr>,
}

impl AppState {
    fn home(&self, contents: HomeContents) -> Home {
        Home {
            server_name: self.server_name.clone(),
            membership: contents.membership,
            channels: contents.channels,
        }
    }
}

pub(crate) async fn serve(
    store: Store,
    listen: &str,
    server_name: String,
    retention_days: Option<i32>,
    media: anyhow::Result<MediaSettings>,
) -> anyhow::Result<()> {
    if let Some(days) = retention_days {
        store
            .prune_text(days)
            .await
            .context("Could not prune expired text at startup")?;
    }
    let updates = store
        .listen_text()
        .await
        .context("Could not listen for committed text")?;
    let (presence, _) = broadcast::channel(64);
    let voice = match async { voice::VoiceState::start(media?, presence.clone()).await }.await {
        Ok(state) => Some(state),
        Err(error) => {
            eprintln!("Voice media is unavailable: {error:#}");
            None
        }
    };
    let state = Arc::new(AppState {
        store,
        server_name,
        text: text::TextState::new(retention_days, presence),
        voice,
    });
    let app = Router::new()
        .route(
            "/v1/memberships",
            post(join).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route("/v1/home", get(home))
        .route("/v1/text", get(text::upgrade))
        .route("/v1/voice", get(voice::upgrade))
        .fallback(|| async { ApiError(StatusCode::NOT_FOUND, "This endpoint does not exist.") })
        .method_not_allowed_fallback(|| async {
            ApiError(
                StatusCode::METHOD_NOT_ALLOWED,
                "This method is not supported here.",
            )
        })
        .with_state(Arc::clone(&state));

    let listener = TcpListener::bind(listen)
        .await
        .with_context(|| format!("Could not listen on {listen} (VOICE_LISTEN)"))?;
    eprintln!("Listening on {}", listener.local_addr()?);
    let forwarding = tokio::spawn(text::forward_live(Arc::clone(&state), updates));
    let pruning = retention_days.map(|days| tokio::spawn(text::prune_periodically(state, days)));
    let result = axum::serve(listener, app)
        .await
        .context("HTTP server stopped");
    forwarding.abort();
    if let Some(task) = pruning {
        task.abort();
    }
    result
}

async fn join(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request: Result<Json<JoinRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(request) = request.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError(
                StatusCode::PAYLOAD_TOO_LARGE,
                "The join request is too large.",
            )
        } else {
            ApiError(
                StatusCode::BAD_REQUEST,
                "Send an invite code and display name as JSON.",
            )
        }
    })?;
    let display_name = name::normalize(&request.display_name).map_err(|error| match error {
        NameError::Length => ApiError(
            StatusCode::BAD_REQUEST,
            "Enter a display name between 1 and 64 characters.",
        ),
        NameError::Control => ApiError(
            StatusCode::BAD_REQUEST,
            "Display names cannot contain control characters.",
        ),
    })?;
    let invite_digest = provided_digest(request.invite.trim()).ok_or(ApiError::UNUSABLE_INVITE)?;
    let display_name_key: String = display_name.nfd().default_case_fold().nfc().collect();
    let token_digest = bearer_digest(&headers).ok_or(ApiError(
        StatusCode::BAD_REQUEST,
        "Provide the installation credential as a bearer token.",
    ))?;

    let contents = state
        .store
        .join(
            &invite_digest,
            &token_digest,
            display_name,
            &display_name_key,
        )
        .await
        .map_err(|error| match error {
            JoinError::InviteUnusable => ApiError::UNUSABLE_INVITE,
            JoinError::NameTaken => {
                ApiError(StatusCode::CONFLICT, "That display name is already in use.")
            }
            JoinError::Database(error) => ApiError::database("admit a membership", error),
        })?;
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(state.home(contents)),
    ))
}

async fn home(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    let digest = bearer_digest(&headers).ok_or(ApiError::UNAUTHORIZED)?;
    let contents = ApiError::require_membership(
        state
            .store
            .home(&digest)
            .await
            .map_err(|error| ApiError::database("load a membership", error))?,
    )?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(state.home(contents)),
    ))
}

fn bearer_digest(headers: &HeaderMap) -> Option<Digest> {
    let values = headers.get_all(header::AUTHORIZATION);
    let mut values = values.iter();
    let (scheme, credential) = values.next()?.to_str().ok()?.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") || values.next().is_some() {
        return None;
    }
    provided_digest(credential.trim_start_matches(' '))
}

struct ApiError(StatusCode, &'static str);

impl ApiError {
    const INTERNAL: Self = Self(
        StatusCode::INTERNAL_SERVER_ERROR,
        "The server could not complete the request.",
    );
    const UNUSABLE_INVITE: Self = Self(
        StatusCode::FORBIDDEN,
        "That invite is invalid, expired, revoked, or already used. Ask the host for a new invite.",
    );
    const UNAUTHORIZED: Self = Self(
        StatusCode::UNAUTHORIZED,
        "No active membership matches those credentials.",
    );

    fn require_membership<T>(access: MembershipAccess<T>) -> Result<T, Self> {
        match access {
            MembershipAccess::Active(member) => Ok(member),
            MembershipAccess::Unknown => Err(Self::UNAUTHORIZED),
            MembershipAccess::Removed => {
                Err(Self(StatusCode::GONE, "The host removed this membership."))
            }
        }
    }

    fn database(operation: &'static str, error: DatabaseError) -> Self {
        eprintln!("Could not {operation}: {error}");
        Self::INTERNAL
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut response = (
            self.0,
            [(header::CACHE_CONTROL, "no-store")],
            Json(ErrorResponse {
                message: self.1.to_owned(),
            }),
        )
            .into_response();
        if self.0 == StatusCode::UNAUTHORIZED {
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        response
    }
}
