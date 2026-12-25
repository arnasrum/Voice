use std::sync::Arc;

use axum::{
    Json,
    extract::{State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use voice_protocol::{CreateInviteRequest, CreatedInvite};

use super::{ApiError, AppState, require_admin};
use crate::secret::Secret;

/// Longest invite lifetime accepted by the HTTP API (30 days).
pub(crate) const MAX_INVITE_HOURS: i32 = 24 * 30;

pub(crate) async fn create(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request: Result<Json<CreateInviteRequest>, JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin(&state, &headers).await?;
    let Json(request) = request.map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "Send an invite duration in hours as JSON.",
        )
    })?;
    if !(1..=MAX_INVITE_HOURS).contains(&request.expires_in_hours) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Invite expiry must be between 1 and 720 hours.",
        ));
    }
    let secret = Secret::generate().map_err(|_| ApiError::INTERNAL)?;
    let id = state
        .store
        .create_invite(&secret.digest, request.expires_in_hours)
        .await
        .map_err(|error| ApiError::database("create the invite", error))?;
    Ok((
        StatusCode::CREATED,
        Json(CreatedInvite {
            id: id.to_string(),
            code: secret.value,
            expires_in_hours: request.expires_in_hours,
        }),
    ))
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;
    use voice_protocol::CreateInviteRequest;

    use super::*;
    use crate::{
        http::{AppState, hash_password, text::TextState},
        secret::provided_digest,
        store::Store,
    };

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
        let url = std::env::var("DATABASE_URL").ok()?;
        let store = Store::connect(&url).await.ok()?;
        Some(Arc::new(AppState {
            store,
            server_name: "test".to_owned(),
            text: TextState::new(None, tokio::sync::broadcast::channel(64).0),
            voice: None,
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

    #[tokio::test]
    async fn admin_invite_creation_requires_admin_and_issues_a_usable_code() {
        let Some(state) = test_state().await else {
            return;
        };
        let (admin, admin_token) = member(&state, "invadmin").await;
        let (_member, member_token) = member(&state, "invmember").await;

        assert_eq!(
            response(
                create(
                    State(state.clone()),
                    HeaderMap::new(),
                    Ok(Json(CreateInviteRequest {
                        expires_in_hours: 24
                    })),
                )
                .await,
            )
            .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            response(
                create(
                    State(state.clone()),
                    test_bearer(&member_token),
                    Ok(Json(CreateInviteRequest {
                        expires_in_hours: 24
                    })),
                )
                .await,
            )
            .status(),
            StatusCode::FORBIDDEN
        );

        state.store.set_admin_by_id(admin, true).await.unwrap();
        for bad in [0, -1, MAX_INVITE_HOURS + 1] {
            assert_eq!(
                response(
                    create(
                        State(state.clone()),
                        test_bearer(&admin_token),
                        Ok(Json(CreateInviteRequest {
                            expires_in_hours: bad,
                        })),
                    )
                    .await,
                )
                .status(),
                StatusCode::BAD_REQUEST
            );
        }
        let created = response(
            create(
                State(state.clone()),
                test_bearer(&admin_token),
                Ok(Json(CreateInviteRequest {
                    expires_in_hours: 168,
                })),
            )
            .await,
        );
        assert_eq!(created.status(), StatusCode::CREATED);
        let created: CreatedInvite = json_body(created).await;
        assert!(Uuid::parse_str(&created.id).is_ok());
        assert_eq!(created.code.len(), 43);
        assert_eq!(created.expires_in_hours, 168);
        assert!(
            state
                .store
                .invite_usable(&provided_digest(&created.code).unwrap())
                .await
                .unwrap()
        );

        // Revoking admin access takes effect immediately on the existing session.
        state.store.set_admin_by_id(admin, false).await.unwrap();
        assert_eq!(
            response(
                create(
                    State(state.clone()),
                    test_bearer(&admin_token),
                    Ok(Json(CreateInviteRequest {
                        expires_in_hours: 24
                    })),
                )
                .await,
            )
            .status(),
            StatusCode::FORBIDDEN
        );
    }
}
