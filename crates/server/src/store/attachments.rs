use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;
use voice_protocol::{Attachment, AttachmentDraft, AttachmentKind};

use super::text::lock_active_member;
use super::{DatabaseError, Store, TextError};

const MAX_ATTACHMENTS_PER_MESSAGE: usize = 4;
const MAX_BODY_BYTES: usize = 1024 * 1024;

pub(crate) enum AttachmentTarget {
    Channel(String),
    Direct(String),
}

pub(crate) struct AttachmentFile {
    pub(crate) kind: AttachmentKind,
    pub(crate) display_name: String,
    pub(crate) media_type: String,
    pub(crate) bytes: Vec<u8>,
    pub(crate) width: Option<u32>,
    pub(crate) height: Option<u32>,
    pub(crate) content_hash: String,
}

pub(crate) struct FetchedAttachment {
    pub(crate) media_type: String,
    pub(crate) data: Vec<u8>,
    pub(crate) content_hash: String,
}

#[derive(Debug)]
pub(crate) enum UploadError {
    MembershipRemoved,
    ChannelNotFound,
    ChannelArchived,
    DirectUnavailable,
    StorageDisabled,
    StorageFull,
    Rejected(&'static str),
    Database(DatabaseError),
}

impl From<sqlx::Error> for UploadError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.into())
    }
}

impl Store {
    pub(crate) async fn create_attachment_draft(
        &self,
        member_id: Uuid,
        target: AttachmentTarget,
        file: AttachmentFile,
        storage_max_bytes: u64,
    ) -> Result<AttachmentDraft, UploadError> {
        if file.bytes.is_empty() {
            return Err(UploadError::Rejected("The file is empty."));
        }
        let mut transaction = self.0.begin().await?;
        if let Err(error) = lock_active_member(&mut transaction, member_id).await {
            return Err(match error {
                TextError::MembershipRemoved => UploadError::MembershipRemoved,
                TextError::Database(error) => UploadError::Database(error),
                TextError::Rejected(message) => UploadError::Rejected(message),
                TextError::RejectedOwned(_) => {
                    UploadError::Rejected("That attachment request was rejected.")
                }
            });
        }
        let (channel_id, conversation_id) = match target {
            AttachmentTarget::Channel(channel_id) => {
                let channel_id = Uuid::parse_str(&channel_id)
                    .map_err(|_| UploadError::Rejected("The text channel ID is invalid."))?;
                let archived: Option<bool> = sqlx::query_scalar(
                    "SELECT archived FROM channels
                     WHERE id = $1 AND kind = 'text' FOR SHARE",
                )
                .bind(channel_id)
                .fetch_optional(&mut *transaction)
                .await?;
                let Some(archived) = archived else {
                    return Err(UploadError::ChannelNotFound);
                };
                if archived {
                    return Err(UploadError::ChannelArchived);
                }
                (Some(channel_id), None)
            }
            AttachmentTarget::Direct(conversation_id) => {
                let conversation_id = Uuid::parse_str(&conversation_id).map_err(|_| {
                    UploadError::Rejected("The direct-message conversation ID is invalid.")
                })?;
                let other_active: Option<bool> = sqlx::query_scalar(
                    "SELECT other.removed_at IS NULL
                     FROM direct_conversations c
                     JOIN memberships other
                       ON other.id = CASE WHEN c.member_low = $2 THEN c.member_high ELSE c.member_low END
                     WHERE c.id = $1 AND (c.member_low = $2 OR c.member_high = $2)",
                )
                .bind(conversation_id)
                .bind(member_id)
                .fetch_optional(&mut *transaction)
                .await?;
                let Some(other_active) = other_active else {
                    return Err(UploadError::DirectUnavailable);
                };
                if !other_active {
                    return Err(UploadError::Rejected(
                        "This member is no longer available, so you can't send direct messages.",
                    ));
                }
                (None, Some(conversation_id))
            }
        };
        if storage_max_bytes == 0 {
            return Err(UploadError::StorageDisabled);
        }
        // Serialize quota checks so concurrent uploads cannot overshoot the
        // configured storage limit.
        sqlx::query(
            "SELECT pg_advisory_xact_lock(hashtextextended('voice_attachments_storage', 0))",
        )
        .execute(&mut *transaction)
        .await?;
        let used: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(byte_size), 0)::bigint FROM attachments
             WHERE NOT (text_message_id IS NULL AND direct_message_id IS NULL
                        AND created_at <= statement_timestamp() - interval '1 hour')",
        )
        .fetch_one(&mut *transaction)
        .await?;
        let new_size = file.bytes.len() as i64;
        if (used.max(0) as u128) + (new_size as u128) > u128::from(storage_max_bytes) {
            return Err(UploadError::StorageFull);
        }

        let id = Uuid::new_v4();
        let width = file.width;
        let height = file.height;
        let size_bytes = file.bytes.len() as u64;
        sqlx::query(
            "INSERT INTO attachments
                 (id, uploader_id, channel_id, conversation_id, kind, name, media_type,
                  byte_size, width, height, data, content_hash)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
        )
        .bind(id)
        .bind(member_id)
        .bind(channel_id)
        .bind(conversation_id)
        .bind(kind_str(file.kind))
        .bind(&file.display_name)
        .bind(&file.media_type)
        .bind(new_size)
        .bind(width.map(|value| value as i32))
        .bind(height.map(|value| value as i32))
        .bind(&file.bytes)
        .bind(&file.content_hash)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(AttachmentDraft {
            id: id.to_string(),
            kind: file.kind,
            name: file.display_name,
            media_type: file.media_type,
            size_bytes,
            width,
            height,
        })
    }

    pub(crate) async fn prune_expired_attachment_drafts(&self) -> Result<(), DatabaseError> {
        sqlx::query(
            "DELETE FROM attachments
             WHERE text_message_id IS NULL AND direct_message_id IS NULL
               AND created_at <= statement_timestamp() - interval '1 hour'",
        )
        .execute(&self.0)
        .await?;
        Ok(())
    }

    pub(crate) async fn fetch_attachment(
        &self,
        member_id: Uuid,
        id: Uuid,
        retention_days: Option<i32>,
    ) -> Result<Option<FetchedAttachment>, DatabaseError> {
        Ok(sqlx::query_as::<_, (String, Vec<u8>, String)>(
            "SELECT a.media_type, a.data, a.content_hash
             FROM attachments a
             WHERE a.id = $1
               AND EXISTS (SELECT 1 FROM memberships m
                           WHERE m.id = $2 AND m.removed_at IS NULL)
               AND (
                   EXISTS (
                       SELECT 1 FROM text_messages tm
                       WHERE tm.id = a.text_message_id
                         AND tm.created_at > COALESCE(
                             statement_timestamp() - make_interval(days => $3),
                             '-infinity'::timestamptz
                         )
                   )
                   OR EXISTS (
                       SELECT 1 FROM direct_messages dm
                       JOIN direct_conversations c ON c.id = dm.conversation_id
                       WHERE dm.id = a.direct_message_id
                         AND dm.created_at > COALESCE(
                             statement_timestamp() - make_interval(days => $3),
                             '-infinity'::timestamptz
                         )
                         AND (c.member_low = $2 OR c.member_high = $2)
                   )
               )",
        )
        .bind(id)
        .bind(member_id)
        .bind(retention_days)
        .fetch_optional(&self.0)
        .await?
        .map(|(media_type, data, content_hash)| FetchedAttachment {
            media_type,
            data,
            content_hash,
        }))
    }
}

pub(super) fn parse_attachment_ids(ids: &[String]) -> Result<Vec<Uuid>, TextError> {
    if ids.len() > MAX_ATTACHMENTS_PER_MESSAGE {
        return Err(TextError::Rejected(
            "Messages can have at most four attachments.",
        ));
    }
    let mut parsed = Vec::with_capacity(ids.len());
    for raw in ids {
        let id = Uuid::parse_str(raw)
            .map_err(|_| TextError::Rejected("The attachment ID is invalid."))?;
        if parsed.contains(&id) {
            return Err(TextError::Rejected(
                "Each attachment can be sent only once.",
            ));
        }
        parsed.push(id);
    }
    Ok(parsed)
}

pub(super) fn validate_body_with_attachments(
    body: &str,
    attachment_count: usize,
) -> Result<(), TextError> {
    if body.len() > MAX_BODY_BYTES {
        return Err(TextError::RejectedOwned(format!(
            "Messages must be at most {MAX_BODY_BYTES} UTF-8 bytes."
        )));
    }
    if body
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
    {
        return Err(TextError::Rejected(
            "Messages cannot contain control characters other than line breaks and tabs.",
        ));
    }
    if attachment_count == 0 && body.trim().is_empty() {
        return Err(TextError::Rejected("Enter a message."));
    }
    Ok(())
}

pub(super) async fn attach_text_attachments(
    connection: &mut PgConnection,
    uploader_id: Uuid,
    channel_id: Uuid,
    message_id: i64,
    ids: &[Uuid],
) -> Result<(), TextError> {
    for (position, id) in ids.iter().enumerate() {
        let result = sqlx::query(
            "UPDATE attachments
             SET text_message_id = $1, position = $2
             WHERE id = $3 AND uploader_id = $4 AND channel_id = $5
               AND text_message_id IS NULL AND direct_message_id IS NULL
               AND created_at > statement_timestamp() - interval '1 hour'",
        )
        .bind(message_id)
        .bind(position as i16)
        .bind(id)
        .bind(uploader_id)
        .bind(channel_id)
        .execute(&mut *connection)
        .await?;
        if result.rows_affected() != 1 {
            return Err(TextError::Rejected(
                "One or more attachments are no longer available.",
            ));
        }
    }
    Ok(())
}

pub(super) async fn attach_direct_attachments(
    connection: &mut PgConnection,
    uploader_id: Uuid,
    conversation_id: Uuid,
    message_id: i64,
    ids: &[Uuid],
) -> Result<(), TextError> {
    for (position, id) in ids.iter().enumerate() {
        let result = sqlx::query(
            "UPDATE attachments
             SET direct_message_id = $1, position = $2
             WHERE id = $3 AND uploader_id = $4 AND conversation_id = $5
               AND text_message_id IS NULL AND direct_message_id IS NULL
               AND created_at > statement_timestamp() - interval '1 hour'",
        )
        .bind(message_id)
        .bind(position as i16)
        .bind(id)
        .bind(uploader_id)
        .bind(conversation_id)
        .execute(&mut *connection)
        .await?;
        if result.rows_affected() != 1 {
            return Err(TextError::Rejected(
                "One or more attachments are no longer available.",
            ));
        }
    }
    Ok(())
}

pub(super) async fn load_text_attachments(
    connection: &mut PgConnection,
    message_ids: &[i64],
) -> Result<HashMap<i64, Vec<Attachment>>, sqlx::Error> {
    load_attachments(
        connection,
        "SELECT text_message_id AS message_id, id, kind, name, media_type,
                byte_size, width, height
         FROM attachments
         WHERE text_message_id = ANY($1::bigint[])
         ORDER BY text_message_id, position, id",
        message_ids,
    )
    .await
}

pub(super) async fn load_direct_attachments(
    connection: &mut PgConnection,
    message_ids: &[i64],
) -> Result<HashMap<i64, Vec<Attachment>>, sqlx::Error> {
    load_attachments(
        connection,
        "SELECT direct_message_id AS message_id, id, kind, name, media_type,
                byte_size, width, height
         FROM attachments
         WHERE direct_message_id = ANY($1::bigint[])
         ORDER BY direct_message_id, position, id",
        message_ids,
    )
    .await
}

async fn load_attachments(
    connection: &mut PgConnection,
    query: &str,
    message_ids: &[i64],
) -> Result<HashMap<i64, Vec<Attachment>>, sqlx::Error> {
    let mut attachments = HashMap::new();
    if message_ids.is_empty() {
        return Ok(attachments);
    }
    let rows = sqlx::query_as::<_, AttachmentRow>(query)
        .bind(message_ids.to_vec())
        .fetch_all(connection)
        .await?;
    for row in rows {
        attachments
            .entry(row.message_id)
            .or_insert_with(Vec::new)
            .push(row.into_attachment());
    }
    Ok(attachments)
}

fn kind_str(kind: AttachmentKind) -> &'static str {
    match kind {
        AttachmentKind::Image => "image",
        AttachmentKind::Audio => "audio",
        AttachmentKind::Video => "video",
        AttachmentKind::File => "file",
    }
}

fn kind_from_str(kind: &str) -> AttachmentKind {
    match kind {
        "audio" => AttachmentKind::Audio,
        "video" => AttachmentKind::Video,
        "file" => AttachmentKind::File,
        _ => AttachmentKind::Image,
    }
}

#[derive(sqlx::FromRow)]
struct AttachmentRow {
    message_id: i64,
    id: Uuid,
    kind: String,
    name: String,
    media_type: String,
    byte_size: i64,
    width: Option<i32>,
    height: Option<i32>,
}

impl AttachmentRow {
    fn into_attachment(self) -> Attachment {
        Attachment {
            id: self.id.to_string(),
            kind: kind_from_str(&self.kind),
            name: self.name,
            media_type: self.media_type,
            size_bytes: self.byte_size.max(0) as u64,
            url: format!("/v1/attachments/{}", self.id),
            width: self.width.map(|value| value.max(0) as u32),
            height: self.height.map(|value| value.max(0) as u32),
        }
    }
}
