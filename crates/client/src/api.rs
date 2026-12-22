use std::time::Duration;

use reqwest::{Client, Response, StatusCode, redirect::Policy};
use serde::{Deserialize, Deserializer, Serialize, de::DeserializeOwned};
use url::{Host, Url};
use voice_protocol::{
    AdminGrantRequest, AdminResetTokenRequest, AdminResetTokenResponse, ErrorResponse, Home,
    JoinRequest, Membership, ResetPasswordRequest, SignInRequest, UpgradeRequest,
};

#[derive(Clone, Hash, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct Origin(Url);

pub const ORIGIN_ERROR: &str =
    "Enter an HTTPS server address with a hostname and no path, such as https://voice.example.com.";

/// Cap for thumbnail responses; server re-encodes uploads to PNG and the
/// largest legitimate icon/avatar fits comfortably below this.
const MAX_THUMBNAIL_BYTES: usize = 8 * 1024 * 1024;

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ApiError {
    SecureConnectionUnavailable,
    ConnectionFailed,
    TimedOut,
    InvalidInput,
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
    UnexpectedResponse,
}

impl ApiError {
    pub fn message(self) -> &'static str {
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
            Self::InvalidPasswordReset => {
                "That reset token is invalid, expired, already used, or for a different account. Ask an administrator for a new token."
            }
            Self::MembershipLost => {
                "The host removed this membership. Ask for a new invite to join again."
            }
            Self::UnexpectedResponse => "The server could not complete the request. Try again.",
        }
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

pub struct Api(Client);

impl Api {
    pub fn new() -> Result<Self, ApiError> {
        Client::builder()
            .use_rustls_tls()
            .https_only(true)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .map(Self)
            .map_err(|_| ApiError::SecureConnectionUnavailable)
    }

    pub async fn signup(
        &self,
        origin: &Origin,
        token: &str,
        request: &JoinRequest,
    ) -> Result<Home, ApiError> {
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

    pub async fn upgrade_account(
        &self,
        origin: &Origin,
        token: &str,
        request: &UpgradeRequest,
    ) -> Result<Home, ApiError> {
        let response = self
            .0
            .post(origin.endpoint("/v1/account/upgrade"))
            .bearer_auth(token)
            .json(request)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
    }

    pub async fn home(&self, origin: &Origin, token: &str) -> Result<Home, ApiError> {
        let response = self
            .0
            .get(origin.endpoint("/v1/home"))
            .bearer_auth(token)
            .send()
            .await;
        Self::read(response, StatusCode::OK).await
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
        let message = response
            .json::<ErrorResponse>()
            .await
            .map(|error| error.message)
            .unwrap_or_default();
        Err(match (expected, status) {
            (StatusCode::CREATED, StatusCode::FORBIDDEN) => ApiError::InviteUnusable,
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
            (StatusCode::OK, StatusCode::BAD_REQUEST) => ApiError::InvalidInput,
            (StatusCode::OK, StatusCode::CONFLICT) if message.contains("already has") => {
                ApiError::AccountAlreadyUpgraded
            }
            (StatusCode::OK, StatusCode::CONFLICT) if message.contains("username") => {
                ApiError::UsernameTaken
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
}
