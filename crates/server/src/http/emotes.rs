use std::{io::Cursor, sync::Arc};

use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use uuid::Uuid;

use super::{
    ApiError, AppState, acquire_upload_slot, bearer_digest, read_limited_body,
    reject_oversized_content_length, require_admin,
};
use crate::store::EmoteCreateOutcome;

pub(crate) const MAX_EMOTE_BYTES: usize = 256 * 1024;
const MAX_EMOTE_DIMENSION: u32 = 256;
const MAX_EMOTE_ALLOC: u64 = 16 * 1024 * 1024;
const EMOTE_TOO_LARGE: &str = "That emote image is too large (256 KiB limit).";

#[derive(Deserialize)]
pub(crate) struct EmoteQuery {
    name: Option<String>,
}

fn valid_emote_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    (2..=32).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'_')
}

async fn authenticated_member(state: &AppState, headers: &HeaderMap) -> Result<Uuid, ApiError> {
    let digest = bearer_digest(headers).ok_or(ApiError::UNAUTHORIZED)?;
    let (membership_id, _) = ApiError::require_membership(
        state
            .store
            .authenticate(&digest)
            .await
            .map_err(|error| ApiError::database("authorize emote access", error))?,
    )?;
    Ok(membership_id)
}

fn validate_emote_image(bytes: &[u8]) -> Result<(Vec<u8>, String), ApiError> {
    if bytes.is_empty() {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "The emote image is empty.",
        ));
    }
    if bytes.len() > MAX_EMOTE_BYTES {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, EMOTE_TOO_LARGE));
    }
    let not_image = || {
        ApiError(
            StatusCode::BAD_REQUEST,
            "That file is not a supported image (PNG, JPEG, or WebP).",
        )
    };
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| not_image())?;
    let format = reader.format().ok_or_else(not_image)?;
    if !matches!(
        format,
        image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
    ) {
        return Err(not_image());
    }
    let (width, height) = reader.into_dimensions().map_err(|_| not_image())?;
    if width == 0 || height == 0 || width > MAX_EMOTE_DIMENSION || height > MAX_EMOTE_DIMENSION {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "That emote image is too large (256x256 limit).",
        ));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_EMOTE_DIMENSION);
    limits.max_image_height = Some(MAX_EMOTE_DIMENSION);
    limits.max_alloc = Some(MAX_EMOTE_ALLOC);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| not_image())?;
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|_| ApiError::INTERNAL)?;
    if png.len() > MAX_EMOTE_BYTES {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, EMOTE_TOO_LARGE));
    }
    let mut hasher = Sha256::new();
    hasher.update(&png);
    let hash = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((png, hash))
}

async fn validate_emote_upload(
    headers: &HeaderMap,
    body: Body,
) -> Result<(Vec<u8>, String), ApiError> {
    reject_oversized_content_length(headers, MAX_EMOTE_BYTES as u64, EMOTE_TOO_LARGE)?;
    let _slot = acquire_upload_slot().await?;
    let bytes = read_limited_body(body, MAX_EMOTE_BYTES as u64, EMOTE_TOO_LARGE).await?;
    tokio::task::spawn_blocking(move || validate_emote_image(&bytes))
        .await
        .map_err(|_| ApiError::INTERNAL)?
}

fn emote_response(png: Vec<u8>, hash: String) -> Response {
    let mut response = png.into_response();
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    headers.insert(
        header::ETAG,
        HeaderValue::from_str(&format!("\"{hash}\""))
            .unwrap_or_else(|_| HeaderValue::from_static("\"\"")),
    );
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=31536000, immutable"),
    );
    headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    response
}

pub(crate) async fn add_emote(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(query): Query<EmoteQuery>,
    body: Body,
) -> Result<impl IntoResponse, ApiError> {
    require_admin(&state, &headers).await?;
    let name = query.name.unwrap_or_default();
    if !valid_emote_name(&name) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Emote names must match [a-z][a-z0-9_]{1,31} (2–32 characters).",
        ));
    }
    let (png, hash) = validate_emote_upload(&headers, body).await?;
    match state
        .store
        .create_emote(&name, &png, &hash)
        .await
        .map_err(|error| ApiError::database("store the emote", error))?
    {
        EmoteCreateOutcome::Created(emote) => Ok((StatusCode::CREATED, Json(emote))),
        EmoteCreateOutcome::NameTaken => Err(ApiError(
            StatusCode::CONFLICT,
            "That emote name is already reserved.",
        )),
    }
}

pub(crate) async fn delete_emote(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    require_admin(&state, &headers).await?;
    let id = Uuid::parse_str(&id)
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "No active emote has that ID."))?;
    if !state
        .store
        .delete_emote(id)
        .await
        .map_err(|error| ApiError::database("delete the emote", error))?
    {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "No active emote has that ID.",
        ));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn get_emote(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    authenticated_member(&state, &headers).await?;
    let id = Uuid::parse_str(&id)
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "That emote is no longer available."))?;
    match state
        .store
        .emote(id)
        .await
        .map_err(|error| ApiError::database("load the emote", error))?
    {
        Some((png, hash)) => Ok(emote_response(png, hash)),
        None => Err(ApiError(
            StatusCode::NOT_FOUND,
            "That emote is no longer available.",
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Cursor, sync::Arc};

    use axum::extract::{Path, Query, State};
    use tokio::sync::broadcast;
    use voice_protocol::Emote;

    use crate::{
        http::{AppState, hash_password, text::TextState},
        secret::provided_digest,
        store::{MembershipAccess, Store},
    };

    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn headers(token: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(token) = token {
            headers.insert(
                header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
            );
        }
        headers
    }

    fn error_status<T>(result: Result<T, ApiError>) -> StatusCode {
        match result {
            Ok(_) => panic!("expected an error"),
            Err(error) => error.0,
        }
    }

    fn http_code() -> String {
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

    fn http_name(tag: &str) -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        format!("{tag}{}", (nanos + u128::from(sequence)) % 1_000_000)
    }

    #[test]
    fn validates_emote_names_and_images() {
        for valid in [
            "ab",
            "a_b",
            "a0",
            "alpha_1",
            "abcdefghijklmnopqrstuvwxyz123456",
        ] {
            assert!(valid_emote_name(valid), "{valid}");
        }
        for invalid in [
            "",
            "a",
            "A_b",
            "1ab",
            "_ab",
            "ab-c",
            "ab cd",
            "abcdefghijklmnopqrstuvwxyz1234567",
        ] {
            assert!(!valid_emote_name(invalid), "{invalid}");
        }
        let (normalized, hash) = validate_emote_image(&png(4, 4)).unwrap();
        assert!(normalized.starts_with(b"\x89PNG"));
        assert_eq!(hash.len(), 64);
        assert!(validate_emote_image(&png(256, 256)).is_ok());
        assert_eq!(
            error_status(validate_emote_image(&png(257, 1))),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            error_status(validate_emote_image(&Vec::<u8>::new())),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            error_status(validate_emote_image(&vec![1; MAX_EMOTE_BYTES + 1])),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([10, 20, 30, 255]),
        ))
        .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Jpeg)
        .unwrap();
        let (normalized, _) = validate_emote_image(&png_bytes).unwrap();
        assert!(normalized.starts_with(b"\x89PNG"));
        assert_eq!(
            error_status(validate_emote_image(b"not an image")),
            StatusCode::BAD_REQUEST
        );
    }

    async fn signup_member(state: &Arc<AppState>, tag: &str) -> (Uuid, String) {
        let invite = http_code();
        let token = http_code();
        let username = http_name(tag);
        let display = http_name("Display");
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
                &format!("{}key", display.to_lowercase()),
                username.clone(),
                &username,
                "$argon2id$test-hash".to_owned(),
            )
            .await
            .unwrap_or_else(|_| panic!("signup {tag}"));
        (home.membership.id.parse().unwrap(), token)
    }

    #[tokio::test]
    async fn emote_endpoints_home_catalog_reservation_and_unlimited_active() {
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
        state.store.clear_server_emotes().await.unwrap();
        let (alice, alice_token) = signup_member(&state, "emalice").await;
        let (bob, bob_token) = signup_member(&state, "embob").await;
        state.store.set_admin_by_id(alice, true).await.unwrap();

        assert_eq!(
            error_status(
                add_emote(
                    State(state.clone()),
                    headers(Some(&alice_token)),
                    Query(EmoteQuery {
                        name: Some("Bad".into())
                    }),
                    axum::body::Body::from(png(2, 2)),
                )
                .await
            ),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            error_status(
                add_emote(
                    State(state.clone()),
                    headers(Some(&alice_token)),
                    Query(EmoteQuery {
                        name: Some("party".into())
                    }),
                    axum::body::Body::from(b"not an image".to_vec()),
                )
                .await
            ),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            error_status(
                get_emote(
                    State(state.clone()),
                    headers(None),
                    Path(Uuid::new_v4().to_string()),
                )
                .await
            ),
            StatusCode::UNAUTHORIZED
        );

        let mut created = Vec::new();
        for (name, token) in [("zeta", &alice_token), ("alpha", &alice_token)] {
            let response = add_emote(
                State(state.clone()),
                headers(Some(token)),
                Query(EmoteQuery {
                    name: Some(name.into()),
                }),
                axum::body::Body::from(png(2, 2)),
            )
            .await
            .unwrap()
            .into_response();
            assert_eq!(response.status(), StatusCode::CREATED);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let emote: Emote = serde_json::from_slice(&body).unwrap();
            assert_eq!(emote.name, name);
            assert!(
                emote
                    .url
                    .starts_with(&format!("/v1/emotes/{}?v=", emote.id))
            );
            created.push(emote);
        }
        assert_eq!(
            error_status(
                add_emote(
                    State(state.clone()),
                    headers(Some(&bob_token)),
                    Query(EmoteQuery {
                        name: Some("nope".into())
                    }),
                    axum::body::Body::from(png(2, 2)),
                )
                .await
            ),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            error_status(
                add_emote(
                    State(state.clone()),
                    headers(Some(&alice_token)),
                    Query(EmoteQuery {
                        name: Some("alpha".into())
                    }),
                    axum::body::Body::from(png(2, 2)),
                )
                .await
            ),
            StatusCode::CONFLICT
        );

        let contents = match state
            .store
            .home(&provided_digest(&bob_token).unwrap())
            .await
            .unwrap()
        {
            MembershipAccess::Active(contents) => contents,
            _ => panic!("active home"),
        };
        let home = state.home(contents).await.unwrap();
        assert_eq!(
            home.emotes
                .iter()
                .map(|emote| emote.name.as_str())
                .collect::<Vec<_>>(),
            ["alpha", "zeta"]
        );
        assert!(home.emotes.iter().all(|emote| {
            emote
                .url
                .starts_with(&format!("/v1/emotes/{}?v=", emote.id))
        }));

        let alpha = &created[1];
        let response = get_emote(
            State(state.clone()),
            headers(Some(&bob_token)),
            Path(alpha.id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, max-age=31536000, immutable"
        );
        assert_eq!(
            response
                .headers()
                .get(header::HeaderName::from_static("x-content-type-options"))
                .unwrap(),
            "nosniff"
        );
        let etag = response
            .headers()
            .get(header::ETAG)
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        assert!(etag.starts_with('"') && etag.ends_with('"') && etag.len() == 66);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(body.starts_with(b"\x89PNG"));

        assert_eq!(
            error_status(
                delete_emote(
                    State(state.clone()),
                    headers(Some(&bob_token)),
                    Path(alpha.id.clone()),
                )
                .await
            ),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            delete_emote(
                State(state.clone()),
                headers(Some(&alice_token)),
                Path(alpha.id.clone()),
            )
            .await
            .unwrap(),
            StatusCode::NO_CONTENT
        );
        assert_eq!(
            state
                .store
                .emote_record(Uuid::parse_str(&alpha.id).unwrap())
                .await
                .unwrap(),
            Some((false, false))
        );
        assert_eq!(
            error_status(
                get_emote(
                    State(state.clone()),
                    headers(Some(&bob_token)),
                    Path(alpha.id.clone()),
                )
                .await
            ),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            error_status(
                add_emote(
                    State(state.clone()),
                    headers(Some(&alice_token)),
                    Query(EmoteQuery {
                        name: Some("alpha".into())
                    }),
                    axum::body::Body::from(png(2, 2)),
                )
                .await
            ),
            StatusCode::CONFLICT
        );
        let beta_response = add_emote(
            State(state.clone()),
            headers(Some(&alice_token)),
            Query(EmoteQuery {
                name: Some("beta".into()),
            }),
            axum::body::Body::from(png(2, 2)),
        )
        .await
        .unwrap()
        .into_response();
        assert_eq!(beta_response.status(), StatusCode::CREATED);
        let beta: Emote = serde_json::from_slice(
            &axum::body::to_bytes(beta_response.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();

        // More active emotes than the old 64 cap are allowed.
        let prefix = format!(
            "more{}",
            (Uuid::new_v4().simple().to_string())[..8].to_owned()
        );
        let mut active_ids = vec![created[0].id.clone(), beta.id.clone()];
        for index in 0..70 {
            let name = format!("{prefix}{index}");
            let response = add_emote(
                State(state.clone()),
                headers(Some(&alice_token)),
                Query(EmoteQuery { name: Some(name) }),
                axum::body::Body::from(png(2, 2)),
            )
            .await
            .unwrap()
            .into_response();
            assert_eq!(response.status(), StatusCode::CREATED);
            let emote: Emote = serde_json::from_slice(
                &axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap(),
            )
            .unwrap();
            active_ids.push(emote.id);
        }
        let extra = add_emote(
            State(state.clone()),
            headers(Some(&alice_token)),
            Query(EmoteQuery {
                name: Some(format!("{prefix}extra")),
            }),
            axum::body::Body::from(png(2, 2)),
        )
        .await
        .unwrap()
        .into_response();
        assert_eq!(extra.status(), StatusCode::CREATED);
        let extra: Emote = serde_json::from_slice(
            &axum::body::to_bytes(extra.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        active_ids.push(extra.id);
        let expected_active = active_ids.len();
        let contents = match state
            .store
            .home(&provided_digest(&bob_token).unwrap())
            .await
            .unwrap()
        {
            MembershipAccess::Active(contents) => contents,
            _ => panic!("active home"),
        };
        assert_eq!(
            state.home(contents).await.unwrap().emotes.len(),
            expected_active
        );
        let freed = active_ids.pop().unwrap();
        delete_emote(
            State(state.clone()),
            headers(Some(&alice_token)),
            Path(freed),
        )
        .await
        .unwrap();
        let replacement = add_emote(
            State(state.clone()),
            headers(Some(&alice_token)),
            Query(EmoteQuery {
                name: Some(format!("{prefix}d")),
            }),
            axum::body::Body::from(png(2, 2)),
        )
        .await
        .unwrap()
        .into_response();
        assert_eq!(replacement.status(), StatusCode::CREATED);
        for id in active_ids {
            let _ = delete_emote(State(state.clone()), headers(Some(&alice_token)), Path(id)).await;
        }
        let remaining: Emote = serde_json::from_slice(
            &axum::body::to_bytes(replacement.into_body(), usize::MAX)
                .await
                .unwrap(),
        )
        .unwrap();
        let _ = delete_emote(
            State(state.clone()),
            headers(Some(&alice_token)),
            Path(remaining.id),
        )
        .await;

        state.store.remove_member(bob).await.unwrap();
        assert_eq!(
            error_status(
                get_emote(
                    State(state.clone()),
                    headers(Some(&bob_token)),
                    Path(created[0].id.clone()),
                )
                .await
            ),
            StatusCode::GONE
        );
        state.store.clear_server_emotes().await.unwrap();
    }
}
