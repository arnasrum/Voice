mod appearance;
mod attachments;
mod auth_limit;
mod channels;
mod emotes;
mod invites;
mod text;
mod voice;

pub(crate) use auth_limit::TrustedProxies;

use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, RwLock},
};

use anyhow::Context;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Extension, Request, State, rejection::JsonRejection},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
};
use caseless::Caseless;
use tokio::{net::TcpListener, sync::broadcast};
use unicode_normalization::UnicodeNormalization;
use voice_protocol::{
    AdminGrantRequest, AdminResetTokenRequest, AdminResetTokenResponse, CLIENT_VERSION_HEADER,
    ChangeDisplayNameRequest, Compatibility, CompatibilityAction, ErrorResponse, Home, JoinRequest,
    PROTOCOL_HEADER, ProtocolErrorResponse, ResetPasswordRequest, ServerVersion, SignInRequest,
    UpgradeRequest,
};

use crate::{
    name::{self, NameError},
    previews::PreviewConfig,
    secret::{Digest, Secret, provided_digest},
    store::{
        AdminOutcome, ChangeNameOutcome, DatabaseError, HomeContents, MembershipAccess,
        ResetOutcome, SignupError, Store, UpgradeOutcome,
    },
};

const MAX_JOIN_BODY: usize = 4096;
pub(crate) const MIN_UPLOAD_MAX_BYTES: u64 = 1024;
pub(crate) const MAX_UPLOAD_MAX_BYTES: u64 = 256 * 1024 * 1024;
pub(crate) const MAX_STORAGE_MAX_BYTES: u64 = 1024 * 1024 * 1024 * 1024;
pub(crate) const MIN_MESSAGE_MAX_BYTES: u64 = 256;
pub(crate) const MAX_MESSAGE_MAX_BYTES: u64 = 1024 * 1024;
pub(crate) const DEFAULT_MESSAGE_MAX_BYTES: u64 = 4096;

struct AppState {
    store: Store,
    server_name: String,
    text: text::TextState,
    voice: Option<voice::VoiceState>,
    attachments: RwLock<AttachmentLimits>,
    previews: PreviewConfig,
    hash_slots: Arc<tokio::sync::Semaphore>,
    dummy_hash: String,
}

#[derive(Clone, Copy)]
pub(crate) struct AttachmentLimits {
    pub(crate) upload_max_bytes: u64,
    pub(crate) storage_max_bytes: u64,
    pub(crate) message_max_bytes: u64,
}

impl Default for AttachmentLimits {
    fn default() -> Self {
        Self {
            upload_max_bytes: 100 * 1024 * 1024,
            storage_max_bytes: 1024 * 1024 * 1024,
            message_max_bytes: DEFAULT_MESSAGE_MAX_BYTES,
        }
    }
}

const UPLOAD_CONCURRENCY: usize = 4;
static UPLOAD_SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> =
    std::sync::LazyLock::new(|| tokio::sync::Semaphore::new(UPLOAD_CONCURRENCY));

/// Bounds concurrent upload buffering and image decoding across handlers.
async fn acquire_upload_slot() -> Result<tokio::sync::SemaphorePermit<'static>, ApiError> {
    UPLOAD_SLOTS.acquire().await.map_err(|_| ApiError::INTERNAL)
}

fn reject_oversized_content_length(
    headers: &HeaderMap,
    max_bytes: u64,
    message: &'static str,
) -> Result<(), ApiError> {
    let exceeds = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
        .is_some_and(|length| length > max_bytes);
    if exceeds {
        Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, message))
    } else {
        Ok(())
    }
}

async fn read_limited_body(
    body: axum::body::Body,
    max_bytes: u64,
    message: &'static str,
) -> Result<axum::body::Bytes, ApiError> {
    use futures_util::StreamExt as _;

    let mut stream = body.into_data_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|_| {
            ApiError(
                StatusCode::BAD_REQUEST,
                "Could not read the upload request body.",
            )
        })?;
        let next_len = (bytes.len() as u64).saturating_add(chunk.len() as u64);
        if next_len > max_bytes {
            return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, message));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes.into())
}

pub(crate) struct MediaSettings {
    pub(crate) listen: SocketAddr,
    pub(crate) advertise: Option<IpAddr>,
}

impl AppState {
    async fn home(&self, contents: HomeContents) -> Result<Home, DatabaseError> {
        let channel_summaries = match uuid::Uuid::parse_str(&contents.membership.id) {
            Ok(member_id) => self
                .store
                .channel_summaries(member_id, self.text.retention_days())
                .await?
                .unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        Ok(Home {
            server_name: self.server_name.clone(),
            membership: contents.membership,
            members: contents.members,
            channels: contents.channels,
            server_icon: contents.server_icon,
            theme: contents.theme,
            upload_max_bytes: self.attachments.read().unwrap().upload_max_bytes,
            message_max_bytes: self.attachments.read().unwrap().message_max_bytes,
            emotes: contents.emotes,
            channel_summaries,
        })
    }
}

fn app_router(state: Arc<AppState>, trusted_proxies: TrustedProxies) -> Router {
    app_router_with_gate(state, Arc::new(auth_limit::AuthGate::new(trusted_proxies)))
}

fn app_router_with_gate(state: Arc<AppState>, auth_gate: Arc<auth_limit::AuthGate>) -> Router {
    let password_routes = Router::new()
        .route(
            "/v1/signup",
            post(signup).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route(
            "/v1/signin",
            post(signin).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route(
            "/v1/account/upgrade",
            post(upgrade_account).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route(
            "/v1/password-reset",
            post(reset_password).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .layer(middleware::from_fn_with_state(
            auth_gate,
            auth_limit::rate_limit,
        ));
    Router::new()
        .merge(password_routes)
        .route(
            "/v1/account/display-name",
            patch(change_display_name).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route("/v1/membership", delete(leave_membership))
        .route("/v1/admin/members", get(admin_members))
        .route(
            "/v1/admin/reset-token",
            post(admin_reset_token).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route(
            "/v1/admin/members/{id}/admin",
            post(admin_set).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route("/v1/admin/members/{id}", delete(admin_remove))
        .route(
            "/v1/admin/invites",
            post(invites::create).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route(
            "/v1/admin/channels",
            get(channels::list)
                .post(channels::create)
                .layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route(
            "/v1/admin/channels/{id}",
            patch(channels::rename).layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route("/v1/admin/channels/{id}/archive", post(channels::archive))
        .route("/v1/admin/channels/{id}/restore", post(channels::restore))
        .route(
            "/v1/avatar",
            put(appearance::put_avatar)
                .delete(appearance::delete_avatar)
                .layer(DefaultBodyLimit::max(appearance::MAX_IMAGE_BYTES + 4096)),
        )
        .route("/v1/server-icon", get(appearance::get_server_icon))
        .route("/v1/members/{id}/avatar", get(appearance::get_avatar))
        .route(
            "/v1/admin/server-icon",
            put(appearance::put_server_icon)
                .delete(appearance::delete_server_icon)
                .layer(DefaultBodyLimit::max(appearance::MAX_IMAGE_BYTES + 4096)),
        )
        .route(
            "/v1/admin/server-theme",
            put(appearance::put_server_theme)
                .delete(appearance::delete_server_theme)
                .layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route(
            "/v1/admin/attachment-limits",
            get(attachments::get_attachment_limits)
                .put(attachments::put_attachment_limits)
                .layer(DefaultBodyLimit::max(MAX_JOIN_BODY)),
        )
        .route(
            "/v1/admin/emotes",
            post(emotes::add_emote).layer(DefaultBodyLimit::max(emotes::MAX_EMOTE_BYTES + 4096)),
        )
        .route("/v1/admin/emotes/{id}", delete(emotes::delete_emote))
        .route("/v1/emotes/{id}", get(emotes::get_emote))
        .route("/healthz", get(health))
        .route("/v1/version", get(version))
        .route("/v1/home", get(home))
        .route(
            "/v1/channels/{id}/attachments",
            post(attachments::upload_channel),
        )
        .route(
            "/v1/direct/{id}/attachments",
            post(attachments::upload_direct),
        )
        .route("/v1/attachments/{id}", get(attachments::get_attachment))
        .route("/v1/text", get(text::upgrade))
        .route("/v1/voice", get(voice::upgrade))
        .fallback(|| async { ApiError(StatusCode::NOT_FOUND, "This endpoint does not exist.") })
        .method_not_allowed_fallback(|| async {
            ApiError(
                StatusCode::METHOD_NOT_ALLOWED,
                "This method is not supported here.",
            )
        })
        .with_state(state)
        .layer(middleware::from_fn(protocol_gate))
}

pub(crate) async fn serve(
    store: Store,
    listen: &str,
    server_name: String,
    retention_days: Option<i32>,
    attachment_limits: AttachmentLimits,
    link_previews: bool,
    trusted_proxies: TrustedProxies,
    media: anyhow::Result<MediaSettings>,
) -> anyhow::Result<()> {
    if let Some(days) = retention_days {
        store
            .prune_text(days)
            .await
            .context("Could not prune expired text at startup")?;
    }
    store
        .prune_expired_attachment_drafts()
        .await
        .context("Could not prune expired attachment drafts at startup")?;
    let persisted_limits = store
        .attachment_settings()
        .await
        .context("Could not load stored attachment limits")?;
    let attachment_limits = persisted_limits
        .map(|settings| AttachmentLimits {
            upload_max_bytes: settings.upload_max_bytes,
            storage_max_bytes: settings.storage_max_bytes,
            message_max_bytes: settings.message_max_bytes,
        })
        .unwrap_or(attachment_limits);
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
        attachments: RwLock::new(attachment_limits),
        previews: PreviewConfig::network(link_previews),
        hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        dummy_hash: hash_password("voice-dummy-password-for-timing")
            .map_err(|_| anyhow::anyhow!("Could not initialize password verifier"))?,
    });
    let app = app_router(Arc::clone(&state), trusted_proxies);

    let listener = TcpListener::bind(listen)
        .await
        .with_context(|| format!("Could not listen on {listen} (VOICE_LISTEN)"))?;
    eprintln!("Listening on {}", listener.local_addr()?);
    let forwarding = tokio::spawn(text::forward_live(Arc::clone(&state), updates));
    let pruning =
        retention_days.map(|days| tokio::spawn(text::prune_periodically(Arc::clone(&state), days)));
    let attachment_cleanup = tokio::spawn(attachments::prune_periodically(Arc::clone(&state)));
    let typing_expiry = tokio::spawn(text::expire_typing_periodically(Arc::clone(&state)));
    let result = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .context("HTTP server stopped");
    forwarding.abort();
    attachment_cleanup.abort();
    typing_expiry.abort();
    if let Some(task) = pruning {
        task.abort();
    }
    result
}

// Unauthenticated liveness endpoint for container and updater health checks.
async fn health() -> &'static str {
    "ok"
}

async fn version() -> Json<ServerVersion> {
    Json(ServerVersion::current())
}

async fn protocol_gate(request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if path == "/healthz" || path == "/v1/version" {
        return next.run(request).await;
    }
    if let Some(response) = protocol_error(request.headers()) {
        return response;
    }
    next.run(request).await
}

pub(super) fn protocol_error(headers: &HeaderMap) -> Option<Response> {
    let info = ServerVersion::current();
    let client_version = headers
        .get(CLIENT_VERSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let protocol = headers
        .get(PROTOCOL_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::trim)
        .and_then(|value| value.parse::<u32>().ok());
    let (message, action) = match protocol {
        Some(protocol) => match info.compatibility(protocol, client_version.as_deref()) {
            Compatibility::Compatible => return None,
            Compatibility::ClientUpdateRequired(message) => {
                (message, Some(CompatibilityAction::UpdateClient))
            }
            Compatibility::ServerUpdateRequired(message) => {
                (message, Some(CompatibilityAction::UpdateServer))
            }
        },
        None => (
            format!(
                "This server is Voice {} (protocol {}) and requires Voice {} or newer (protocol {}+). This client did not send a supported protocol version. Update Voice before continuing.",
                info.server_version,
                info.protocol_version,
                info.minimum_client_version,
                info.minimum_client_protocol,
            ),
            Some(CompatibilityAction::UpdateClient),
        ),
    };
    let body = ProtocolErrorResponse {
        message,
        server_version: info.server_version,
        protocol_version: info.protocol_version,
        minimum_client_protocol: info.minimum_client_protocol,
        minimum_client_version: info.minimum_client_version,
        client_version,
        client_protocol: protocol,
        build: info.build,
        action,
    };
    Some(
        (
            StatusCode::UPGRADE_REQUIRED,
            [(header::CACHE_CONTROL, "no-store")],
            Json(body),
        )
            .into_response(),
    )
}

async fn signup(
    State(state): State<Arc<AppState>>,
    Extension(gate): Extension<Arc<auth_limit::AuthGate>>,
    headers: HeaderMap,
    request: Result<Json<JoinRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(request) = request.map_err(|rejection| {
        if rejection.status() == StatusCode::PAYLOAD_TOO_LARGE {
            ApiError(
                StatusCode::PAYLOAD_TOO_LARGE,
                "The signup request is too large.",
            )
        } else {
            ApiError(
                StatusCode::BAD_REQUEST,
                "Send an invite code, username, password, and display name as JSON.",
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
    let username = request.username.trim();
    if !valid_username(username) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Use a username of 3 to 32 characters: letters, numbers, dots, hyphens, or underscores.",
        ));
    }
    if !valid_password(&request.password) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Use a password between 8 and 128 characters.",
        ));
    }
    let invite_digest = provided_digest(request.invite.trim()).ok_or(ApiError::UNUSABLE_INVITE)?;
    let display_name_key: String = display_name.nfd().default_case_fold().nfc().collect();
    let username_key: String = username.nfd().default_case_fold().nfc().collect();
    let token_digest = bearer_digest(&headers).ok_or(ApiError(
        StatusCode::BAD_REQUEST,
        "Provide the installation credential as a bearer token.",
    ))?;
    if !state
        .store
        .invite_usable(&invite_digest)
        .await
        .map_err(|error| ApiError::database("check an invite", error))?
    {
        return Err(ApiError::UNUSABLE_INVITE);
    }
    let _permit = state
        .hash_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| ApiError::INTERNAL)?;
    let password = request.password.clone();
    let password_hash = tokio::task::spawn_blocking(move || hash_password(&password)).await;
    let password_hash = password_hash.map_err(|_| ApiError::INTERNAL)??;

    let contents = state
        .store
        .signup(
            &invite_digest,
            &token_digest,
            display_name,
            &display_name_key,
            username.to_owned(),
            &username_key,
            password_hash,
        )
        .await
        .map_err(|error| match error {
            SignupError::InviteUnusable => ApiError::UNUSABLE_INVITE,
            SignupError::NameTaken => {
                ApiError(StatusCode::CONFLICT, "That display name is already in use.")
            }
            SignupError::UsernameTaken => {
                ApiError(StatusCode::CONFLICT, "That username is already taken.")
            }
            SignupError::TokenInUse => ApiError(
                StatusCode::CONFLICT,
                "This credential is already registered to another account.",
            ),
            SignupError::Database(error) => ApiError::database("create an account", error),
        })?;
    gate.clear_account(&username_key);
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            state
                .home(contents)
                .await
                .map_err(|error| ApiError::database("load home", error))?,
        ),
    ))
}

fn valid_username(username: &str) -> bool {
    (3..=32).contains(&username.chars().count())
        && username.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '_' | '.' | '-')
        })
}

fn valid_password(password: &str) -> bool {
    (8..=128).contains(&password.chars().count())
}

fn hash_password(password: &str) -> Result<String, ApiError> {
    use argon2::{
        Argon2,
        password_hash::{PasswordHasher, SaltString},
    };
    let mut salt = [0_u8; 16];
    getrandom::fill(&mut salt).map_err(|_| ApiError::INTERNAL)?;
    let salt = SaltString::encode_b64(&salt).map_err(|_| ApiError::INTERNAL)?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|_| ApiError::INTERNAL)
}

async fn signin(
    State(state): State<Arc<AppState>>,
    Extension(gate): Extension<Arc<auth_limit::AuthGate>>,
    headers: HeaderMap,
    request: Result<Json<SignInRequest>, JsonRejection>,
) -> Result<Response, ApiError> {
    const INVALID: ApiError = ApiError(StatusCode::UNAUTHORIZED, "Invalid username or password.");
    let Ok(Json(request)) = request else {
        return Err(INVALID);
    };
    let username_key: String = request
        .username
        .trim()
        .nfd()
        .default_case_fold()
        .nfc()
        .collect();
    if let Err(retry_after) = gate.begin_account_attempt(&username_key) {
        return Ok(auth_limit::too_many_attempts(retry_after));
    }
    let account = state
        .store
        .password_account(&username_key)
        .await
        .map_err(|error| ApiError::database("look up an account", error))?;
    let (membership_id, stored_hash, removed) = match account {
        Some((id, hash, removed)) => (id, hash, removed),
        None => (uuid::Uuid::nil(), None, true),
    };
    let _permit = state
        .hash_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| ApiError::INTERNAL)?;
    let verify_hash = stored_hash
        .clone()
        .filter(|_| !removed)
        .unwrap_or_else(|| state.dummy_hash.clone());
    let password = request.password.clone();
    let valid = tokio::task::spawn_blocking(move || verify_password(&password, &verify_hash))
        .await
        .map_err(|_| ApiError::INTERNAL)?;
    if !valid || removed || stored_hash.is_none() {
        return Err(INVALID);
    }
    let token_digest = bearer_digest(&headers).ok_or(INVALID)?;
    let bound = state
        .store
        .create_session(&token_digest, membership_id, stored_hash.as_deref())
        .await
        .map_err(|error| ApiError::database("create a session", error))?;
    if !bound {
        return Err(INVALID);
    }
    gate.clear_account(&username_key);
    let contents = state
        .store
        .home(&token_digest)
        .await
        .map_err(|error| ApiError::database("load home", error))?;
    let contents = ApiError::require_membership(contents).map_err(|_| INVALID)?;
    Ok(Json(
        state
            .home(contents)
            .await
            .map_err(|error| ApiError::database("load home", error))?,
    )
    .into_response())
}

fn verify_password(password: &str, hash: &str) -> bool {
    use argon2::{Argon2, PasswordVerifier, password_hash::PasswordHash};
    let Ok(parsed) = PasswordHash::new(hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

async fn upgrade_account(
    State(state): State<Arc<AppState>>,
    Extension(gate): Extension<Arc<auth_limit::AuthGate>>,
    headers: HeaderMap,
    request: Result<Json<UpgradeRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(request) = request.map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "Send a username and password as JSON.",
        )
    })?;
    let digest = bearer_digest(&headers).ok_or(ApiError::UNAUTHORIZED)?;
    let (membership_id, _) = ApiError::require_membership(
        state
            .store
            .authenticate(&digest)
            .await
            .map_err(|error| ApiError::database("load a membership", error))?,
    )?;
    let username = request.username.trim();
    if !valid_username(username) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Use a username of 3 to 32 characters: letters, numbers, dots, hyphens, or underscores.",
        ));
    }
    if !valid_password(&request.password) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Use a password between 8 and 128 characters.",
        ));
    }
    let username_key: String = username.nfd().default_case_fold().nfc().collect();
    if state
        .store
        .username_taken(&username_key, Some(membership_id))
        .await
        .map_err(|error| ApiError::database("check a username", error))?
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "That username is already taken.",
        ));
    }
    let _permit = state
        .hash_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| ApiError::INTERNAL)?;
    let password = request.password.clone();
    let password_hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|_| ApiError::INTERNAL)??;
    match state
        .store
        .upgrade_account(
            membership_id,
            username.to_owned(),
            &username_key,
            password_hash,
        )
        .await
        .map_err(|error| ApiError::database("upgrade an account", error))?
    {
        UpgradeOutcome::Upgraded(_) => {}
        UpgradeOutcome::UsernameTaken => {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "That username is already taken.",
            ));
        }
        UpgradeOutcome::AlreadyUpgraded => {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "This membership already has a username. Sign in with it instead.",
            ));
        }
        UpgradeOutcome::Removed => {
            return Err(ApiError(
                StatusCode::GONE,
                "The host removed this membership.",
            ));
        }
    }
    gate.clear_account(&username_key);
    let contents = ApiError::require_membership(
        state
            .store
            .home(&digest)
            .await
            .map_err(|error| ApiError::database("load home", error))?,
    )?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            state
                .home(contents)
                .await
                .map_err(|error| ApiError::database("load home", error))?,
        ),
    ))
}

async fn change_display_name(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request: Result<Json<ChangeDisplayNameRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    let Json(request) =
        request.map_err(|_| ApiError(StatusCode::BAD_REQUEST, "Send a display name as JSON."))?;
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
    let digest = bearer_digest(&headers).ok_or(ApiError::UNAUTHORIZED)?;
    let (membership_id, _) = ApiError::require_membership(
        state
            .store
            .authenticate(&digest)
            .await
            .map_err(|error| ApiError::database("load a membership", error))?,
    )?;
    let display_name_key: String = display_name.nfd().default_case_fold().nfc().collect();
    let display_name_for_voice = display_name.clone();
    match state
        .store
        .change_display_name(membership_id, display_name, &display_name_key)
        .await
        .map_err(|error| ApiError::database("change a display name", error))?
    {
        ChangeNameOutcome::Renamed => {}
        ChangeNameOutcome::NameTaken => {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "That display name is already in use.",
            ));
        }
        ChangeNameOutcome::Removed => {
            return Err(ApiError(
                StatusCode::GONE,
                "The host removed this membership.",
            ));
        }
    }
    if let Some(voice) = &state.voice {
        voice.rooms.rename(membership_id, &display_name_for_voice);
    }
    let contents = ApiError::require_membership(
        state
            .store
            .home(&digest)
            .await
            .map_err(|error| ApiError::database("load home", error))?,
    )?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(
            state
                .home(contents)
                .await
                .map_err(|error| ApiError::database("load home", error))?,
        ),
    ))
}

async fn leave_membership(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let digest = bearer_digest(&headers).ok_or(ApiError::UNAUTHORIZED)?;
    let (membership_id, _) = ApiError::require_membership(
        state
            .store
            .authenticate(&digest)
            .await
            .map_err(|error| ApiError::database("load a membership", error))?,
    )?;
    if state
        .store
        .remove_member(membership_id)
        .await
        .map_err(|error| ApiError::database("remove a membership", error))?
    {
        if let Some(voice) = &state.voice {
            voice.rooms.revoke_member(membership_id);
        }
        state.text.clear_member_typing(membership_id);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn reset_password(
    State(state): State<Arc<AppState>>,
    Extension(gate): Extension<Arc<auth_limit::AuthGate>>,
    headers: HeaderMap,
    request: Result<Json<ResetPasswordRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    const INVALID: ApiError = ApiError(
        StatusCode::UNAUTHORIZED,
        "Invalid username, reset token, or password.",
    );
    let Ok(Json(request)) = request else {
        return Err(INVALID);
    };
    let Some(session_token) = bearer_digest(&headers) else {
        return Err(INVALID);
    };
    let Some(reset_digest) = provided_digest(request.reset_token.trim()) else {
        return Err(INVALID);
    };
    if !valid_password(&request.password) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Use a password between 8 and 128 characters.",
        ));
    }
    let username_key: String = request
        .username
        .trim()
        .nfd()
        .default_case_fold()
        .nfc()
        .collect();
    let eligible = state
        .store
        .password_reset_account(&username_key, &reset_digest)
        .await
        .map_err(|error| ApiError::database("look up a reset token", error))?;
    if eligible.is_none() {
        return Err(INVALID);
    }
    let _permit = state
        .hash_slots
        .clone()
        .acquire_owned()
        .await
        .map_err(|_| ApiError::INTERNAL)?;
    let password = request.password.clone();
    let password_hash = tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|_| ApiError::INTERNAL)??;
    match state
        .store
        .reset_password(&username_key, &reset_digest, password_hash, &session_token)
        .await
        .map_err(|error| ApiError::database("reset a password", error))?
    {
        ResetOutcome::Reset(contents) => {
            gate.clear_account(&username_key);
            Ok(Json(
                state
                    .home(contents)
                    .await
                    .map_err(|error| ApiError::database("load home", error))?,
            ))
        }
        ResetOutcome::Invalid => Err(INVALID),
    }
}

async fn require_admin(state: &AppState, headers: &HeaderMap) -> Result<uuid::Uuid, ApiError> {
    let digest = bearer_digest(headers).ok_or(ApiError::UNAUTHORIZED)?;
    let (membership_id, _) = ApiError::require_membership(
        state
            .store
            .authenticate(&digest)
            .await
            .map_err(|error| ApiError::database("authorize admin access", error))?,
    )?;
    if !state
        .store
        .require_admin(membership_id)
        .await
        .map_err(|error| ApiError::database("check administrator access", error))?
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Administrator access is required.",
        ));
    }
    Ok(membership_id)
}

async fn admin_members(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, ApiError> {
    require_admin(&state, &headers).await?;
    let members = state
        .store
        .list_members()
        .await
        .map_err(|error| ApiError::database("list memberships", error))?;
    Ok(Json(members))
}

async fn admin_reset_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request: Result<Json<AdminResetTokenRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin(&state, &headers).await?;
    let Json(request) =
        request.map_err(|_| ApiError(StatusCode::BAD_REQUEST, "Send a membership ID as JSON."))?;
    let membership_id = uuid::Uuid::parse_str(&request.membership_id)
        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "Invalid membership ID."))?;
    let secret = Secret::generate().map_err(|_| ApiError::INTERNAL)?;
    if !state
        .store
        .issue_password_reset(membership_id, &secret.digest, 1)
        .await
        .map_err(|error| ApiError::database("create a reset token", error))?
    {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "No active account has that membership.",
        ));
    }
    Ok(Json(AdminResetTokenResponse {
        token: secret.value,
        expires_in_hours: 1,
    }))
}

async fn admin_set(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<uuid::Uuid>,
    request: Result<Json<AdminGrantRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin(&state, &headers).await?;
    let Json(request) = request
        .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "Send an is_admin value as JSON."))?;
    match state
        .store
        .set_admin_by_id(id, request.is_admin)
        .await
        .map_err(|error| ApiError::database("change administrator access", error))?
    {
        AdminOutcome::Done => Ok(Json(request)),
        AdminOutcome::Removed | AdminOutcome::UnknownAccount => Err(ApiError(
            StatusCode::NOT_FOUND,
            "No active membership has that ID.",
        )),
        AdminOutcome::NotAnAccount => Err(ApiError(
            StatusCode::CONFLICT,
            "That membership has no account username yet.",
        )),
        AdminOutcome::NotAdmin => Err(ApiError(
            StatusCode::CONFLICT,
            "That account is not an administrator.",
        )),
    }
}

async fn admin_remove(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::extract::Path(id): axum::extract::Path<uuid::Uuid>,
) -> Result<StatusCode, ApiError> {
    require_admin(&state, &headers).await?;
    if !state
        .store
        .remove_member(id)
        .await
        .map_err(|error| ApiError::database("remove a membership", error))?
    {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "No active membership has that ID.",
        ));
    }
    if let Some(voice) = &state.voice {
        voice.rooms.revoke_member(id);
    }
    state.text.clear_member_typing(id);
    Ok(StatusCode::NO_CONTENT)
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
        Json(
            state
                .home(contents)
                .await
                .map_err(|error| ApiError::database("load home", error))?,
        ),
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

#[derive(Debug)]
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

#[cfg(test)]
mod tests {
    use super::{change_display_name, hash_password, valid_password, valid_username};

    #[test]
    fn usernames_follow_the_signup_rules() {
        assert!(valid_username("isha"));
        assert!(valid_username("a.b-c_d"));
        assert!(!valid_username("ab"));
        assert!(!valid_username("has space"));
        assert!(!valid_username("bad!name"));
        assert!(!valid_username(&"x".repeat(33)));
    }

    #[test]
    fn passwords_need_eight_characters() {
        assert!(!valid_password("short"));
        assert!(valid_password("12345678"));
        assert!(!valid_password(&"x".repeat(129)));
    }

    #[test]
    fn password_hashes_are_argon2_and_salted() {
        let first = hash_password("correct horse battery staple")
            .ok()
            .expect("password hashes");
        let second = hash_password("correct horse battery staple")
            .ok()
            .expect("password hashes");
        assert!(first.starts_with("$argon2id$"));
        assert_ne!(first, second);
    }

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
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!("{tag}{}", (nanos + u128::from(sequence)) % 1_000_000)
    }

    fn test_bearer(token: &str) -> axum::http::HeaderMap {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
        headers
    }

    fn test_key(value: &str) -> String {
        use caseless::Caseless;
        use unicode_normalization::UnicodeNormalization;
        value.nfd().default_case_fold().nfc().collect()
    }

    #[tokio::test]
    async fn leave_membership_removes_only_the_caller_and_invalidates_sessions() {
        use std::sync::Arc;

        use axum::{
            extract::State,
            http::{HeaderMap, StatusCode},
        };
        use tokio::sync::broadcast;

        use crate::{
            http::{AppState, hash_password, leave_membership, text::TextState},
            secret::provided_digest,
            store::{MembershipAccess, Store},
        };

        let Some(url) = std::env::var("DATABASE_URL").ok() else {
            return;
        };
        let Some(store) = Store::connect(&url).await.ok() else {
            return;
        };
        let state = Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::disabled(),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        });
        async fn signup_member(state: &Arc<AppState>, tag: &str) -> (uuid::Uuid, String) {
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

        let (alice, alice_token) = signup_member(&state, "leave-alice").await;
        let (bob, bob_token) = signup_member(&state, "leave-bob").await;
        let second_token = test_code();
        assert!(
            state
                .store
                .create_session(&provided_digest(&second_token).unwrap(), alice, None)
                .await
                .unwrap()
        );

        let anonymous = leave_membership(State(Arc::clone(&state)), HeaderMap::new())
            .await
            .expect_err("anonymous leave is rejected");
        assert_eq!(anonymous.0, StatusCode::UNAUTHORIZED);

        let left = leave_membership(State(Arc::clone(&state)), test_bearer(&alice_token))
            .await
            .expect("alice can leave");
        assert_eq!(left, StatusCode::NO_CONTENT);
        for token in [&alice_token, &second_token] {
            assert!(matches!(
                state
                    .store
                    .home(&provided_digest(token).unwrap())
                    .await
                    .unwrap(),
                MembershipAccess::Removed
            ));
        }
        assert!(matches!(
            state.store.home(&provided_digest(&bob_token).unwrap()).await.unwrap(),
            MembershipAccess::Active(contents) if contents.membership.id == bob.to_string()
        ));
        assert_eq!(
            leave_membership(State(Arc::clone(&state)), test_bearer(&alice_token))
                .await
                .expect_err("removed member cannot leave twice")
                .0,
            StatusCode::GONE
        );
    }

    #[tokio::test]
    async fn display_name_handler_validates_conflicts_and_auth() {
        use std::sync::Arc;

        use axum::{Json, extract::State, http::StatusCode, response::IntoResponse};
        use tokio::sync::broadcast;

        use crate::{
            http::{AppState, hash_password, text::TextState},
            secret::provided_digest,
            store::Store,
        };
        use voice_protocol::{ChangeDisplayNameRequest, Home};

        let Some(url) = std::env::var("DATABASE_URL").ok() else {
            return;
        };
        let Some(store) = Store::connect(&url).await.ok() else {
            return;
        };
        let state = Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::disabled(),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        });

        async fn signup_member(
            state: &Arc<AppState>,
            tag: &str,
            display: String,
        ) -> (uuid::Uuid, String) {
            let invite = test_code();
            let token = test_code();
            let username = test_name(tag);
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

        let alice_name = test_name("Alice");
        let bob_name = test_name("Bob");
        let (alice, alice_token) = signup_member(&state, "alice", alice_name.clone()).await;
        let (bob, bob_token) = signup_member(&state, "bob", bob_name.clone()).await;

        let call = |token: Option<String>, display: &str| {
            let state = Arc::clone(&state);
            let headers = token.as_deref().map(test_bearer).unwrap_or_default();
            let request = ChangeDisplayNameRequest {
                display_name: display.to_owned(),
            };
            async move { change_display_name(State(state), headers, Ok(Json(request))).await }
        };

        // Validation errors are field-level 400s.
        assert_eq!(
            call(Some(alice_token.clone()), "   ")
                .await
                .err()
                .expect("rejected")
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(Some(alice_token.clone()), &"x".repeat(65))
                .await
                .err()
                .expect("rejected")
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            call(Some(alice_token.clone()), "bad\u{7}name")
                .await
                .err()
                .expect("rejected")
                .0,
            StatusCode::BAD_REQUEST
        );
        // Anonymous requests are rejected.
        assert_eq!(
            call(None, &test_name("Anon"))
                .await
                .err()
                .expect("rejected")
                .0,
            StatusCode::UNAUTHORIZED
        );
        // Another active member's name conflicts (case-insensitively).
        assert_eq!(
            call(Some(alice_token.clone()), &bob_name.to_uppercase())
                .await
                .err()
                .expect("rejected")
                .0,
            StatusCode::CONFLICT
        );
        // The member's own normalized name is a successful no-op rename.
        let unchanged = call(Some(alice_token.clone()), &format!("  {alice_name}  "))
            .await
            .unwrap()
            .into_response();
        assert_eq!(unchanged.status(), StatusCode::OK);

        // A fresh name succeeds and is returned in the home payload.
        let renamed = test_name("Renamed");
        let response = call(Some(alice_token.clone()), &renamed)
            .await
            .unwrap()
            .into_response();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let home: Home = serde_json::from_slice(&body).unwrap();
        assert_eq!(home.membership.id, alice.to_string());
        assert_eq!(home.membership.display_name, renamed);

        // Removed members are rejected and cannot rename.
        assert!(state.store.remove_member(bob).await.unwrap());
        assert_eq!(
            call(Some(bob_token), &test_name("Gone"))
                .await
                .err()
                .expect("rejected")
                .0,
            StatusCode::GONE
        );
        let _ = (alice, bob);
    }

    #[tokio::test]
    async fn home_payload_exposes_caller_read_counts_and_positions() {
        use std::sync::Arc;

        use axum::{extract::State, http::StatusCode, response::IntoResponse};
        use tokio::sync::broadcast;

        use crate::{
            http::{AppState, hash_password, text::TextState},
            secret::provided_digest,
            store::Store,
        };
        use voice_protocol::{ChannelKind, Home};

        let Some(url) = std::env::var("DATABASE_URL").ok() else {
            return;
        };
        let Some(store) = Store::connect(&url).await.ok() else {
            return;
        };
        let state = Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, broadcast::channel(64).0),
            voice: None,
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
            previews: crate::previews::PreviewConfig::disabled(),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        });

        async fn signup_member(state: &Arc<AppState>, tag: &str) -> (uuid::Uuid, String) {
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

        let (alice, alice_token) = signup_member(&state, "homealice").await;
        let (bob, bob_token) = signup_member(&state, "homebob").await;
        let channel = state
            .store
            .create_channel(&test_name("home"), ChannelKind::Text)
            .await
            .unwrap();
        let first = state
            .store
            .send_text(
                bob,
                &channel.id,
                &uuid::Uuid::new_v4().to_string(),
                "ping".into(),
                None,
                &[alice.to_string()],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        let _second = state
            .store
            .send_text(
                bob,
                &channel.id,
                &uuid::Uuid::new_v4().to_string(),
                "again".into(),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();

        let fetch_home = |token: String| {
            let state = Arc::clone(&state);
            async move {
                let response = super::home(State(state), test_bearer(&token))
                    .await
                    .unwrap()
                    .into_response();
                assert_eq!(response.status(), StatusCode::OK);
                let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap();
                serde_json::from_slice::<Home>(&body).unwrap()
            }
        };
        let alice_home = fetch_home(alice_token.clone()).await;
        let summary = alice_home
            .channel_summaries
            .iter()
            .find(|summary| summary.channel_id == channel.id)
            .expect("channel summary in Home");
        assert_eq!(summary.last_read_message_id, None);
        assert_eq!(summary.unread_count, 2);
        assert_eq!(summary.mention_count, 1);

        let bob_home = fetch_home(bob_token.clone()).await;
        let bob_summary = bob_home
            .channel_summaries
            .iter()
            .find(|summary| summary.channel_id == channel.id)
            .unwrap();
        assert_eq!(bob_summary.unread_count, 0, "own messages are excluded");
        assert_eq!(bob_summary.mention_count, 0);

        state
            .store
            .mark_channel_read(alice, &channel.id, Some(first.id), None)
            .await
            .unwrap();
        let updated = fetch_home(alice_token).await;
        let summary = updated
            .channel_summaries
            .iter()
            .find(|summary| summary.channel_id == channel.id)
            .unwrap();
        assert_eq!(summary.last_read_message_id, Some(first.id));
        assert_eq!(summary.unread_count, 1);
        assert_eq!(summary.mention_count, 0);
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use axum::body::to_bytes;

    fn headers(protocol: Option<&str>, version: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(protocol) = protocol {
            headers.insert(
                axum::http::header::HeaderName::from_static(PROTOCOL_HEADER),
                protocol.parse().unwrap(),
            );
        }
        if let Some(version) = version {
            headers.insert(
                axum::http::header::HeaderName::from_static(CLIENT_VERSION_HEADER),
                version.parse().unwrap(),
            );
        }
        headers
    }

    #[tokio::test]
    async fn version_and_health_payloads_are_public_and_minimal() {
        let Json(info) = version().await;
        assert_eq!(info.server_version, voice_protocol::APP_VERSION);
        assert_eq!(info.protocol_version, voice_protocol::PROTOCOL_VERSION);
        assert_eq!(
            info.minimum_client_protocol,
            voice_protocol::MINIMUM_CLIENT_PROTOCOL_VERSION
        );
        assert_eq!(info.minimum_client_version, voice_protocol::APP_VERSION);
        assert_eq!(health().await, "ok");
    }

    #[tokio::test]
    async fn protocol_gate_accepts_supported_headers_and_rejects_older_clients() {
        assert!(protocol_error(&headers(Some("1"), Some(voice_protocol::APP_VERSION))).is_none());

        let rejected = protocol_error(&headers(Some("0"), Some("0.6.0")))
            .expect("old protocol must be rejected");
        assert_eq!(rejected.status(), StatusCode::UPGRADE_REQUIRED);
        let body = to_bytes(rejected.into_body(), usize::MAX).await.unwrap();
        let error: ProtocolErrorResponse = serde_json::from_slice(&body).unwrap();
        assert!(error.message.contains(voice_protocol::APP_VERSION));
        assert!(error.message.contains("protocol 0"));
        assert!(error.message.contains("Update Voice"));
        assert_eq!(error.server_version, voice_protocol::APP_VERSION);
        assert_eq!(error.client_version.as_deref(), Some("0.6.0"));
        assert_eq!(error.client_protocol, Some(0));
        assert_eq!(error.action, Some(CompatibilityAction::UpdateClient));
    }

    #[tokio::test]
    async fn protocol_gate_rejects_missing_headers_with_update_instruction() {
        let rejected = protocol_error(&headers(None, None)).expect("missing headers rejected");
        assert_eq!(rejected.status(), StatusCode::UPGRADE_REQUIRED);
        let body = to_bytes(rejected.into_body(), usize::MAX).await.unwrap();
        let error: ProtocolErrorResponse = serde_json::from_slice(&body).unwrap();
        assert!(error.message.contains("Update Voice"));
        assert!(error.client_protocol.is_none());
        assert!(error.client_version.is_none());
        let rejected =
            protocol_error(&headers(Some("2"), Some(voice_protocol::APP_VERSION))).unwrap();
        let body = to_bytes(rejected.into_body(), usize::MAX).await.unwrap();
        let error: ProtocolErrorResponse = serde_json::from_slice(&body).unwrap();
        assert_eq!(error.action, Some(CompatibilityAction::UpdateServer));
    }
}
