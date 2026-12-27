use std::{io::Cursor, sync::Arc};

use axum::{
    Json,
    body::Body,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use sha2::{Digest as _, Sha256};
use uuid::Uuid;
use voice_protocol::ServerTheme;

use super::{
    ApiError, AppState, acquire_upload_slot, bearer_digest, read_limited_body,
    reject_oversized_content_length, require_admin,
};
use crate::store::DatabaseError;

pub(crate) const MAX_IMAGE_BYTES: usize = 2 * 1024 * 1024;
const MAX_DIMENSION: u32 = 1024;
const IMAGE_TOO_LARGE: &str = "That image is too large (2 MiB limit).";

async fn authenticated_member(state: &AppState, headers: &HeaderMap) -> Result<Uuid, ApiError> {
    let digest = bearer_digest(headers).ok_or(ApiError::UNAUTHORIZED)?;
    let (membership_id, _) = ApiError::require_membership(
        state
            .store
            .authenticate(&digest)
            .await
            .map_err(|error| ApiError::database("authorize the request", error))?,
    )?;
    Ok(membership_id)
}

/// Decode an uploaded image, enforce the size/dimension limits, and
/// re-encode it as PNG (stripping metadata). Returns the PNG bytes and the
/// SHA-256 hex hash of those bytes.
fn validate_image(bytes: &[u8]) -> Result<(Vec<u8>, String), ApiError> {
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, IMAGE_TOO_LARGE));
    }
    let not_image = || {
        ApiError(
            StatusCode::BAD_REQUEST,
            "That file is not a supported image (PNG, JPEG, or WebP).",
        )
    };
    // Read dimensions from the header before decoding anything, and cap
    // decoder allocations, so a small file cannot force a huge decode.
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| not_image())?;
    let format = reader.format().ok_or_else(not_image)?;
    let (width, height) = reader.into_dimensions().map_err(|_| not_image())?;
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "That image is too large (1024x1024 limit).",
        ));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    limits.max_alloc = Some(64 * 1024 * 1024);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| not_image())?;
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|_| ApiError::INTERNAL)?;
    let mut hasher = Sha256::new();
    hasher.update(&png);
    let hash = hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok((png, hash))
}

async fn validate_image_upload(
    headers: &HeaderMap,
    body: Body,
) -> Result<(Vec<u8>, String), ApiError> {
    reject_oversized_content_length(headers, MAX_IMAGE_BYTES as u64, IMAGE_TOO_LARGE)?;
    let _slot = acquire_upload_slot().await?;
    let bytes = read_limited_body(body, MAX_IMAGE_BYTES as u64, IMAGE_TOO_LARGE).await?;
    tokio::task::spawn_blocking(move || validate_image(&bytes))
        .await
        .map_err(|_| ApiError::INTERNAL)?
}

fn image_response(png: Vec<u8>, hash: String) -> Response {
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
    response
}

pub(crate) async fn put_avatar(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, ApiError> {
    let membership_id = authenticated_member(&state, &headers).await?;
    let (png, hash) = validate_image_upload(&headers, body).await?;
    let stored = state
        .store
        .set_avatar(membership_id, &png, &hash)
        .await
        .map_err(|error: DatabaseError| ApiError::database("store the thumbnail", error))?;
    if !stored {
        return Err(ApiError::UNAUTHORIZED);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn delete_avatar(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let membership_id = authenticated_member(&state, &headers).await?;
    let cleared = state
        .store
        .clear_avatar(membership_id)
        .await
        .map_err(|error: DatabaseError| ApiError::database("clear the thumbnail", error))?;
    if !cleared {
        return Err(ApiError::UNAUTHORIZED);
    }
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn get_avatar(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(membership_id): Path<Uuid>,
) -> Result<Response, ApiError> {
    authenticated_member(&state, &headers).await?;
    match state
        .store
        .member_avatar(membership_id)
        .await
        .map_err(|error: DatabaseError| ApiError::database("load the thumbnail", error))?
    {
        Some((png, hash)) => Ok(image_response(png, hash)),
        None => Err(ApiError(
            StatusCode::NOT_FOUND,
            "That member has no thumbnail.",
        )),
    }
}

pub(crate) async fn put_server_icon(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: Body,
) -> Result<StatusCode, ApiError> {
    require_admin(&state, &headers).await?;
    let (png, hash) = validate_image_upload(&headers, body).await?;
    state
        .store
        .set_server_icon(&png, &hash)
        .await
        .map_err(|error: DatabaseError| ApiError::database("store the server icon", error))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn delete_server_icon(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_admin(&state, &headers).await?;
    state
        .store
        .clear_server_icon()
        .await
        .map_err(|error: DatabaseError| ApiError::database("clear the server icon", error))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn get_server_icon(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    authenticated_member(&state, &headers).await?;
    match state
        .store
        .server_icon()
        .await
        .map_err(|error: DatabaseError| ApiError::database("load the server icon", error))?
    {
        Some((png, hash)) => Ok(image_response(png, hash)),
        None => Err(ApiError(StatusCode::NOT_FOUND, "This server has no icon.")),
    }
}

fn valid_color(color: &str) -> bool {
    color.len() == 7
        && color.starts_with('#')
        && color[1..].bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) async fn put_server_theme(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request: Result<Json<ServerTheme>, axum::extract::rejection::JsonRejection>,
) -> Result<impl IntoResponse, ApiError> {
    require_admin(&state, &headers).await?;
    let Json(mut theme) = request.map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "Send a theme with accent, background, surface, and text colors as JSON.",
        )
    })?;
    for color in [
        &mut theme.accent,
        &mut theme.background,
        &mut theme.surface,
        &mut theme.text,
    ] {
        if !valid_color(color) {
            return Err(ApiError(
                StatusCode::BAD_REQUEST,
                "Theme colors must be #rrggbb hex values.",
            ));
        }
        color.make_ascii_lowercase();
    }
    state
        .store
        .set_theme(&theme)
        .await
        .map_err(|error: DatabaseError| ApiError::database("store the theme", error))?;
    Ok(Json(theme))
}

pub(crate) async fn delete_server_theme(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    require_admin(&state, &headers).await?;
    state
        .store
        .clear_theme()
        .await
        .map_err(|error: DatabaseError| ApiError::database("clear the theme", error))?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn valid_images_reencode_to_png_with_hash() {
        let (bytes, hash) = validate_image(&png(4, 4)).ok().expect("valid image");
        assert!(bytes.starts_with(b"\x89PNG"));
        assert_eq!(hash.len(), 64);
        // JPEG inputs are accepted and normalized to PNG.
        let mut jpeg = Vec::new();
        image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([200, 100, 50, 255]),
        ))
        .write_to(&mut Cursor::new(&mut jpeg), image::ImageFormat::Jpeg)
        .unwrap();
        let (bytes, _) = validate_image(&jpeg).ok().expect("valid jpeg");
        assert!(bytes.starts_with(b"\x89PNG"));
    }

    #[test]
    fn oversized_and_non_image_uploads_are_rejected() {
        let too_big = vec![0u8; MAX_IMAGE_BYTES + 1];
        assert_eq!(
            validate_image(&too_big).unwrap_err().0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            validate_image(b"not an image").unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_image(&png(MAX_DIMENSION + 1, 1)).unwrap_err().0,
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn webp_images_are_accepted_and_normalized() {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            3,
            3,
            image::Rgba([1, 2, 3, 255]),
        ));
        let mut webp = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut webp), image::ImageFormat::WebP)
            .unwrap();
        let (bytes, _) = validate_image(&webp).ok().expect("valid webp");
        assert!(bytes.starts_with(b"\x89PNG"));
    }

    #[test]
    fn theme_colors_must_be_rrggbb_hex() {
        assert!(valid_color("#1a2B3c"));
        assert!(!valid_color("1a2b3c"));
        assert!(!valid_color("#12345"));
        assert!(!valid_color("#1234567"));
        assert!(!valid_color("#gggggg"));
        assert!(!valid_color("red"));
    }

    fn key(value: &str) -> String {
        use caseless::Caseless;
        use unicode_normalization::UnicodeNormalization;
        value.nfd().default_case_fold().nfc().collect()
    }

    fn unique(tag: &str) -> String {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        format!("{tag}{}", nanos % 1_000_000)
    }

    fn code() -> String {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
        let value = nanos
            .wrapping_mul(1_000_003)
            .wrapping_add(u128::from(sequence));
        format!("{:0>43}", value)
    }

    fn bearer(token: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            axum::http::HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
        );
        headers
    }

    #[tokio::test]
    async fn handlers_enforce_auth_and_serve_images() {
        use axum::extract::State;
        use tokio::sync::broadcast;

        use crate::{
            http::{AppState, hash_password, text::TextState},
            secret::provided_digest,
            store::Store,
        };

        let Some(url) = std::env::var("DATABASE_URL").ok() else {
            return;
        };
        let Some(store) = Store::connect(&url).await.ok() else {
            return;
        };
        store.clear_server_icon().await.unwrap();
        store.clear_theme().await.unwrap();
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

        async fn signup_member(state: &Arc<AppState>, tag: &str) -> (Uuid, String) {
            let invite = code();
            let token = code();
            let username = unique(tag);
            let display = unique("Display");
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
                    &key(&display),
                    username.clone(),
                    &key(&username),
                    "$argon2id$test-hash".to_owned(),
                )
                .await
                .unwrap_or_else(|_| panic!("signup {tag}"));
            (home.membership.id.parse().unwrap(), token)
        }

        let (alice, alice_token) = signup_member(&state, "alice").await;
        let (bob, bob_token) = signup_member(&state, "bobup").await;
        state.store.set_admin_by_id(alice, true).await.unwrap();

        // Anonymous upload is rejected; a member's upload succeeds and is
        // served to other members with cache headers.
        assert_eq!(
            put_avatar(
                State(state.clone()),
                HeaderMap::new(),
                Body::from(b"x".to_vec()),
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::UNAUTHORIZED
        );
        let mut oversized = bearer(&bob_token);
        oversized.insert(
            header::CONTENT_LENGTH,
            HeaderValue::from_str(&(MAX_IMAGE_BYTES + 1).to_string()).unwrap(),
        );
        assert_eq!(
            put_avatar(State(state.clone()), oversized, Body::from(Vec::new()))
                .await
                .unwrap_err()
                .0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let png = png(4, 4);
        assert_eq!(
            put_avatar(
                State(state.clone()),
                bearer(&bob_token),
                Body::from(png.clone()),
            )
            .await
            .unwrap(),
            StatusCode::NO_CONTENT
        );
        // Invalid bytes are rejected and store nothing new.
        assert_eq!(
            put_avatar(
                State(state.clone()),
                bearer(&bob_token),
                Body::from(b"junk".to_vec()),
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::BAD_REQUEST
        );
        let served = get_avatar(State(state.clone()), bearer(&alice_token), Path(bob))
            .await
            .unwrap();
        assert_eq!(served.status(), StatusCode::OK);
        let etag = served.headers()[axum::http::header::ETAG].to_str().unwrap();
        assert!(etag.starts_with('"') && etag.ends_with('"') && etag.len() == 66);
        assert!(
            served.headers()[axum::http::header::CACHE_CONTROL]
                .to_str()
                .unwrap()
                .contains("immutable")
        );
        let body = axum::body::to_bytes(served.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(body.starts_with(b"\x89PNG"));
        assert_eq!(
            get_avatar(
                State(state.clone()),
                bearer(&alice_token),
                Path(Uuid::nil()),
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            delete_avatar(State(state.clone()), bearer(&bob_token))
                .await
                .unwrap(),
            StatusCode::NO_CONTENT
        );
        assert!(
            get_avatar(State(state.clone()), bearer(&alice_token), Path(bob))
                .await
                .is_err()
        );

        // Server icon/theme are admin-only.
        assert_eq!(
            put_server_icon(
                State(state.clone()),
                bearer(&bob_token),
                Body::from(png.clone()),
            )
            .await
            .unwrap_err()
            .0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            put_server_icon(State(state.clone()), bearer(&alice_token), Body::from(png),)
                .await
                .unwrap(),
            StatusCode::NO_CONTENT
        );
        let icon = get_server_icon(State(state.clone()), bearer(&bob_token))
            .await
            .unwrap();
        assert_eq!(icon.status(), StatusCode::OK);

        let theme = ServerTheme {
            accent: "#FF8800".to_owned(),
            background: "#101010".to_owned(),
            surface: "#202020".to_owned(),
            text: "#EEEEEE".to_owned(),
        };
        assert_eq!(
            put_server_theme(
                State(state.clone()),
                bearer(&bob_token),
                Ok(Json(theme.clone())),
            )
            .await
            .err()
            .expect("rejected")
            .0,
            StatusCode::FORBIDDEN
        );
        let bad = ServerTheme {
            accent: "orange".to_owned(),
            ..theme.clone()
        };
        assert_eq!(
            put_server_theme(State(state.clone()), bearer(&alice_token), Ok(Json(bad)),)
                .await
                .err()
                .expect("rejected")
                .0,
            StatusCode::BAD_REQUEST
        );
        let applied = put_server_theme(State(state.clone()), bearer(&alice_token), Ok(Json(theme)))
            .await
            .unwrap()
            .into_response();
        assert_eq!(applied.status(), StatusCode::OK);
        let applied_body = axum::body::to_bytes(applied.into_body(), usize::MAX)
            .await
            .unwrap();
        let applied_theme: ServerTheme = serde_json::from_slice(&applied_body).unwrap();
        assert_eq!(applied_theme.accent, "#ff8800");
        assert_eq!(
            delete_server_theme(State(state.clone()), bearer(&alice_token))
                .await
                .unwrap(),
            StatusCode::NO_CONTENT
        );
        state.store.clear_server_icon().await.unwrap();
    }
}
