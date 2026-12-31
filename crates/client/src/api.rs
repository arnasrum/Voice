use std::{collections::HashMap, sync::Mutex, time::Duration};

use reqwest::{Client, Response, StatusCode, redirect::Policy};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use url::{Host, Url};
use voice_protocol::{
    APP_VERSION, AdminGrantRequest, AdminResetTokenRequest, AdminResetTokenResponse,
    AttachmentDraft, AttachmentSettings, CLIENT_VERSION_HEADER, ChangeDisplayNameRequest, Channel,
    Compatibility, CompatibilityAction, CreateChannelRequest, CreateInviteRequest, CreatedInvite,
    Emote, ErrorResponse, Home, JoinRequest, Membership, PROTOCOL_HEADER, PROTOCOL_VERSION,
    ProtocolErrorResponse, RenameChannelRequest, ResetPasswordRequest, ServerTheme, ServerVersion,
    SignInRequest, UpgradeRequest,
};

#[derive(Clone, Debug, Hash, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Origin(Url);

pub const ORIGIN_ERROR: &str =
    "Enter an HTTPS server address with a hostname and no path, such as https://voice.example.com.";

/// Cap for thumbnail responses; server re-encodes uploads to PNG and the
/// largest legitimate icon/avatar fits comfortably below this.
const MAX_THUMBNAIL_BYTES: usize = 8 * 1024 * 1024;
/// Server upload limit caps at 256 MiB and image re-encoding can grow a file.
const MAX_ATTACHMENT_DOWNLOAD_BYTES: usize = 256 * 1024 * 1024 + 1024 * 1024;
const ATTACHMENT_TRANSFER_TIMEOUT: Duration = Duration::from_secs(600);

impl Origin {
    pub fn parse(input: &str) -> Option<Self> {
        let input = input.trim();
        let (scheme, authority) = input.split_once("://")?;
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        // Check the spelling before URL parsing, which can normalize paths and userinfo away.
        if !scheme.eq_ignore_ascii_case("https")
            || authority.contains(['/', '\\', '@', '?', '#'])
            || authority
                .chars()
                .any(|c| c.is_control() || c.is_whitespace())
        {
            return None;
        }
        let url = Url::parse(input).ok()?;
        let Host::Domain(domain) = url.host()? else {
            return None;
        };
        let hostname = domain.strip_suffix('.').unwrap_or(domain);
        if hostname.len() > 253
            || !hostname.split('.').all(|label| {
                !label.is_empty()
                    && label.len() <= 63
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
        Some(Self(url))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    pub fn text_endpoint(&self) -> Url {
        self.websocket_endpoint("/v1/text")
    }

    pub fn voice_endpoint(&self) -> Url {
        self.websocket_endpoint("/v1/voice")
    }

    fn websocket_endpoint(&self, path: &str) -> Url {
        let mut url = self.endpoint(path);
        url.set_scheme("wss").expect("HTTPS maps to WSS");
        url
    }

    fn endpoint(&self, path: &str) -> Url {
        let mut url = self.0.clone();
        url.set_path(path);
        url
    }

    /// Resolve a server-provided asset path (icon/avatar URL from the home
    /// payload) without ever letting the bearer token leave this origin.
    pub fn asset_endpoint(&self, path: &str) -> Option<Url> {
        if !path.starts_with('/') || path.starts_with("//") {
            return None;
        }
        let url = self.0.join(path).ok()?;
        (url.scheme() == "https"
            && url.host_str() == self.0.host_str()
            && url.port_or_known_default() == self.0.port_or_known_default())
        .then_some(url)
    }
}

impl<'de> Deserialize<'de> for Origin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::parse(&String::deserialize(deserializer)?)
            .ok_or_else(|| serde::de::Error::custom(ORIGIN_ERROR))
    }
}

/// Appearance operations can be rejected with a server-authored
/// validation message (image format/size/dimensions, bad theme colors)
/// that should be shown verbatim to the member.
pub enum AppearanceError {
    Api(ApiError),
    Rejected(String),
}

/// Channel admin operations can fail validation with a server-authored
/// message (length or control characters) that should be shown verbatim.
pub enum ChannelError {
    Api(ApiError),
    Rejected(String),
}

impl ChannelError {
    pub fn message(&self) -> &str {
        match self {
            Self::Api(error) => error.message(),
            Self::Rejected(message) => message,
        }
    }

    pub fn needs_refresh(&self) -> bool {
        matches!(
            self,
            Self::Api(
                ApiError::MembershipUnknown | ApiError::MembershipLost | ApiError::AdminRequired
            )
        )
    }
}

pub enum EmoteError {
    Api(ApiError),
    Rejected(String),
}

impl EmoteError {
    pub fn message(&self) -> &str {
        match self {
            Self::Api(error) => error.message(),
            Self::Rejected(message) => message,
        }
    }

    pub fn needs_refresh(&self) -> bool {
        matches!(
            self,
            Self::Api(
                ApiError::MembershipUnknown | ApiError::MembershipLost | ApiError::AdminRequired
            )
        )
    }
}

impl AppearanceError {
    pub fn message(&self) -> &str {
        match self {
            Self::Api(error) => error.message(),
            Self::Rejected(message) => message,
        }
    }

    pub fn needs_refresh(&self) -> bool {
        matches!(
            self,
            Self::Api(
                ApiError::MembershipUnknown | ApiError::MembershipLost | ApiError::AdminRequired
            )
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    SecureConnectionUnavailable,
    ConnectionFailed,
    TimedOut,
    InvalidInput,
    InvalidDisplayName,
    InvalidUsername,
    InvalidPassword,
    InviteUnusable,
    NameTaken,
    UsernameTaken,
    MembershipUnknown,
    MembershipLost,
    AccountAlreadyUpgraded,
    InvalidPasswordReset,
    AdminRequired,
    RateLimited,
    Compatibility {
        message: String,
        action: CompatibilityAction,
    },
    UnexpectedResponse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadTarget {
    Channel(String),
    Direct(String),
}

impl UploadTarget {
    fn path(&self) -> String {
        match self {
            Self::Channel(id) => format!("/v1/channels/{id}/attachments"),
            Self::Direct(id) => format!("/v1/direct/{id}/attachments"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentError {
    Api(ApiError),
    Rejected(String),
}

impl AttachmentError {
    pub fn message(&self) -> &str {
        match self {
            Self::Api(error) => error.message(),
            Self::Rejected(message) => message,
        }
    }

    pub fn needs_refresh(&self) -> bool {
        matches!(
            self,
            Self::Api(
                ApiError::MembershipUnknown | ApiError::MembershipLost | ApiError::AdminRequired
            )
        )
    }
}

impl ApiError {
    pub fn message(&self) -> &str {
        match self {
            Self::SecureConnectionUnavailable => {
                "Could not initialize secure connections. Check your system’s trusted certificates and try again."
            }
            Self::ConnectionFailed => {
                "Could not reach the server securely. Check the server address, certificate, and your connection, then try again."
            }
            Self::TimedOut => "The server did not respond in time. Try again.",
            Self::InvalidInput => {
                "The server rejected the display name or invite code. Check both and try again."
            }
            Self::InviteUnusable => {
                "This invite is invalid, expired, revoked, or already used. Ask the host for a new invite."
            }
            Self::InvalidDisplayName => {
                "Enter a display name between 1 and 64 characters with no control characters."
            }
            Self::InvalidUsername => {
                "Use a username of 3 to 32 characters: letters, numbers, dots, hyphens, or underscores."
            }
            Self::InvalidPassword => "Use a password between 8 and 128 characters.",
            Self::NameTaken => "That display name is already in use. Choose another display name.",
            Self::UsernameTaken => "That username is already taken. Choose another username.",
            Self::MembershipUnknown => {
                "This profile has not joined the server. Enter an invite to join."
            }
            Self::AccountAlreadyUpgraded => {
                "This membership already has a username. Sign in with it instead."
            }
            Self::AdminRequired => "Administrator access is required for this server.",
            Self::RateLimited => {
                "Too many authentication attempts. Wait a few minutes and try again."
            }
            Self::InvalidPasswordReset => {
                "That reset token is invalid, expired, already used, or for a different account. Ask an administrator for a new token."
            }
            Self::MembershipLost => {
                "The host removed this membership. Ask for a new invite to join again."
            }
            Self::Compatibility { message, .. } => message,
            Self::UnexpectedResponse => "The server could not complete the request. Try again.",
        }
    }

    /// Whether the server definitely answered and rejected the request, so a
    /// minted credential cannot have been admitted and is safe to discard.
    pub(crate) fn is_definitive_rejection(&self) -> bool {
        matches!(
            self,
            Self::InvalidInput
                | Self::InvalidDisplayName
                | Self::InvalidUsername
                | Self::InvalidPassword
                | Self::InviteUnusable
                | Self::NameTaken
                | Self::UsernameTaken
                | Self::MembershipUnknown
                | Self::MembershipLost
                | Self::AccountAlreadyUpgraded
                | Self::InvalidPasswordReset
                | Self::AdminRequired
                | Self::RateLimited
                | Self::Compatibility { .. }
        )
    }

    fn transport(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::TimedOut
        } else if error.is_decode() || error.is_builder() {
            Self::UnexpectedResponse
        } else {
            Self::ConnectionFailed
        }
    }
}

pub struct Api(Client, Mutex<HashMap<Origin, ServerVersion>>);

fn protocol_headers() -> reqwest::header::HeaderMap {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        reqwest::header::HeaderName::from_static(PROTOCOL_HEADER),
        reqwest::header::HeaderValue::from_str(&PROTOCOL_VERSION.to_string())
            .expect("protocol version is a valid header"),
    );
    headers.insert(
        reqwest::header::HeaderName::from_static(CLIENT_VERSION_HEADER),
        reqwest::header::HeaderValue::from_static(APP_VERSION),
    );
    headers
}

impl Api {
    pub fn new() -> Result<Self, ApiError> {
        let headers = protocol_headers();
        Client::builder()
            .use_rustls_tls()
            .https_only(true)
            .redirect(Policy::none())
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .map(|client| Self(client, Mutex::new(HashMap::new())))
            .map_err(|_| ApiError::SecureConnectionUnavailable)
    }

    pub fn cached_version(&self, origin: &Origin) -> Option<ServerVersion> {
        self.1.lock().ok()?.get(origin).cloned()
    }

    async fn server_version(&self, origin: &Origin) -> Result<ServerVersion, ApiError> {
        if let Some(version) = self.cached_version(origin) {
            return Ok(version);
        }
        let response = self
            .0
            .get(origin.endpoint("/v1/version"))
            .send()
            .await
            .map_err(ApiError::transport)?;
        let status = response.status();
        if status == StatusCode::OK {
            let version = response
                .json::<ServerVersion>()
                .await
                .map_err(|_| ApiError::UnexpectedResponse)?;
            match version.compatibility(PROTOCOL_VERSION, Some(APP_VERSION)) {
                Compatibility::Compatible => {
                    if let Ok(mut versions) = self.1.lock() {
                        versions.insert(origin.clone(), version.clone());
                    }
                    Ok(version)
                }
                Compatibility::ClientUpdateRequired(message) => Err(ApiError::Compatibility {
                    message,
                    action: CompatibilityAction::UpdateClient,
                }),
                Compatibility::ServerUpdateRequired(message) => Err(ApiError::Compatibility {
                    message,
                    action: CompatibilityAction::UpdateServer,
                }),
            }
        } else if status == StatusCode::NOT_FOUND {
            Err(ApiError::Compatibility {
                message: format!(
                    "This server is older than Voice {} and does not advertise a compatible version. Ask the host to update the server.",
                    APP_VERSION
                ),
                action: CompatibilityAction::UpdateServer,
            })
        } else if status == StatusCode::UPGRADE_REQUIRED {
            let error = response.json::<ProtocolErrorResponse>().await.ok();
            let message = error
                .as_ref()
                .map(|error| error.message.clone())
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| {
                    "This server requires a different Voice version. Update Voice or ask the host to update the server.".to_owned()
                });
            let action = error
                .and_then(|error| error.action)
                .unwrap_or(CompatibilityAction::UpdateClient);
            Err(ApiError::Compatibility { message, action })
        } else {
            Err(ApiError::UnexpectedResponse)
        }
    }

    async fn ensure_compatible(&self, origin: &Origin) -> Result<(), ApiError> {
        self.server_version(origin).await.map(|_| ())
    }

    pub async fn signup(
        &self,
        origin: &Origin,
        token: &str,
        request: &JoinRequest,
    ) -> Result<Home, ApiError> {
        self.ensure_compatible(origin).await?;
        let response = self
            .0
            .post(origin.endpoint("/v1/signup"))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::read(response, StatusCode::CREATED).await
    }

    pub async fn signin(
        &self,
        origin: &Origin,
        token: &str,
        request: &SignInRequest,
    ) -> Result<Home, ApiError> {
        self.ensure_compatible(origin).await?;
        let response = self
            .0
            .post(origin.endpoint("/v1/signin"))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn reset_password(
        &self,
        origin: &Origin,
        token: &str,
        request: &ResetPasswordRequest,
    ) -> Result<Home, ApiError> {
        self.ensure_compatible(origin).await?;
        let response = self
            .0
            .post(origin.endpoint("/v1/password-reset"))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn admin_members(
        &self,
        origin: &Origin,
        token: &str,
    ) -> Result<Vec<Membership>, ApiError> {
        let response = self
            .0
            .get(origin.endpoint("/v1/admin/members"))
            .bearer_auth(token)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn attachment_limits(
        &self,
        origin: &Origin,
        token: &str,
    ) -> Result<AttachmentSettings, ApiError> {
        let response = self
            .0
            .get(origin.endpoint("/v1/admin/attachment-limits"))
            .bearer_auth(token)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn set_attachment_limits(
        &self,
        origin: &Origin,
        token: &str,
        settings: &AttachmentSettings,
    ) -> Result<AttachmentSettings, ApiError> {
        let response = self
            .0
            .put(origin.endpoint("/v1/admin/attachment-limits"))
            .bearer_auth(token)
            .json(settings)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn admin_create_invite(
        &self,
        origin: &Origin,
        token: &str,
        expires_in_hours: i32,
    ) -> Result<CreatedInvite, ApiError> {
        let response = self
            .0
            .post(origin.endpoint("/v1/admin/invites"))
            .bearer_auth(token)
            .json(&CreateInviteRequest { expires_in_hours })
            .send()
            .await;
        Self::read(response, StatusCode::CREATED).await
    }

    pub async fn admin_reset_token(
        &self,
        origin: &Origin,
        token: &str,
        request: &AdminResetTokenRequest,
    ) -> Result<AdminResetTokenResponse, ApiError> {
        let response = self
            .0
            .post(origin.endpoint("/v1/admin/reset-token"))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn admin_set(
        &self,
        origin: &Origin,
        token: &str,
        membership_id: &str,
        request: &AdminGrantRequest,
    ) -> Result<AdminGrantRequest, ApiError> {
        let response = self
            .0
            .post(origin.endpoint(&format!("/v1/admin/members/{membership_id}/admin")))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn admin_remove(
        &self,
        origin: &Origin,
        token: &str,
        membership_id: &str,
    ) -> Result<(), ApiError> {
        let response = self
            .0
            .delete(origin.endpoint(&format!("/v1/admin/members/{membership_id}")))
            .bearer_auth(token)
            .send()
            .await
            .map_err(ApiError::transport)?;
        let status = response.status();
        if status == StatusCode::NO_CONTENT {
            return Ok(());
        }
        let message = response
            .json::<ErrorResponse>()
            .await
            .map(|error| error.message)
            .unwrap_or_default();
        Err(match status {
            StatusCode::FORBIDDEN if message.contains("Administrator") => ApiError::AdminRequired,
            StatusCode::UNAUTHORIZED => ApiError::MembershipUnknown,
            StatusCode::GONE => ApiError::MembershipLost,
            _ => ApiError::UnexpectedResponse,
        })
    }

    pub async fn admin_channels(
        &self,
        origin: &Origin,
        token: &str,
    ) -> Result<Vec<Channel>, ChannelError> {
        let response = self
            .0
            .get(origin.endpoint("/v1/admin/channels"))
            .bearer_auth(token)
            .send()
            .await;
        Self::channel_result(response, StatusCode::OK).await
    }

    pub async fn create_channel(
        &self,
        origin: &Origin,
        token: &str,
        request: &CreateChannelRequest,
    ) -> Result<Channel, ChannelError> {
        let response = self
            .0
            .post(origin.endpoint("/v1/admin/channels"))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::channel_result(response, StatusCode::CREATED).await
    }

    pub async fn rename_channel(
        &self,
        origin: &Origin,
        token: &str,
        id: &str,
        request: &RenameChannelRequest,
    ) -> Result<Channel, ChannelError> {
        let response = self
            .0
            .patch(origin.endpoint(&format!("/v1/admin/channels/{id}")))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::channel_result(response, StatusCode::OK).await
    }

    pub async fn archive_channel(
        &self,
        origin: &Origin,
        token: &str,
        id: &str,
    ) -> Result<Channel, ChannelError> {
        let response = self
            .0
            .post(origin.endpoint(&format!("/v1/admin/channels/{id}/archive")))
            .bearer_auth(token)
            .send()
            .await;
        Self::channel_result(response, StatusCode::OK).await
    }

    pub async fn restore_channel(
        &self,
        origin: &Origin,
        token: &str,
        id: &str,
    ) -> Result<Channel, ChannelError> {
        let response = self
            .0
            .post(origin.endpoint(&format!("/v1/admin/channels/{id}/restore")))
            .bearer_auth(token)
            .send()
            .await;
        Self::channel_result(response, StatusCode::OK).await
    }

    async fn channel_result<T: DeserializeOwned>(
        response: Result<Response, reqwest::Error>,
        expected: StatusCode,
    ) -> Result<T, ChannelError> {
        let response = response.map_err(|error| ChannelError::Api(ApiError::transport(error)))?;
        let status = response.status();
        if status == expected {
            return response
                .json::<T>()
                .await
                .map_err(|_| ChannelError::Api(ApiError::UnexpectedResponse));
        }
        let message = response
            .json::<ErrorResponse>()
            .await
            .ok()
            .map(|error| error.message)
            .unwrap_or_default();
        Err(match status {
            StatusCode::UNAUTHORIZED => ChannelError::Api(ApiError::MembershipUnknown),
            StatusCode::FORBIDDEN => ChannelError::Api(ApiError::AdminRequired),
            StatusCode::GONE => ChannelError::Api(ApiError::MembershipLost),
            _ if !message.is_empty() => ChannelError::Rejected(message),
            _ => ChannelError::Api(ApiError::UnexpectedResponse),
        })
    }

    pub async fn upload_emote(
        &self,
        origin: &Origin,
        token: &str,
        name: &str,
        bytes: Vec<u8>,
    ) -> Result<Emote, EmoteError> {
        let response = self
            .0
            .post(origin.endpoint("/v1/admin/emotes"))
            .query(&[("name", name)])
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes)
            .send()
            .await;
        let response = response.map_err(|error| EmoteError::Api(ApiError::transport(error)))?;
        let status = response.status();
        if status == StatusCode::CREATED {
            return response
                .json::<Emote>()
                .await
                .map_err(|_| EmoteError::Api(ApiError::UnexpectedResponse));
        }
        let message = response
            .json::<ErrorResponse>()
            .await
            .ok()
            .map(|error| error.message)
            .unwrap_or_default();
        Err(match status {
            StatusCode::UNAUTHORIZED => EmoteError::Api(ApiError::MembershipUnknown),
            StatusCode::FORBIDDEN => EmoteError::Api(ApiError::AdminRequired),
            StatusCode::GONE => EmoteError::Api(ApiError::MembershipLost),
            _ if !message.is_empty() => EmoteError::Rejected(message),
            _ => EmoteError::Api(ApiError::UnexpectedResponse),
        })
    }

    pub async fn delete_emote(
        &self,
        origin: &Origin,
        token: &str,
        id: &str,
    ) -> Result<(), EmoteError> {
        let response = self
            .0
            .delete(origin.endpoint(&format!("/v1/admin/emotes/{id}")))
            .bearer_auth(token)
            .send()
            .await;
        let response = response.map_err(|error| EmoteError::Api(ApiError::transport(error)))?;
        let status = response.status();
        if status == StatusCode::NO_CONTENT {
            return Ok(());
        }
        let message = response
            .json::<ErrorResponse>()
            .await
            .ok()
            .map(|error| error.message)
            .unwrap_or_default();
        Err(match status {
            StatusCode::UNAUTHORIZED => EmoteError::Api(ApiError::MembershipUnknown),
            StatusCode::FORBIDDEN => EmoteError::Api(ApiError::AdminRequired),
            StatusCode::GONE => EmoteError::Api(ApiError::MembershipLost),
            _ if !message.is_empty() => EmoteError::Rejected(message),
            _ => EmoteError::Api(ApiError::UnexpectedResponse),
        })
    }

    pub async fn upgrade_account(
        &self,
        origin: &Origin,
        token: &str,
        request: &UpgradeRequest,
    ) -> Result<Home, ApiError> {
        self.ensure_compatible(origin).await?;
        let response = self
            .0
            .post(origin.endpoint("/v1/account/upgrade"))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn change_display_name(
        &self,
        origin: &Origin,
        token: &str,
        request: &ChangeDisplayNameRequest,
    ) -> Result<Home, ApiError> {
        let response = self
            .0
            .patch(origin.endpoint("/v1/account/display-name"))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn leave_server(&self, origin: &Origin, token: &str) -> Result<(), ApiError> {
        let response = self
            .0
            .delete(origin.endpoint("/v1/membership"))
            .bearer_auth(token)
            .send()
            .await
            .map_err(ApiError::transport)?;
        let status = response.status();
        if status == StatusCode::NO_CONTENT {
            return Ok(());
        }
        Err(match status {
            StatusCode::UNAUTHORIZED => ApiError::MembershipUnknown,
            StatusCode::GONE => ApiError::MembershipLost,
            _ => ApiError::UnexpectedResponse,
        })
    }

    pub async fn home(&self, origin: &Origin, token: &str) -> Result<Home, ApiError> {
        self.ensure_compatible(origin).await?;
        let response = self
            .0
            .get(origin.endpoint("/v1/home"))
            .bearer_auth(token)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn upload_avatar(
        &self,
        origin: &Origin,
        token: &str,
        bytes: Vec<u8>,
    ) -> Result<(), AppearanceError> {
        let response = self
            .0
            .put(origin.endpoint("/v1/avatar"))
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes)
            .send()
            .await;
        Self::appearance_result(response, StatusCode::NO_CONTENT)
            .await
            .map(|_| ())
    }

    pub async fn delete_avatar(&self, origin: &Origin, token: &str) -> Result<(), AppearanceError> {
        let response = self
            .0
            .delete(origin.endpoint("/v1/avatar"))
            .bearer_auth(token)
            .send()
            .await;
        Self::appearance_result(response, StatusCode::NO_CONTENT)
            .await
            .map(|_| ())
    }

    pub async fn upload_server_icon(
        &self,
        origin: &Origin,
        token: &str,
        bytes: Vec<u8>,
    ) -> Result<(), AppearanceError> {
        let response = self
            .0
            .put(origin.endpoint("/v1/admin/server-icon"))
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(bytes)
            .send()
            .await;
        Self::appearance_result(response, StatusCode::NO_CONTENT)
            .await
            .map(|_| ())
    }

    pub async fn delete_server_icon(
        &self,
        origin: &Origin,
        token: &str,
    ) -> Result<(), AppearanceError> {
        let response = self
            .0
            .delete(origin.endpoint("/v1/admin/server-icon"))
            .bearer_auth(token)
            .send()
            .await;
        Self::appearance_result(response, StatusCode::NO_CONTENT)
            .await
            .map(|_| ())
    }

    pub async fn set_server_theme(
        &self,
        origin: &Origin,
        token: &str,
        theme: &ServerTheme,
    ) -> Result<ServerTheme, AppearanceError> {
        let response = self
            .0
            .put(origin.endpoint("/v1/admin/server-theme"))
            .bearer_auth(token)
            .json(theme)
            .send()
            .await;
        let response = Self::appearance_result(response, StatusCode::OK).await?;
        response
            .json::<ServerTheme>()
            .await
            .map_err(|_| AppearanceError::Api(ApiError::UnexpectedResponse))
    }

    pub async fn clear_server_theme(
        &self,
        origin: &Origin,
        token: &str,
    ) -> Result<(), AppearanceError> {
        let response = self
            .0
            .delete(origin.endpoint("/v1/admin/server-theme"))
            .bearer_auth(token)
            .send()
            .await;
        Self::appearance_result(response, StatusCode::NO_CONTENT)
            .await
            .map(|_| ())
    }

    pub async fn upload_attachment(
        &self,
        origin: &Origin,
        token: &str,
        target: &UploadTarget,
        name: &str,
        content_type: &str,
        bytes: Vec<u8>,
    ) -> Result<AttachmentDraft, AttachmentError> {
        let url = origin.endpoint(&target.path());
        let response = self
            .0
            .post(url)
            .query(&[("name", name)])
            .timeout(ATTACHMENT_TRANSFER_TIMEOUT)
            .bearer_auth(token)
            .header(reqwest::header::CONTENT_TYPE, content_type)
            .body(bytes)
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(error) => return Err(AttachmentError::Api(ApiError::transport(error))),
        };
        let status = response.status();
        if status == StatusCode::CREATED {
            return response
                .json::<AttachmentDraft>()
                .await
                .map_err(|_| AttachmentError::Api(ApiError::UnexpectedResponse));
        }
        let message = response
            .json::<ErrorResponse>()
            .await
            .ok()
            .map(|error| error.message)
            .unwrap_or_default();
        Err(match status {
            StatusCode::UNAUTHORIZED => AttachmentError::Api(ApiError::MembershipUnknown),
            StatusCode::GONE => AttachmentError::Api(ApiError::MembershipLost),
            _ if !message.is_empty() => AttachmentError::Rejected(message),
            _ => AttachmentError::Api(ApiError::UnexpectedResponse),
        })
    }

    pub async fn fetch_attachment(
        &self,
        origin: &Origin,
        token: &str,
        url: &str,
    ) -> Result<Vec<u8>, AttachmentError> {
        let url = origin
            .asset_endpoint(url)
            .ok_or(AttachmentError::Api(ApiError::UnexpectedResponse))?;
        let response = self
            .0
            .get(url)
            .timeout(ATTACHMENT_TRANSFER_TIMEOUT)
            .bearer_auth(token)
            .send()
            .await
            .map_err(|error| AttachmentError::Api(ApiError::transport(error)))?;
        let status = response.status();
        if status != StatusCode::OK {
            let message = response
                .json::<ErrorResponse>()
                .await
                .ok()
                .map(|error| error.message)
                .unwrap_or_default();
            return Err(match status {
                StatusCode::UNAUTHORIZED => AttachmentError::Api(ApiError::MembershipUnknown),
                StatusCode::GONE => AttachmentError::Api(ApiError::MembershipLost),
                _ if !message.is_empty() => AttachmentError::Rejected(message),
                _ => AttachmentError::Api(ApiError::UnexpectedResponse),
            });
        }
        let mut bytes = Vec::new();
        let mut response = response;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| AttachmentError::Api(ApiError::transport(error)))?
        {
            if bytes.len() + chunk.len() > MAX_ATTACHMENT_DOWNLOAD_BYTES {
                return Err(AttachmentError::Rejected(
                    "That attachment is too large to download.".to_owned(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return Err(AttachmentError::Api(ApiError::UnexpectedResponse));
        }
        Ok(bytes)
    }

    async fn appearance_result(
        response: Result<Response, reqwest::Error>,
        expected: StatusCode,
    ) -> Result<Response, AppearanceError> {
        let response =
            response.map_err(|error| AppearanceError::Api(ApiError::transport(error)))?;
        let status = response.status();
        if status == expected {
            return Ok(response);
        }
        let message = response
            .json::<ErrorResponse>()
            .await
            .ok()
            .map(|error| error.message)
            .unwrap_or_default();
        match status {
            StatusCode::UNAUTHORIZED => Err(AppearanceError::Api(ApiError::MembershipUnknown)),
            StatusCode::FORBIDDEN => Err(AppearanceError::Api(ApiError::AdminRequired)),
            StatusCode::GONE => Err(AppearanceError::Api(ApiError::MembershipLost)),
            StatusCode::PAYLOAD_TOO_LARGE if message.is_empty() => Err(AppearanceError::Rejected(
                "That image is too large (2 MiB limit).".to_owned(),
            )),
            _ if !message.is_empty() => Err(AppearanceError::Rejected(message)),
            _ => Err(AppearanceError::Api(ApiError::UnexpectedResponse)),
        }
    }

    /// Fetch a server/member thumbnail from a home-payload asset path.
    /// The response is capped so a hostile server cannot exhaust memory.
    pub async fn thumbnail(
        &self,
        origin: &Origin,
        token: &str,
        path: &str,
    ) -> Result<Vec<u8>, ApiError> {
        let url = origin
            .asset_endpoint(path)
            .ok_or(ApiError::UnexpectedResponse)?;
        let mut response = self
            .0
            .get(url)
            .bearer_auth(token)
            .send()
            .await
            .map_err(ApiError::transport)?;
        if response.status() != StatusCode::OK {
            return Err(ApiError::UnexpectedResponse);
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(ApiError::transport)? {
            if bytes.len() + chunk.len() > MAX_THUMBNAIL_BYTES {
                return Err(ApiError::UnexpectedResponse);
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.is_empty() {
            return Err(ApiError::UnexpectedResponse);
        }
        Ok(bytes)
    }

    async fn read<T: DeserializeOwned>(
        response: Result<Response, reqwest::Error>,
        expected: StatusCode,
    ) -> Result<T, ApiError> {
        let response = response.map_err(ApiError::transport)?;
        let status = response.status();
        if status == expected {
            return response.json().await.map_err(ApiError::transport);
        }
        if status == StatusCode::UPGRADE_REQUIRED {
            let error = response.json::<ProtocolErrorResponse>().await.ok();
            let message = error
                .as_ref()
                .map(|error| error.message.clone())
                .filter(|message| !message.is_empty())
                .unwrap_or_else(|| {
                    "This server requires a different Voice version. Update Voice or ask the host to update the server.".to_owned()
                });
            let action = error
                .and_then(|error| error.action)
                .unwrap_or(CompatibilityAction::UpdateClient);
            return Err(ApiError::Compatibility { message, action });
        }
        let message = response
            .json::<ErrorResponse>()
            .await
            .map(|error| error.message)
            .unwrap_or_default();
        Err(match (expected, status) {
            (StatusCode::CREATED, StatusCode::FORBIDDEN) if message.contains("Administrator") => {
                ApiError::AdminRequired
            }
            (StatusCode::CREATED, StatusCode::FORBIDDEN) => ApiError::InviteUnusable,
            (StatusCode::CREATED, StatusCode::UNAUTHORIZED) => ApiError::MembershipUnknown,
            (StatusCode::CREATED, StatusCode::GONE) => ApiError::MembershipLost,
            (_, StatusCode::TOO_MANY_REQUESTS) => ApiError::RateLimited,
            (StatusCode::CREATED, StatusCode::CONFLICT) if message.contains("username") => {
                ApiError::UsernameTaken
            }
            (StatusCode::CREATED, StatusCode::CONFLICT) => ApiError::NameTaken,
            (StatusCode::CREATED, StatusCode::BAD_REQUEST) if message.contains("username") => {
                ApiError::InvalidUsername
            }
            (StatusCode::CREATED, StatusCode::BAD_REQUEST) if message.contains("password") => {
                ApiError::InvalidPassword
            }
            (StatusCode::CREATED, StatusCode::BAD_REQUEST) => ApiError::InvalidInput,
            (StatusCode::OK, StatusCode::BAD_REQUEST) if message.contains("username") => {
                ApiError::InvalidUsername
            }
            (StatusCode::OK, StatusCode::BAD_REQUEST) if message.contains("password") => {
                ApiError::InvalidPassword
            }
            (StatusCode::OK, StatusCode::BAD_REQUEST)
                if message.contains("display name") || message.contains("Display name") =>
            {
                ApiError::InvalidDisplayName
            }
            (StatusCode::OK, StatusCode::BAD_REQUEST) => ApiError::InvalidInput,
            (StatusCode::OK, StatusCode::CONFLICT) if message.contains("already has") => {
                ApiError::AccountAlreadyUpgraded
            }
            (StatusCode::OK, StatusCode::CONFLICT) if message.contains("username") => {
                ApiError::UsernameTaken
            }
            (StatusCode::OK, StatusCode::CONFLICT)
                if message.contains("display name") || message.contains("Display name") =>
            {
                ApiError::NameTaken
            }
            (StatusCode::OK, StatusCode::FORBIDDEN) if message.contains("Administrator") => {
                ApiError::AdminRequired
            }
            (StatusCode::OK, StatusCode::UNAUTHORIZED) if message.contains("reset token") => {
                ApiError::InvalidPasswordReset
            }
            (StatusCode::OK, StatusCode::UNAUTHORIZED) => ApiError::MembershipUnknown,
            (StatusCode::OK, StatusCode::GONE) => ApiError::MembershipLost,
            _ => ApiError::UnexpectedResponse,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_errors_keep_server_messages() {
        let rejected =
            AppearanceError::Rejected("That image is too large (1024x1024 limit).".into());
        assert_eq!(
            rejected.message(),
            "That image is too large (1024x1024 limit)."
        );
        assert!(!rejected.needs_refresh());
        let unknown = AppearanceError::Api(ApiError::MembershipUnknown);
        assert!(unknown.needs_refresh());
        assert!(AppearanceError::Api(ApiError::MembershipLost).needs_refresh());
        assert!(AppearanceError::Api(ApiError::AdminRequired).needs_refresh());
        assert!(!AppearanceError::Api(ApiError::UnexpectedResponse).needs_refresh());
        assert_eq!(unknown.message(), ApiError::MembershipUnknown.message());
    }

    #[test]
    fn asset_endpoint_stays_on_origin() {
        let origin = Origin::parse("https://voice.example.com/").unwrap();
        let url = origin
            .asset_endpoint("/v1/server-icon?v=0123456789abcdef")
            .expect("same-origin asset");
        assert_eq!(
            url.as_str(),
            "https://voice.example.com/v1/server-icon?v=0123456789abcdef"
        );
        assert_eq!(url.host_str(), Some("voice.example.com"));
        assert!(
            origin
                .asset_endpoint("https://evil.example/icon.png")
                .is_none()
        );
        assert!(origin.asset_endpoint("//evil.example/icon.png").is_none());
        assert!(origin.asset_endpoint("v1/relative.png").is_none());
        assert!(origin.asset_endpoint("").is_none());
    }

    #[test]
    fn attachment_targets_and_errors_stay_scoped() {
        assert_eq!(
            UploadTarget::Channel("channel-id".into()).path(),
            "/v1/channels/channel-id/attachments"
        );
        assert_eq!(
            UploadTarget::Direct("conversation-id".into()).path(),
            "/v1/direct/conversation-id/attachments"
        );
        let origin = Origin::parse("https://voice.example.com").unwrap();
        let url = origin
            .asset_endpoint("/v1/attachments/abc")
            .expect("same-origin attachment");
        assert_eq!(url.as_str(), "https://voice.example.com/v1/attachments/abc");
        assert!(
            origin
                .asset_endpoint("https://evil.example/v1/attachments/abc")
                .is_none()
        );
        assert!(
            origin
                .asset_endpoint("//evil.example/v1/attachments/abc")
                .is_none()
        );
        let rejected = AttachmentError::Rejected("Archived channel".into());
        assert_eq!(rejected.message(), "Archived channel");
        assert!(!rejected.needs_refresh());
        assert!(AttachmentError::Api(ApiError::MembershipUnknown).needs_refresh());
        assert!(AttachmentError::Api(ApiError::MembershipLost).needs_refresh());
    }

    #[test]
    fn channel_errors_keep_server_messages() {
        let rejected =
            ChannelError::Rejected("Channel names cannot contain control characters.".into());
        assert_eq!(
            rejected.message(),
            "Channel names cannot contain control characters."
        );
        assert!(!rejected.needs_refresh());
        assert!(ChannelError::Api(ApiError::MembershipUnknown).needs_refresh());
        assert!(ChannelError::Api(ApiError::MembershipLost).needs_refresh());
        assert!(ChannelError::Api(ApiError::AdminRequired).needs_refresh());
        assert!(!ChannelError::Api(ApiError::UnexpectedResponse).needs_refresh());
    }

    #[tokio::test]
    async fn attachment_fetch_rejects_external_urls_before_network() {
        let api = Api::new().unwrap();
        let origin = Origin::parse("https://voice.example.com").unwrap();
        for url in [
            "https://evil.example/v1/attachments/a",
            "//evil.example/v1/attachments/a",
            "v1/attachments/a",
        ] {
            let error = api
                .fetch_attachment(&origin, "token", url)
                .await
                .err()
                .expect("external URL must be rejected");
            assert_eq!(error, AttachmentError::Api(ApiError::UnexpectedResponse));
        }
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;

    #[test]
    fn protocol_headers_send_client_version_and_protocol() {
        let headers = protocol_headers();
        assert_eq!(
            headers
                .get(PROTOCOL_HEADER)
                .and_then(|value| value.to_str().ok()),
            Some(PROTOCOL_VERSION.to_string().as_str())
        );
        assert_eq!(
            headers
                .get(CLIENT_VERSION_HEADER)
                .and_then(|value| value.to_str().ok()),
            Some(APP_VERSION)
        );
    }

    #[test]
    fn compatibility_errors_keep_the_server_message() {
        let error = ApiError::Compatibility {
            message: "This server requires Voice 0.7.0.".to_owned(),
            action: CompatibilityAction::UpdateClient,
        };
        assert_eq!(error.message(), "This server requires Voice 0.7.0.");
    }
}
