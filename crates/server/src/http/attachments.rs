use std::{io::Cursor, sync::Arc, time::Duration};

use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use tokio::time::{self, Instant, MissedTickBehavior};
use uuid::Uuid;
use voice_protocol::{AttachmentKind, AttachmentSettings};

use super::{
    ApiError, AppState, AttachmentLimits, MAX_MESSAGE_MAX_BYTES, MAX_STORAGE_MAX_BYTES,
    MAX_UPLOAD_MAX_BYTES, MIN_MESSAGE_MAX_BYTES, MIN_UPLOAD_MAX_BYTES, acquire_upload_slot,
    bearer_digest, read_limited_body, reject_oversized_content_length, require_admin,
};
use crate::store::{AttachmentFile, AttachmentTarget, UploadError};

const MAX_IMAGE_DIMENSION: u32 = 4096;
const DRAFT_CLEANUP_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Deserialize)]
pub(crate) struct UploadQuery {
    name: Option<String>,
}

struct ValidatedUpload {
    kind: AttachmentKind,
    media_type: &'static str,
    bytes: Vec<u8>,
    width: Option<u32>,
    height: Option<u32>,
    content_hash: String,
}

async fn authenticate(state: &AppState, headers: &HeaderMap) -> Result<Uuid, ApiError> {
    let digest = bearer_digest(headers).ok_or(ApiError::UNAUTHORIZED)?;
    let (member_id, _) = ApiError::require_membership(
        state
            .store
            .authenticate(&digest)
            .await
            .map_err(|error| ApiError::database("authorize attachment access", error))?,
    )?;
    Ok(member_id)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn normalize_declared(value: &str) -> Option<&'static str> {
    match value
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "image/png" => Some("image/png"),
        "image/jpeg" | "image/jpg" => Some("image/jpeg"),
        "image/webp" => Some("image/webp"),
        "audio/ogg" => Some("audio/ogg"),
        "audio/mpeg" | "audio/mp3" => Some("audio/mpeg"),
        "audio/wav" | "audio/x-wav" | "audio/wave" => Some("audio/wav"),
        "audio/flac" | "audio/x-flac" => Some("audio/flac"),
        "video/mp4" => Some("video/mp4"),
        "video/webm" => Some("video/webm"),
        "application/zip" | "application/x-zip-compressed" => Some("application/zip"),
        _ => None,
    }
}

fn vint_width(first: u8) -> Option<usize> {
    if first == 0 {
        return None;
    }
    let width = first.leading_zeros() as usize + 1;
    (width <= 8).then_some(width)
}

fn read_ebml_size(bytes: &[u8], position: &mut usize) -> Option<u64> {
    let first = *bytes.get(*position)?;
    let width = vint_width(first)?;
    if *position + width > bytes.len() {
        return None;
    }
    let mask = ((1_u16 << (8 - width)) - 1) as u8;
    let mut value = u64::from(first & mask);
    for &byte in &bytes[*position + 1..*position + width] {
        value = (value << 8) | u64::from(byte);
    }
    *position += width;
    Some(value)
}

fn read_ebml_id<'a>(bytes: &'a [u8], position: &mut usize) -> Option<&'a [u8]> {
    let first = *bytes.get(*position)?;
    let width = vint_width(first)?;
    if width > 4 || *position + width > bytes.len() {
        return None;
    }
    let start = *position;
    *position += width;
    Some(&bytes[start..*position])
}

fn is_webm(bytes: &[u8]) -> bool {
    if !bytes.starts_with(b"\x1a\x45\xdf\xa3") {
        return false;
    }
    let mut position = 4;
    let Some(header_size) = read_ebml_size(bytes, &mut position) else {
        return false;
    };
    let Ok(header_size) = usize::try_from(header_size) else {
        return false;
    };
    if header_size > 4096 {
        return false;
    }
    let Some(header_end) = position.checked_add(header_size) else {
        return false;
    };
    if header_end > bytes.len() {
        return false;
    }
    while position < header_end {
        let Some(id) = read_ebml_id(bytes, &mut position) else {
            return false;
        };
        let Some(size) = read_ebml_size(bytes, &mut position) else {
            return false;
        };
        let Ok(size) = usize::try_from(size) else {
            return false;
        };
        let Some(data_end) = position.checked_add(size) else {
            return false;
        };
        if data_end > header_end {
            return false;
        }
        if id == [0x42, 0x82] {
            let mut doctype = &bytes[position..data_end];
            while doctype.last() == Some(&0) {
                doctype = &doctype[..doctype.len() - 1];
            }
            return doctype == b"webm";
        }
        position = data_end;
    }
    false
}

fn is_mp4_video_brand(brand: &[u8]) -> bool {
    matches!(
        brand,
        b"isom"
            | b"iso2"
            | b"iso3"
            | b"iso4"
            | b"iso5"
            | b"iso6"
            | b"mp41"
            | b"mp42"
            | b"avc1"
            | b"dash"
            | b"M4V "
            | b"M4VH"
            | b"M4VP"
            | b"MSNV"
            | b"NDAS"
            | b"NDSC"
            | b"NDSH"
            | b"NDSM"
            | b"NDSP"
            | b"NDSS"
            | b"NDXC"
            | b"NDXH"
            | b"NDXM"
            | b"NDXP"
            | b"NDXS"
            | b"f4v "
    )
}

fn detect_media(bytes: &[u8]) -> Option<(AttachmentKind, &'static str)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some((AttachmentKind::Image, "image/png"))
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some((AttachmentKind::Image, "image/jpeg"))
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some((AttachmentKind::Image, "image/webp"))
    } else if bytes.starts_with(b"OggS") {
        Some((AttachmentKind::Audio, "audio/ogg"))
    } else if bytes.len() >= 2
        && (bytes.starts_with(b"ID3") || (bytes[0] == 0xff && (bytes[1] & 0xe0) == 0xe0))
    {
        Some((AttachmentKind::Audio, "audio/mpeg"))
    } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        Some((AttachmentKind::Audio, "audio/wav"))
    } else if bytes.starts_with(b"fLaC") {
        Some((AttachmentKind::Audio, "audio/flac"))
    } else if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" && is_mp4_video_brand(&bytes[8..12]) {
        Some((AttachmentKind::Video, "video/mp4"))
    } else if is_webm(bytes) {
        Some((AttachmentKind::Video, "video/webm"))
    } else if bytes.starts_with(b"PK\x03\x04")
        || bytes.starts_with(b"PK\x05\x06")
        || bytes.starts_with(b"PK\x06\x06")
        || bytes.starts_with(b"PK\x07\x08")
    {
        Some((AttachmentKind::File, "application/zip"))
    } else {
        None
    }
}

fn normalize_image(bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), ApiError> {
    let invalid = || {
        ApiError(
            StatusCode::BAD_REQUEST,
            "That image could not be read as PNG, JPEG, or WebP.",
        )
    };
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| invalid())?;
    let format = reader.format().ok_or_else(invalid)?;
    if !matches!(
        format,
        image::ImageFormat::Png | image::ImageFormat::Jpeg | image::ImageFormat::WebP
    ) {
        return Err(invalid());
    }
    let (width, height) = reader.into_dimensions().map_err(|_| invalid())?;
    if width > MAX_IMAGE_DIMENSION || height > MAX_IMAGE_DIMENSION {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "That image is too large (4096x4096 limit).",
        ));
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(256 * 1024 * 1024);
    let mut reader = image::ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits);
    let image = reader.decode().map_err(|_| invalid())?;
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|_| ApiError::INTERNAL)?;
    Ok((png, width, height))
}

const UPLOAD_TOO_LARGE: &str = "That file exceeds the server's upload size limit.";

fn upload_too_large() -> ApiError {
    ApiError(StatusCode::PAYLOAD_TOO_LARGE, UPLOAD_TOO_LARGE)
}

fn validate_upload(
    bytes: &[u8],
    declared: Option<&str>,
    max_bytes: u64,
) -> Result<ValidatedUpload, ApiError> {
    if bytes.is_empty() {
        return Err(ApiError(StatusCode::BAD_REQUEST, "The file is empty."));
    }
    if bytes.len() as u64 > max_bytes {
        return Err(upload_too_large());
    }
    let Some((kind, detected_media_type)) = detect_media(bytes) else {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "That file is not a supported image, audio, video, or ZIP archive.",
        ));
    };
    let Some(declared_media_type) = declared.and_then(normalize_declared) else {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Send a supported media type in Content-Type.",
        ));
    };
    if declared_media_type != detected_media_type {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "The file contents do not match its declared media type.",
        ));
    }
    match kind {
        AttachmentKind::Image => {
            let (png, width, height) = normalize_image(bytes)?;
            if png.len() as u64 > max_bytes {
                return Err(upload_too_large());
            }
            let content_hash = sha256_hex(&png);
            Ok(ValidatedUpload {
                kind,
                media_type: "image/png",
                bytes: png,
                width: Some(width),
                height: Some(height),
                content_hash,
            })
        }
        AttachmentKind::Audio | AttachmentKind::Video | AttachmentKind::File => {
            Ok(ValidatedUpload {
                kind,
                media_type: detected_media_type,
                bytes: bytes.to_vec(),
                width: None,
                height: None,
                content_hash: sha256_hex(bytes),
            })
        }
    }
}

fn sanitize_display_name(raw: Option<&str>) -> String {
    let Some(raw) = raw else {
        return "attachment".to_owned();
    };
    let last = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = last
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "attachment".to_owned()
    } else {
        trimmed.chars().take(200).collect()
    }
}

fn upload_error(error: UploadError) -> ApiError {
    match error {
        UploadError::MembershipRemoved => ApiError(
            StatusCode::UNAUTHORIZED,
            "That membership is no longer active.",
        ),
        UploadError::ChannelNotFound => {
            ApiError(StatusCode::NOT_FOUND, "No active text channel has that ID.")
        }
        UploadError::ChannelArchived => {
            ApiError(StatusCode::BAD_REQUEST, "This text channel is archived.")
        }
        UploadError::DirectUnavailable => ApiError(
            StatusCode::BAD_REQUEST,
            "This direct-message conversation is unavailable.",
        ),
        UploadError::StorageDisabled => ApiError(
            StatusCode::INSUFFICIENT_STORAGE,
            "Uploads are disabled on this server.",
        ),
        UploadError::StorageFull => ApiError(
            StatusCode::INSUFFICIENT_STORAGE,
            "This server has reached its attachment storage limit.",
        ),
        UploadError::Rejected(message) => ApiError(StatusCode::BAD_REQUEST, message),
        UploadError::Database(error) => ApiError::database("store the attachment", error),
    }
}

async fn upload(
    state: Arc<AppState>,
    headers: HeaderMap,
    target: AttachmentTarget,
    query: UploadQuery,
    body: axum::body::Body,
) -> Result<impl IntoResponse, ApiError> {
    let member_id = authenticate(&state, &headers).await?;
    let declared = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let limits = *state.attachments.read().unwrap();
    reject_oversized_content_length(&headers, limits.upload_max_bytes, UPLOAD_TOO_LARGE)?;
    let _slot = acquire_upload_slot().await?;
    let body = read_limited_body(body, limits.upload_max_bytes, UPLOAD_TOO_LARGE).await?;
    let max_bytes = limits.upload_max_bytes;
    let validated =
        tokio::task::spawn_blocking(move || validate_upload(&body, declared.as_deref(), max_bytes))
            .await
            .map_err(|_| ApiError::INTERNAL)??;
    let draft = state
        .store
        .create_attachment_draft(
            member_id,
            target,
            AttachmentFile {
                kind: validated.kind,
                display_name: sanitize_display_name(query.name.as_deref()),
                media_type: validated.media_type.to_owned(),
                bytes: validated.bytes,
                width: validated.width,
                height: validated.height,
                content_hash: validated.content_hash,
            },
            limits.storage_max_bytes,
        )
        .await
        .map_err(upload_error)?;
    Ok((StatusCode::CREATED, Json(draft)))
}

pub(crate) async fn upload_channel(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(channel_id): Path<String>,
    Query(query): Query<UploadQuery>,
    body: axum::body::Body,
) -> Result<impl IntoResponse, ApiError> {
    upload(
        state,
        headers,
        AttachmentTarget::Channel(channel_id),
        query,
        body,
    )
    .await
}

pub(crate) async fn upload_direct(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(conversation_id): Path<String>,
    Query(query): Query<UploadQuery>,
    body: axum::body::Body,
) -> Result<impl IntoResponse, ApiError> {
    upload(
        state,
        headers,
        AttachmentTarget::Direct(conversation_id),
        query,
        body,
    )
    .await
}

fn validate_attachment_settings(
    settings: AttachmentSettings,
) -> Result<AttachmentSettings, ApiError> {
    if !(MIN_UPLOAD_MAX_BYTES..=MAX_UPLOAD_MAX_BYTES).contains(&settings.upload_max_bytes) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "The per-file upload limit must be between 1024 and 268435456 bytes.",
        ));
    }
    if settings.storage_max_bytes > MAX_STORAGE_MAX_BYTES {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "The attachment storage limit must be between 0 and 1099511627776 bytes.",
        ));
    }
    if !(MIN_MESSAGE_MAX_BYTES..=MAX_MESSAGE_MAX_BYTES).contains(&settings.message_max_bytes) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "The message length limit must be between 256 and 1048576 UTF-8 bytes.",
        ));
    }
    Ok(settings)
}

pub(crate) async fn get_attachment_limits(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<Json<AttachmentSettings>, ApiError> {
    require_admin(&state, &headers).await?;
    let limits = *state.attachments.read().unwrap();
    Ok(Json(AttachmentSettings {
        upload_max_bytes: limits.upload_max_bytes,
        storage_max_bytes: limits.storage_max_bytes,
        message_max_bytes: limits.message_max_bytes,
    }))
}

pub(crate) async fn put_attachment_limits(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    request: Result<Json<AttachmentSettings>, axum::extract::rejection::JsonRejection>,
) -> Result<Json<AttachmentSettings>, ApiError> {
    require_admin(&state, &headers).await?;
    let Json(settings) = request.map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "Send upload_max_bytes, storage_max_bytes, and message_max_bytes as JSON.",
        )
    })?;
    let settings = validate_attachment_settings(settings)?;
    state
        .store
        .set_attachment_settings(&settings)
        .await
        .map_err(|error| ApiError::database("store the attachment limits", error))?;
    {
        let mut limits = state.attachments.write().unwrap();
        *limits = AttachmentLimits {
            upload_max_bytes: settings.upload_max_bytes,
            storage_max_bytes: settings.storage_max_bytes,
            message_max_bytes: settings.message_max_bytes,
        };
    }
    Ok(Json(settings))
}

pub(crate) async fn get_attachment(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response, ApiError> {
    let member_id = authenticate(&state, &headers).await?;
    let id = Uuid::parse_str(&id).map_err(|_| {
        ApiError(
            StatusCode::NOT_FOUND,
            "That attachment is no longer available.",
        )
    })?;
    let Some(file) = state
        .store
        .fetch_attachment(member_id, id, state.text.retention_days())
        .await
        .map_err(|error| ApiError::database("load the attachment", error))?
    else {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "That attachment is no longer available.",
        ));
    };
    let mut response = file.data.into_response();
    let response_headers = response.headers_mut();
    response_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_str(&file.media_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    response_headers.insert(
        header::HeaderName::from_static("x-content-type-options"),
        HeaderValue::from_static("nosniff"),
    );
    response_headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    response_headers.insert(
        header::ETAG,
        HeaderValue::from_str(&format!("\"{}\"", file.content_hash))
            .unwrap_or_else(|_| HeaderValue::from_static("\"\"")),
    );
    Ok(response)
}

pub(super) async fn prune_periodically(state: Arc<AppState>) {
    let mut interval = time::interval_at(
        Instant::now() + DRAFT_CLEANUP_INTERVAL,
        DRAFT_CLEANUP_INTERVAL,
    );
    interval.set_missed_tick_behavior(MissedTickBehavior::Skip);
    loop {
        interval.tick().await;
        if let Err(error) = state.store.prune_expired_attachment_drafts().await {
            eprintln!("Could not prune expired attachment drafts: {error}");
        }
    }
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

    fn noisy_rgb(width: u32, height: u32) -> image::RgbImage {
        let mut image = image::RgbImage::new(width, height);
        for (x, y, pixel) in image.enumerate_pixels_mut() {
            *pixel = image::Rgb([
                ((x * 17 + y * 31) % 251) as u8,
                ((x * 29 + y * 13) % 253) as u8,
                ((x * 7 + y * 47) % 255) as u8,
            ]);
        }
        image
    }

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        noisy_rgb(width, height)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
            .unwrap();
        bytes
    }

    fn jpeg_with_metadata(width: u32, height: u32) -> Vec<u8> {
        let jpeg = jpeg(width, height);
        let payload = b"Exif\0\0SECRET-METADATA";
        let mut marked = Vec::with_capacity(jpeg.len() + payload.len() + 4);
        marked.extend_from_slice(&jpeg[..2]);
        marked.extend_from_slice(&[0xff, 0xe1]);
        marked.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        marked.extend_from_slice(payload);
        marked.extend_from_slice(&jpeg[2..]);
        marked
    }

    fn webp(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        noisy_rgb(width, height)
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::WebP)
            .unwrap();
        bytes
    }

    #[test]
    fn validates_images_and_reencodes_png() {
        let validated = validate_upload(&png(4, 4), Some("image/png"), 1024 * 1024)
            .ok()
            .expect("valid png");
        assert_eq!(validated.kind, AttachmentKind::Image);
        assert_eq!(validated.media_type, "image/png");
        assert_eq!(validated.width, Some(4));
        assert_eq!(validated.height, Some(4));
        assert!(validated.bytes.starts_with(b"\x89PNG"));
        assert_eq!(validated.content_hash.len(), 64);

        let marked = jpeg_with_metadata(4, 3);
        let jpeg_validated = validate_upload(&marked, Some("image/jpeg"), 1024 * 1024)
            .ok()
            .expect("valid jpeg");
        assert_eq!(jpeg_validated.kind, AttachmentKind::Image);
        assert_eq!(jpeg_validated.media_type, "image/png");
        assert_eq!(jpeg_validated.width, Some(4));
        assert_eq!(jpeg_validated.height, Some(3));
        assert!(jpeg_validated.bytes.starts_with(b"\x89PNG"));
        assert!(
            !jpeg_validated
                .bytes
                .windows(b"SECRET-METADATA".len())
                .any(|window| window == b"SECRET-METADATA")
        );

        let webp_validated = validate_upload(&webp(5, 2), Some("image/webp"), 1024 * 1024)
            .ok()
            .expect("valid webp");
        assert_eq!(webp_validated.kind, AttachmentKind::Image);
        assert_eq!(webp_validated.media_type, "image/png");
        assert_eq!(webp_validated.width, Some(5));
        assert_eq!(webp_validated.height, Some(2));
        assert!(webp_validated.bytes.starts_with(b"\x89PNG"));
    }

    #[test]
    fn validates_audio_and_video_signatures_and_rejects_mismatches() {
        for (bytes, media_type) in [
            (b"OggS\x00\x02payload".as_slice(), "audio/ogg"),
            (b"ID3\x04payload".as_slice(), "audio/mpeg"),
            (b"RIFF\x24\x00\x00\x00WAVEfmt ", "audio/wav"),
            (b"fLaC\x00\x00\x00\x22", "audio/flac"),
            (b"\x00\x00\x00\x18ftypisom", "video/mp4"),
            (b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm", "video/webm"),
        ] {
            let validated = validate_upload(bytes, Some(media_type), 1024 * 1024)
                .ok()
                .expect("supported media");
            assert_eq!(validated.media_type, media_type);
            assert_eq!(validated.bytes, bytes);
        }
        assert_eq!(
            validate_upload(b"OggSdata", Some("video/mp4"), 1024)
                .err()
                .expect("mismatch")
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_upload(b"not media", Some("audio/ogg"), 1024)
                .err()
                .expect("unsupported")
                .0,
            StatusCode::BAD_REQUEST
        );
        for (bytes, declared) in [
            (b"\x00\x00\x00\x18ftypM4A ".as_slice(), "video/mp4"),
            (b"\x00\x00\x00\x18ftypheic", "video/mp4"),
            (b"\x00\x00\x00\x18ftypqt  ", "video/mp4"),
            (b"\x1a\x45\xdf\xa3\x8b\x42\x82\x88matroska", "video/webm"),
            (b"\x1a\x45\xdf\xa3\x9f\x42\x86\x81\x01webm", "video/webm"),
        ] {
            assert_eq!(
                validate_upload(bytes, Some(declared), 1024)
                    .err()
                    .expect("unsupported container")
                    .0,
                StatusCode::BAD_REQUEST
            );
        }
        assert_eq!(
            validate_upload(b"", Some("image/png"), 1024)
                .err()
                .expect("empty")
                .0,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn live_upload_body_limit_stops_oversized_chunks() {
        let accepted = read_limited_body(
            axum::body::Body::from(vec![1_u8; 1024]),
            1024,
            UPLOAD_TOO_LARGE,
        )
        .await
        .unwrap();
        assert_eq!(accepted.len(), 1024);
        assert_eq!(
            error_status(
                read_limited_body(
                    axum::body::Body::from(vec![1_u8; 1025]),
                    1024,
                    UPLOAD_TOO_LARGE,
                )
                .await
            ),
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }

    #[test]
    fn rejects_oversized_declared_content_length() {
        let mut headers = HeaderMap::new();
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from_static("1025"));
        assert_eq!(
            error_status(reject_oversized_content_length(
                &headers,
                1024,
                UPLOAD_TOO_LARGE
            )),
            StatusCode::PAYLOAD_TOO_LARGE
        );
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from_static("1024"));
        assert!(reject_oversized_content_length(&headers, 1024, UPLOAD_TOO_LARGE).is_ok());
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from_static("invalid"));
        assert!(reject_oversized_content_length(&headers, 1024, UPLOAD_TOO_LARGE).is_ok());
    }

    #[test]
    fn accepts_zip_archives_and_validates_admin_attachment_limits() {
        for declared in ["application/zip", "application/x-zip-compressed"] {
            let bytes = b"PK\x03\x04zip-payload";
            let validated = validate_upload(bytes, Some(declared), 1024)
                .ok()
                .expect("valid zip");
            assert_eq!(validated.kind, AttachmentKind::File);
            assert_eq!(validated.media_type, "application/zip");
            assert_eq!(validated.bytes, bytes);
            assert_eq!(validated.width, None);
            assert_eq!(validated.height, None);
        }
        assert_eq!(
            validate_upload(b"PK\x03\x04zip", Some("image/png"), 1024)
                .err()
                .expect("mismatch")
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_upload(b"PK\x03\x04zip", Some("application/zip"), 4)
                .err()
                .expect("too big")
                .0,
            StatusCode::PAYLOAD_TOO_LARGE
        );

        let valid = AttachmentSettings {
            upload_max_bytes: 256 * 1024 * 1024,
            storage_max_bytes: 1024 * 1024 * 1024 * 1024,
            message_max_bytes: 1048576,
        };
        assert_eq!(validate_attachment_settings(valid).unwrap(), valid);
        for invalid in [
            AttachmentSettings {
                upload_max_bytes: 1023,
                storage_max_bytes: 0,
                message_max_bytes: 4096,
            },
            AttachmentSettings {
                upload_max_bytes: 256 * 1024 * 1024 + 1,
                storage_max_bytes: 0,
                message_max_bytes: 4096,
            },
            AttachmentSettings {
                upload_max_bytes: 1024,
                storage_max_bytes: 1024 * 1024 * 1024 * 1024 + 1,
                message_max_bytes: 4096,
            },
            AttachmentSettings {
                upload_max_bytes: 1024,
                storage_max_bytes: 1024,
                message_max_bytes: 255,
            },
            AttachmentSettings {
                upload_max_bytes: 1024,
                storage_max_bytes: 1024,
                message_max_bytes: 1048577,
            },
        ] {
            assert_eq!(
                error_status(validate_attachment_settings(invalid)),
                StatusCode::BAD_REQUEST
            );
        }
    }

    #[test]
    fn enforces_image_size_limits_and_sanitizes_filenames() {
        assert_eq!(
            validate_upload(&png(4097, 1), Some("image/png"), 1024 * 1024 * 3)
                .err()
                .expect("too wide")
                .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            validate_upload(&png(1, 1), Some("image/png"), 1)
                .err()
                .expect("too big")
                .0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        let noisy_jpeg = jpeg(64, 64);
        let png_size = normalize_image(&noisy_jpeg)
            .ok()
            .expect("jpeg decodes")
            .0
            .len();
        assert!(png_size > noisy_jpeg.len());
        assert_eq!(
            validate_upload(&noisy_jpeg, Some("image/jpeg"), noisy_jpeg.len() as u64)
                .err()
                .expect("reencoded image exceeds limit")
                .0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
        assert_eq!(
            sanitize_display_name(Some("../../secret.png")),
            "secret.png"
        );
        assert_eq!(sanitize_display_name(Some("a\\b/ok\n.txt")), "ok.txt");
        assert_eq!(sanitize_display_name(Some("   ")), "attachment");
        assert_eq!(sanitize_display_name(None), "attachment");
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

    fn request_headers(token: Option<&str>, content_type: Option<&str>) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Some(token) = token {
            headers.insert(
                header::AUTHORIZATION,
                HeaderValue::from_str(&format!("Bearer {token}")).unwrap(),
            );
        }
        if let Some(content_type) = content_type {
            headers.insert(
                header::CONTENT_TYPE,
                HeaderValue::from_str(content_type).unwrap(),
            );
        }
        headers
    }

    #[tokio::test]
    async fn upload_and_fetch_endpoints_validate_auth_content_and_archives() {
        use axum::extract::{Path, Query, State};
        use tokio::sync::broadcast;
        use voice_protocol::{AttachmentDraft, ChannelKind};

        use crate::http::{AppState, hash_password, text::TextState};
        use crate::secret::provided_digest;
        use crate::store::Store;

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
            attachments: std::sync::RwLock::new(crate::http::AttachmentLimits {
                upload_max_bytes: 1024,
                storage_max_bytes: 1 << 40,
                message_max_bytes: 4096,
            }),
            previews: crate::previews::PreviewConfig::disabled(),
            hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            dummy_hash: hash_password("voice-dummy-password-for-timing")
                .map(|_| String::new())
                .unwrap_or_default(),
        });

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

        let (alice, alice_token) = signup_member(&state, "attalice").await;
        let (bob, bob_token) = signup_member(&state, "attbob").await;
        let (_carol, carol_token) = signup_member(&state, "attcarol").await;
        let channel = state
            .store
            .create_channel(&http_name("attach"), ChannelKind::Text)
            .await
            .unwrap();

        assert_eq!(
            error_status(
                get_attachment_limits(
                    State(state.clone()),
                    request_headers(Some(&bob_token), None),
                )
                .await,
            ),
            StatusCode::FORBIDDEN
        );
        state.store.set_admin_by_id(alice, true).await.unwrap();
        let updated = AttachmentSettings {
            upload_max_bytes: 2048,
            storage_max_bytes: 4096,
            message_max_bytes: 8192,
        };
        assert_eq!(
            put_attachment_limits(
                State(state.clone()),
                request_headers(Some(&alice_token), Some("application/json")),
                Ok(Json(updated)),
            )
            .await
            .unwrap()
            .0,
            updated
        );
        assert_eq!(
            get_attachment_limits(
                State(state.clone()),
                request_headers(Some(&alice_token), None),
            )
            .await
            .unwrap()
            .0,
            updated
        );
        assert_eq!(state.attachments.read().unwrap().upload_max_bytes, 2048);
        assert_eq!(state.attachments.read().unwrap().storage_max_bytes, 4096);
        assert_eq!(state.attachments.read().unwrap().message_max_bytes, 8192);
        let _ = put_attachment_limits(
            State(state.clone()),
            request_headers(Some(&alice_token), Some("application/json")),
            Ok(Json(AttachmentSettings {
                upload_max_bytes: 1024,
                storage_max_bytes: 1 << 40,
                message_max_bytes: 4096,
            })),
        )
        .await
        .unwrap();

        assert_eq!(
            error_status(
                upload_channel(
                    State(state.clone()),
                    request_headers(None, Some("image/png")),
                    Path(channel.id.clone()),
                    Query(UploadQuery { name: None }),
                    axum::body::Body::from(png(2, 2)),
                )
                .await,
            ),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            error_status(
                upload_channel(
                    State(state.clone()),
                    request_headers(Some(&alice_token), None),
                    Path(channel.id.clone()),
                    Query(UploadQuery { name: None }),
                    axum::body::Body::from(png(2, 2)),
                )
                .await,
            ),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            error_status(
                upload_channel(
                    State(state.clone()),
                    request_headers(Some(&alice_token), Some("audio/ogg")),
                    Path(channel.id.clone()),
                    Query(UploadQuery { name: None }),
                    axum::body::Body::from(png(2, 2)),
                )
                .await,
            ),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            error_status(
                upload_channel(
                    State(state.clone()),
                    request_headers(Some(&alice_token), Some("image/png")),
                    Path(channel.id.clone()),
                    Query(UploadQuery { name: None }),
                    axum::body::Body::empty(),
                )
                .await,
            ),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            error_status(
                upload_channel(
                    State(state.clone()),
                    request_headers(Some(&alice_token), Some("image/png")),
                    Path(channel.id.clone()),
                    Query(UploadQuery { name: None }),
                    axum::body::Body::from(vec![0_u8; 1025]),
                )
                .await,
            ),
            StatusCode::PAYLOAD_TOO_LARGE
        );

        let response = upload_channel(
            State(state.clone()),
            request_headers(Some(&alice_token), Some("image/png")),
            Path(channel.id.clone()),
            Query(UploadQuery {
                name: Some("../../pic.png".into()),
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
        let draft: AttachmentDraft = serde_json::from_slice(&body).unwrap();
        assert_eq!(draft.name, "pic.png");
        assert_eq!(draft.media_type, "image/png");
        assert_eq!(draft.width, Some(2));
        assert_eq!(draft.height, Some(2));

        assert_eq!(
            error_status(
                get_attachment(
                    State(state.clone()),
                    request_headers(Some(&alice_token), None),
                    Path(draft.id.clone()),
                )
                .await,
            ),
            StatusCode::NOT_FOUND
        );
        let sent = state
            .store
            .send_text(
                alice,
                &channel.id,
                &Uuid::new_v4().to_string(),
                String::new(),
                None,
                &[],
                &[draft.id.clone()],
                None,
            )
            .await
            .unwrap()
            .expect("attachment message");
        assert_eq!(sent.attachments.len(), 1);

        let response = get_attachment(
            State(state.clone()),
            request_headers(Some(&bob_token), None),
            Path(draft.id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/png"
        );
        assert_eq!(
            response
                .headers()
                .get(header::HeaderName::from_static("x-content-type-options"))
                .unwrap(),
            "nosniff"
        );
        assert_eq!(
            response.headers().get(header::CACHE_CONTROL).unwrap(),
            "private, no-store"
        );
        assert!(response.headers().get(header::ETAG).is_some());
        let fetched = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(fetched.starts_with(b"\x89PNG"));

        let zip_bytes = b"PK\x03\x04zip-bytes".to_vec();
        let response = upload_channel(
            State(state.clone()),
            request_headers(Some(&alice_token), Some("application/x-zip-compressed")),
            Path(channel.id.clone()),
            Query(UploadQuery {
                name: Some("bundle.zip".into()),
            }),
            axum::body::Body::from(zip_bytes.clone()),
        )
        .await
        .unwrap()
        .into_response();
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let zip_draft: AttachmentDraft = serde_json::from_slice(&body).unwrap();
        assert_eq!(zip_draft.kind, voice_protocol::AttachmentKind::File);
        assert_eq!(zip_draft.media_type, "application/zip");
        assert_eq!(zip_draft.name, "bundle.zip");
        state
            .store
            .send_text(
                alice,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "zip upload".to_owned(),
                None,
                &[],
                &[zip_draft.id.clone()],
                None,
            )
            .await
            .unwrap();
        let zip_response = get_attachment(
            State(state.clone()),
            request_headers(Some(&bob_token), None),
            Path(zip_draft.id),
        )
        .await
        .unwrap();
        assert_eq!(
            zip_response.headers().get(header::CONTENT_TYPE).unwrap(),
            "application/zip"
        );
        let fetched_zip = axum::body::to_bytes(zip_response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(fetched_zip.as_ref(), zip_bytes.as_slice());

        assert!(
            state
                .store
                .set_channel_archived(Uuid::parse_str(&channel.id).unwrap(), true)
                .await
                .unwrap()
                .is_some()
        );
        assert_eq!(
            error_status(
                upload_channel(
                    State(state.clone()),
                    request_headers(Some(&alice_token), Some("image/png")),
                    Path(channel.id.clone()),
                    Query(UploadQuery { name: None }),
                    axum::body::Body::from(png(2, 2)),
                )
                .await,
            ),
            StatusCode::BAD_REQUEST
        );
        let retained = get_attachment(
            State(state.clone()),
            request_headers(Some(&bob_token), None),
            Path(draft.id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(retained.status(), StatusCode::OK);

        let conversation = state
            .store
            .open_direct_conversation(alice, &bob.to_string(), None)
            .await
            .unwrap();
        let response = upload_direct(
            State(state.clone()),
            request_headers(Some(&alice_token), Some("image/png")),
            Path(conversation.id.clone()),
            Query(UploadQuery {
                name: Some("dm.png".into()),
            }),
            axum::body::Body::from(png(1, 1)),
        )
        .await
        .unwrap()
        .into_response();
        assert_eq!(response.status(), StatusCode::CREATED);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let dm_draft: AttachmentDraft = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            error_status(
                get_attachment(
                    State(state.clone()),
                    request_headers(Some(&bob_token), None),
                    Path(dm_draft.id.clone()),
                )
                .await,
            ),
            StatusCode::NOT_FOUND
        );
        state
            .store
            .send_direct(
                alice,
                &conversation.id,
                &Uuid::new_v4().to_string(),
                String::new(),
                None,
                &[dm_draft.id.clone()],
                None,
            )
            .await
            .unwrap()
            .expect("direct attachment message");
        let allowed = get_attachment(
            State(state.clone()),
            request_headers(Some(&bob_token), None),
            Path(dm_draft.id.clone()),
        )
        .await
        .unwrap();
        assert_eq!(allowed.status(), StatusCode::OK);
        assert_eq!(
            error_status(
                get_attachment(
                    State(state.clone()),
                    request_headers(Some(&carol_token), None),
                    Path(dm_draft.id),
                )
                .await,
            ),
            StatusCode::NOT_FOUND
        );
    }
}
