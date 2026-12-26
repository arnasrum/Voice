use caseless::Caseless;
use unicode_normalization::UnicodeNormalization;

use super::{
    AdminOutcome, AttachmentTarget, ChangeNameOutcome, HomeContents, MembershipAccess,
    ResetOutcome, SignupError, Store, TextError, UpgradeOutcome, UploadError,
};
use crate::secret::{Digest, provided_digest};
use uuid::Uuid;

mod administration;
mod attachments;
mod direct_messages;
mod link_previews;
mod memberships;
mod read_markers;
mod text_messages;

fn key(value: &str) -> String {
    value.nfd().default_case_fold().nfc().collect()
}

fn digest(code: &str) -> Digest {
    provided_digest(code).expect("43-character test code")
}

fn unique_code() -> String {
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

fn unique_name(tag: &str) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let value = nanos
        .wrapping_mul(1_000_003)
        .wrapping_add(u128::from(sequence))
        % 10_000_000_000_000_000_000;
    format!("{tag}{value:019}")
}

async fn signup(
    store: &Store,
    invite: &str,
    token: &str,
    username: &str,
    display_name: &str,
) -> Result<HomeContents, SignupError> {
    store
        .signup(
            &digest(invite),
            &digest(token),
            display_name.to_owned(),
            &key(display_name),
            username.to_owned(),
            &key(username),
            "$argon2id$test-hash".to_owned(),
        )
        .await
}

// These tests share the DATABASE_URL database, so they skip (pass) when it
// is unset and use distinct invites/usernames when it is set.
async fn test_store() -> Option<Store> {
    let url = std::env::var("DATABASE_URL").ok()?;
    Store::connect(&url).await.ok()
}

async fn direct_member(store: &Store, tag: &str) -> uuid::Uuid {
    let invite = unique_code();
    store.create_invite(&digest(&invite), 24).await.unwrap();
    let home = signup(
        store,
        &invite,
        &unique_code(),
        &unique_name(tag),
        &unique_name(tag),
    )
    .await
    .ok()
    .expect("signup");
    home.membership.id.parse().unwrap()
}

fn rejected_message<T>(result: Result<T, TextError>) -> String {
    match result {
        Err(TextError::Rejected(message)) => message.to_owned(),
        Err(TextError::RejectedOwned(message)) => message,
        _ => panic!("expected rejection"),
    }
}

fn test_upload(bytes: &[u8]) -> super::AttachmentFile {
    super::AttachmentFile {
        kind: voice_protocol::AttachmentKind::Image,
        display_name: "photo.png".to_owned(),
        media_type: "image/png".to_owned(),
        bytes: bytes.to_vec(),
        width: Some(1),
        height: Some(1),
        content_hash: "a".repeat(64),
    }
}
