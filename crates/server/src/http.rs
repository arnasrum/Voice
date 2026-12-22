mod appearance;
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
    routing::{delete, get, post, put},
};
use caseless::Caseless;
use tokio::{net::TcpListener, sync::broadcast};
use unicode_normalization::UnicodeNormalization;
use voice_protocol::{
    AdminGrantRequest, AdminResetTokenRequest, AdminResetTokenResponse, ErrorResponse, Home,
    JoinRequest, ResetPasswordRequest, SignInRequest, UpgradeRequest,
};

use crate::{
    name::{self, NameError},
    secret::{Digest, Secret, provided_digest},
    store::{
        AdminOutcome, DatabaseError, HomeContents, MembershipAccess, ResetOutcome, SignupError,
        Store, UpgradeOutcome,
    },
};

const MAX_JOIN_BODY: usize = 4096;

struct AppState {
    store: Store,
    server_name: String,
    text: text::TextState,
    voice: Option<voice::VoiceState>,
    hash_slots: Arc<tokio::sync::Semaphore>,
    dummy_hash: String,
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
            members: contents.members,
            channels: contents.channels,
            server_icon: contents.server_icon,
            theme: contents.theme,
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
        hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        dummy_hash: hash_password("voice-dummy-password-for-timing")
            .map_err(|_| anyhow::anyhow!("Could not initialize password verifier"))?,
    });
    let app = Router::new()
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

async fn signup(
    State(state): State<Arc<AppState>>,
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
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(state.home(contents)),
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
    headers: HeaderMap,
    request: Result<Json<SignInRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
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
    let contents = state
        .store
        .home(&token_digest)
        .await
        .map_err(|error| ApiError::database("load home", error))?;
    let contents = ApiError::require_membership(contents).map_err(|_| INVALID)?;
    Ok(Json(state.home(contents)))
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
    let contents = ApiError::require_membership(
        state
            .store
            .home(&digest)
            .await
            .map_err(|error| ApiError::database("load home", error))?,
    )?;
    Ok((
        [(header::CACHE_CONTROL, "no-store")],
        Json(state.home(contents)),
    ))
}

async fn reset_password(
    State(state): State<Arc<AppState>>,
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
        ResetOutcome::Reset(contents) => Ok(Json(state.home(contents))),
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
    use super::{hash_password, valid_password, valid_username};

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
}
