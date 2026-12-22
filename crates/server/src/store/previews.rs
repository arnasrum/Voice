use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;
use voice_protocol::LinkPreview;

use super::dm::notify_direct_mutation;
use super::text::TEXT_EVENTS;
use super::{DatabaseError, Store, TextError};

pub(super) async fn load_text_previews(
    connection: &mut PgConnection,
    message_ids: &[i64],
) -> Result<HashMap<i64, LinkPreview>, sqlx::Error> {
    let mut previews = HashMap::new();
    if message_ids.is_empty() {
        return Ok(previews);
    }
    let rows = sqlx::query_as::<_, (i64, String, String, String)>(
        "SELECT text_message_id, source_url, domain, title
         FROM link_previews
         WHERE text_message_id = ANY($1::bigint[])",
    )
    .bind(message_ids.to_vec())
    .fetch_all(connection)
    .await?;
    for (message_id, source_url, domain, title) in rows {
        previews.insert(
            message_id,
            LinkPreview {
                url: source_url,
                domain,
                title,
            },
        );
    }
    Ok(previews)
}

pub(super) async fn load_direct_previews(
    connection: &mut PgConnection,
    message_ids: &[i64],
) -> Result<HashMap<i64, LinkPreview>, sqlx::Error> {
    let mut previews = HashMap::new();
    if message_ids.is_empty() {
        return Ok(previews);
    }
    let rows = sqlx::query_as::<_, (i64, String, String, String)>(
        "SELECT direct_message_id, source_url, domain, title
         FROM link_previews
         WHERE direct_message_id = ANY($1::bigint[])",
    )
    .bind(message_ids.to_vec())
    .fetch_all(connection)
    .await?;
    for (message_id, source_url, domain, title) in rows {
        previews.insert(
            message_id,
            LinkPreview {
                url: source_url,
                domain,
                title,
            },
        );
    }
    Ok(previews)
}

impl Store {
    pub(crate) async fn claim_text_preview_attempt(
        &self,
        message_id: i64,
        revision: Option<i64>,
        retention_days: Option<i32>,
    ) -> Result<bool, DatabaseError> {
        let claimed = sqlx::query_scalar::<_, i32>(
            "UPDATE text_messages
             SET preview_attempted = true
             WHERE id = $1 AND preview_attempted = false
               AND edited_at_unix_ms IS NOT DISTINCT FROM $2
               AND created_at > COALESCE(
                   statement_timestamp() - make_interval(days => $3),
                   '-infinity'::timestamptz
               )
             RETURNING 1",
        )
        .bind(message_id)
        .bind(revision)
        .bind(retention_days)
        .fetch_optional(&self.0)
        .await?;
        Ok(claimed.is_some())
    }

    pub(crate) async fn claim_direct_preview_attempt(
        &self,
        message_id: i64,
        revision: Option<i64>,
        retention_days: Option<i32>,
    ) -> Result<bool, DatabaseError> {
        let claimed = sqlx::query_scalar::<_, i32>(
            "UPDATE direct_messages
             SET preview_attempted = true
             WHERE id = $1 AND preview_attempted = false
               AND edited_at_unix_ms IS NOT DISTINCT FROM $2
               AND created_at > COALESCE(
                   statement_timestamp() - make_interval(days => $3),
                   '-infinity'::timestamptz
               )
             RETURNING 1",
        )
        .bind(message_id)
        .bind(revision)
        .bind(retention_days)
        .fetch_optional(&self.0)
        .await?;
        Ok(claimed.is_some())
    }

    pub(crate) async fn save_text_preview(
        &self,
        message_id: i64,
        channel_id: Uuid,
        preview: &LinkPreview,
        revision: Option<i64>,
        retention_days: Option<i32>,
    ) -> Result<bool, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        let inserted = sqlx::query_scalar::<_, i64>(
            "INSERT INTO link_previews (text_message_id, source_url, domain, title)
             SELECT tm.id, $2, $3, $4
             FROM text_messages tm
             WHERE tm.id = $1 AND tm.channel_id = $5
               AND tm.edited_at_unix_ms IS NOT DISTINCT FROM $6
               AND tm.created_at > COALESCE(
                   statement_timestamp() - make_interval(days => $7),
                   '-infinity'::timestamptz
               )
             FOR NO KEY UPDATE OF tm
             ON CONFLICT (text_message_id) DO NOTHING
             RETURNING text_message_id",
        )
        .bind(message_id)
        .bind(&preview.url)
        .bind(&preview.domain)
        .bind(&preview.title)
        .bind(channel_id)
        .bind(revision)
        .bind(retention_days)
        .fetch_optional(&mut *transaction)
        .await?;
        if inserted.is_some() {
            let payload = format!("preview:{channel_id}:{message_id}");
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(TEXT_EVENTS)
                .bind(payload)
                .execute(&mut *transaction)
                .await?;
        }
        transaction.commit().await?;
        Ok(inserted.is_some())
    }

    pub(crate) async fn save_direct_preview(
        &self,
        message_id: i64,
        conversation_id: Uuid,
        preview: &LinkPreview,
        revision: Option<i64>,
        retention_days: Option<i32>,
    ) -> Result<bool, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        let inserted = sqlx::query_scalar::<_, i64>(
            "INSERT INTO link_previews (direct_message_id, source_url, domain, title)
             SELECT dm.id, $2, $3, $4
             FROM direct_messages dm
             WHERE dm.id = $1 AND dm.conversation_id = $5
               AND dm.edited_at_unix_ms IS NOT DISTINCT FROM $6
               AND dm.created_at > COALESCE(
                   statement_timestamp() - make_interval(days => $7),
                   '-infinity'::timestamptz
               )
             FOR NO KEY UPDATE OF dm
             ON CONFLICT (direct_message_id) DO NOTHING
             RETURNING direct_message_id",
        )
        .bind(message_id)
        .bind(&preview.url)
        .bind(&preview.domain)
        .bind(&preview.title)
        .bind(conversation_id)
        .bind(revision)
        .bind(retention_days)
        .fetch_optional(&mut *transaction)
        .await?;
        if inserted.is_some() && revision.is_some() {
            notify_direct_mutation(&mut transaction, conversation_id, message_id, "direct_edit")
                .await?;
        }
        transaction.commit().await?;
        Ok(inserted.is_some())
    }

    pub(crate) async fn live_text_preview(
        &self,
        member_id: Uuid,
        message_id: i64,
        channel_id: Uuid,
        retention_days: Option<i32>,
    ) -> Result<Option<LinkPreview>, TextError> {
        let (active, source_url, domain, title) =
            sqlx::query_as::<_, (bool, Option<String>, Option<String>, Option<String>)>(
                "SELECT
                 EXISTS (SELECT 1 FROM memberships WHERE id = $1 AND removed_at IS NULL),
                 lp.source_url, lp.domain, lp.title
             FROM (SELECT 1) AS seed
             LEFT JOIN text_messages tm ON tm.id = $2 AND tm.channel_id = $3
               AND tm.created_at > COALESCE(
                   statement_timestamp() - make_interval(days => $4),
                   '-infinity'::timestamptz
               )
             LEFT JOIN link_previews lp ON lp.text_message_id = tm.id",
            )
            .bind(member_id)
            .bind(message_id)
            .bind(channel_id)
            .bind(retention_days)
            .fetch_one(&self.0)
            .await?;
        if !active {
            return Err(TextError::MembershipRemoved);
        }
        Ok(match (source_url, domain, title) {
            (Some(url), Some(domain), Some(title)) => Some(LinkPreview { url, domain, title }),
            _ => None,
        })
    }
}
