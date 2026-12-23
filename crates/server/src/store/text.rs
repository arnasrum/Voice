use std::collections::{HashMap, HashSet};

use sqlx::{PgConnection, postgres::PgListener};
use uuid::Uuid;
use voice_protocol::{Attachment, Channel, ChannelSummary, LinkPreview, ReplyPreview, TextMessage};

use super::attachments::{
    attach_text_attachments, load_text_attachments, parse_attachment_ids,
    validate_body_with_attachments,
};
use super::previews::load_text_previews;
use super::{ChannelRow, DatabaseError, Store};

pub(super) const PAGE_SIZE: usize = 50;
const MAX_RECONCILE_IDS: usize = 256;
pub(super) const TEXT_EVENTS: &str = "voice_text_events";

pub(crate) struct HistoryPage {
    pub(crate) channel_id: Uuid,
    pub(crate) messages: Vec<TextMessage>,
    pub(crate) has_more: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TextActivity {
    pub(crate) mentions_caller: bool,
    pub(crate) unread_count: u32,
    pub(crate) mention_count: u32,
    pub(crate) author_id: String,
    pub(crate) author_name: String,
    pub(crate) body: String,
}

#[derive(Debug)]
pub(crate) enum TextError {
    MembershipRemoved,
    Rejected(&'static str),
    Database(DatabaseError),
}

impl From<sqlx::Error> for TextError {
    fn from(error: sqlx::Error) -> Self {
        Self::Database(error.into())
    }
}

impl Store {
    pub(crate) async fn listen_text(&self) -> Result<PgListener, DatabaseError> {
        let mut listener = PgListener::connect_with(&self.0).await?;
        listener.listen(TEXT_EVENTS).await?;
        Ok(listener)
    }

    pub(crate) async fn channels_for_text_member(
        &self,
        member_id: Uuid,
    ) -> Result<Option<Vec<Channel>>, DatabaseError> {
        let mut connection = self.0.acquire().await?;
        let rows = sqlx::query_as::<_, ChannelRow>(
            "SELECT id, name, kind, archived FROM channels
             WHERE EXISTS (SELECT 1 FROM memberships WHERE id = $1 AND removed_at IS NULL)
             ORDER BY kind, name, id",
        )
        .bind(member_id)
        .fetch_all(&mut *connection)
        .await?;
        if rows.is_empty() && !is_active(&mut connection, member_id).await? {
            return Ok(None);
        }
        Ok(Some(rows.into_iter().map(Channel::from).collect()))
    }

    pub(crate) async fn is_text_member_active(
        &self,
        member_id: Uuid,
    ) -> Result<bool, DatabaseError> {
        let mut connection = self.0.acquire().await?;
        Ok(is_active(&mut connection, member_id).await?)
    }

    pub(crate) async fn typing_channel_access(
        &self,
        member_id: Uuid,
        channel_id: &str,
    ) -> Result<(Uuid, String), TextError> {
        let mut connection = self.0.acquire().await?;
        let display_name: Option<String> = sqlx::query_scalar(
            "SELECT display_name FROM memberships WHERE id = $1 AND removed_at IS NULL",
        )
        .bind(member_id)
        .fetch_optional(&mut *connection)
        .await?;
        let Some(display_name) = display_name else {
            return Err(TextError::MembershipRemoved);
        };
        let channel_id = parse_channel_id(channel_id)?;
        let archived: Option<bool> =
            sqlx::query_scalar("SELECT archived FROM channels WHERE id = $1 AND kind = 'text'")
                .bind(channel_id)
                .fetch_optional(&mut *connection)
                .await?;
        match archived {
            Some(false) => Ok((channel_id, display_name)),
            Some(true) => Err(TextError::Rejected("Archived channels cannot show typing.")),
            None => Err(TextError::Rejected("No text channel has that ID.")),
        }
    }

    pub(crate) async fn channel_summaries(
        &self,
        member_id: Uuid,
        retention_days: Option<i32>,
    ) -> Result<Option<Vec<ChannelSummary>>, DatabaseError> {
        let mut connection = self.0.acquire().await?;
        let rows = channel_summary_query(member_id, retention_days, None)
            .fetch_all(&mut *connection)
            .await?;
        if rows.is_empty() && !is_active(&mut connection, member_id).await? {
            return Ok(None);
        }
        Ok(Some(
            rows.into_iter()
                .map(ChannelSummaryRow::into_summary)
                .collect(),
        ))
    }

    pub(crate) async fn channel_summary(
        &self,
        member_id: Uuid,
        channel_id: Uuid,
        retention_days: Option<i32>,
    ) -> Result<Option<ChannelSummary>, TextError> {
        let mut connection = self.0.acquire().await?;
        let row = channel_summary_query(member_id, retention_days, Some(channel_id))
            .fetch_optional(&mut *connection)
            .await?;
        if row.is_none() && !is_active(&mut connection, member_id).await? {
            return Err(TextError::MembershipRemoved);
        }
        Ok(row.map(ChannelSummaryRow::into_summary))
    }

    pub(crate) async fn text_history(
        &self,
        member_id: Uuid,
        channel_id: &str,
        before: Option<i64>,
        retention_days: Option<i32>,
    ) -> Result<HistoryPage, TextError> {
        // Body, mentions and previews must come from the same edit revision.
        let mut transaction = self
            .0
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        if !is_active(&mut transaction, member_id).await? {
            return Err(TextError::MembershipRemoved);
        }
        let channel_id = parse_channel_id(channel_id)?;
        if before.is_some_and(|id| id <= 0) {
            return Err(TextError::Rejected("The history cursor is invalid."));
        }
        if !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT 1 FROM channels WHERE id = $1 AND kind = 'text')",
        )
        .bind(channel_id)
        .fetch_one(&mut *transaction)
        .await?
        {
            return Err(TextError::Rejected("No text channel has that ID."));
        }

        let mut rows = sqlx::query_as::<_, MessageRow>(
            "SELECT m.id, m.channel_id, m.author_id, m.author_name, m.body, m.edited_at_unix_ms,
                    floor(extract(epoch FROM m.created_at) * 1000)::bigint AS sent_at_unix_ms,
                    (extract(epoch FROM (m.created_at - (statement_timestamp() - make_interval(days => $3)))) * 1000)::bigint AS expires_in_ms,
                    r.id AS reply_id,
                    r.author_id AS reply_author_id,
                    r.author_name AS reply_author_name,
                    r.body AS reply_body,
                    floor(extract(epoch FROM r.created_at) * 1000)::bigint AS reply_sent_at_unix_ms
             FROM text_messages m
             LEFT JOIN text_messages r ON r.id = m.reply_to_id
               AND r.created_at > COALESCE(statement_timestamp() - make_interval(days => $3), '-infinity'::timestamptz)
             WHERE m.channel_id = $1 AND ($2::bigint IS NULL OR m.id < $2)
               AND m.created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                         '-infinity'::timestamptz)
             ORDER BY m.id DESC LIMIT $4",
        )
        .bind(channel_id)
        .bind(before)
        .bind(retention_days)
        .bind((PAGE_SIZE + 1) as i64)
        .fetch_all(&mut *transaction)
        .await?;

        let has_more = rows.len() > PAGE_SIZE;
        if has_more {
            rows.pop();
        }
        let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
        let mut mentions = text_mentions(&mut transaction, &ids).await?;
        let mut attachments = load_text_attachments(&mut transaction, &ids).await?;
        let mut previews = load_text_previews(&mut transaction, &ids).await?;
        let messages = rows
            .into_iter()
            .rev()
            .map(|row| {
                let id = row.id;
                row.into_message(
                    mentions.remove(&id).unwrap_or_default(),
                    attachments.remove(&id).unwrap_or_default(),
                    previews.remove(&id),
                )
            })
            .collect();
        transaction.commit().await?;
        Ok(HistoryPage {
            channel_id,
            messages,
            has_more,
        })
    }

    pub(crate) async fn send_text(
        &self,
        member_id: Uuid,
        channel_id: &str,
        send_id: &str,
        body: String,
        reply_to: Option<i64>,
        mentions: &[String],
        attachments: &[String],
        retention_days: Option<i32>,
    ) -> Result<Option<TextMessage>, TextError> {
        let mut transaction = self.0.begin().await?;
        // Serialize receipts for this membership, and hold removal off until the send commits.
        let author_name = sqlx::query_scalar::<_, String>(
            "SELECT display_name FROM memberships WHERE id = $1 AND removed_at IS NULL
             FOR NO KEY UPDATE",
        )
        .bind(member_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(TextError::MembershipRemoved)?;

        let send_id = parse_send_id(send_id)?;
        if let Some(id) = sqlx::query_scalar::<_, i64>(
            "SELECT message_id FROM text_send_receipts WHERE membership_id = $1 AND send_id = $2",
        )
        .bind(member_id)
        .bind(send_id)
        .fetch_optional(&mut *transaction)
        .await?
        {
            let message = retained_message(&mut transaction, member_id, id, retention_days).await?;
            transaction.commit().await?;
            return Ok(message);
        }

        let channel_id = parse_channel_id(channel_id)?;
        let attachment_ids = parse_attachment_ids(attachments)?;
        validate_body_with_attachments(&body, attachment_ids.len())?;

        // Serialize against archiving and assign IDs in commit order within each channel.
        if lock_text_channel(&mut transaction, channel_id).await? {
            return Err(TextError::Rejected("This text channel is archived."));
        }
        if let Some(target) = reply_to {
            if target <= 0 {
                return Err(TextError::Rejected("The reply target is invalid."));
            }
            let target_exists = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM text_messages
                 WHERE id = $1 AND channel_id = $2
                   AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                             '-infinity'::timestamptz)
                 FOR KEY SHARE",
            )
            .bind(target)
            .bind(channel_id)
            .bind(retention_days)
            .fetch_optional(&mut *transaction)
            .await?;
            if target_exists.is_none() {
                return Err(TextError::Rejected(
                    "The reply target is no longer available in this channel.",
                ));
            }
        }
        let valid_mentions = filter_mentions(&mut transaction, member_id, mentions).await?;

        let id: i64 = sqlx::query_scalar(
            "INSERT INTO text_messages (channel_id, author_id, author_name, body, reply_to_id)
             VALUES ($1, $2, $3, $4, $5)
             RETURNING id",
        )
        .bind(channel_id)
        .bind(member_id)
        .bind(&author_name)
        .bind(&body)
        .bind(reply_to)
        .fetch_one(&mut *transaction)
        .await?;
        insert_mentions(&mut transaction, id, &valid_mentions).await?;
        attach_text_attachments(&mut transaction, member_id, channel_id, id, &attachment_ids)
            .await?;
        // PostgreSQL publishes only at commit, even if our commit reply is lost.
        sqlx::query(
            "WITH receipt AS (
                 INSERT INTO text_send_receipts (membership_id, send_id, message_id)
                 VALUES ($1, $2, $3) RETURNING message_id
             )
             SELECT pg_notify($5, $4::uuid::text || ':' || message_id::text) FROM receipt",
        )
        .bind(member_id)
        .bind(send_id)
        .bind(id)
        .bind(channel_id)
        .bind(TEXT_EVENTS)
        .execute(&mut *transaction)
        .await?;
        let message = retained_message(&mut *transaction, member_id, id, retention_days).await?;
        transaction.commit().await?;
        Ok(message)
    }

    pub(crate) async fn edit_text(
        &self,
        member_id: Uuid,
        channel_id: &str,
        id: i64,
        body: String,
        mentions: &[String],
        retention_days: Option<i32>,
    ) -> Result<TextMessage, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member(&mut transaction, member_id).await?;
        let channel_id = parse_channel_id(channel_id)?;
        if lock_text_channel(&mut transaction, channel_id).await? {
            return Err(TextError::Rejected("This text channel is archived."));
        }
        let author_id = lock_retained_text(&mut transaction, channel_id, id, retention_days)
            .await?
            .ok_or(TextError::Rejected(
                "The message is no longer available in this channel.",
            ))?;
        if author_id != member_id {
            return Err(TextError::Rejected("You can only edit your own messages."));
        }
        let has_attachments: bool = sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM attachments WHERE text_message_id = $1)",
        )
        .bind(id)
        .fetch_one(&mut *transaction)
        .await?;
        validate_body_with_attachments(&body, usize::from(has_attachments))?;
        let valid_mentions = filter_mentions(&mut transaction, member_id, mentions).await?;
        let old_mentions = message_mention_ids(&mut transaction, id).await?;
        let removed: Vec<_> = old_mentions
            .iter()
            .copied()
            .filter(|id| valid_mentions.binary_search(id).is_err())
            .collect();
        let added: Vec<_> = valid_mentions
            .into_iter()
            .filter(|id| old_mentions.binary_search(id).is_err())
            .collect();
        if !removed.is_empty() {
            sqlx::query(
                "DELETE FROM text_message_mentions
                 WHERE message_id = $1 AND membership_id = ANY($2::uuid[])",
            )
            .bind(id)
            .bind(&removed)
            .execute(&mut *transaction)
            .await?;
        }
        insert_mentions(&mut transaction, id, &added).await?;

        sqlx::query(
            "UPDATE text_messages SET body = $2, preview_attempted = false,
                 edited_at_unix_ms = GREATEST(edited_at_unix_ms + 1,
                     floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint)
             WHERE id = $1",
        )
        .bind(id)
        .bind(&body)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM link_previews WHERE text_message_id = $1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        let message = retained_message(&mut transaction, member_id, id, retention_days)
            .await?
            .ok_or(TextError::Rejected(
                "The message is no longer available in this channel.",
            ))?;
        sqlx::query(
            "SELECT pg_notify($1, format('edit:%s:%s:%s', $2::uuid, $3::bigint,
                     array_to_string($4::uuid[] || $5::uuid[], ',')))",
        )
        .bind(TEXT_EVENTS)
        .bind(channel_id)
        .bind(id)
        .bind(&removed)
        .bind(&added)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(message)
    }

    pub(crate) async fn delete_text(
        &self,
        member_id: Uuid,
        channel_id: &str,
        id: i64,
        retention_days: Option<i32>,
    ) -> Result<(), TextError> {
        let mut transaction = self.0.begin().await?;
        let is_admin: bool = sqlx::query_scalar(
            "SELECT is_admin FROM memberships WHERE id = $1 AND removed_at IS NULL FOR SHARE",
        )
        .bind(member_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(TextError::MembershipRemoved)?;
        let channel_id = parse_channel_id(channel_id)?;
        lock_text_channel(&mut transaction, channel_id).await?;
        let Some(author_id) =
            lock_retained_text(&mut transaction, channel_id, id, retention_days).await?
        else {
            return Ok(());
        };
        if author_id != member_id && !is_admin {
            return Err(TextError::Rejected(
                "Only the author or an admin can delete this message.",
            ));
        }
        let mentions = message_mention_ids(&mut transaction, id).await?;
        sqlx::query("DELETE FROM text_messages WHERE id = $1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        retarget_channel_markers(&mut transaction, channel_id, id, retention_days).await?;
        sqlx::query(
            "SELECT pg_notify($1, format('delete:%s:%s:%s:%s', $2::uuid, $3::bigint,
                     $4::uuid, array_to_string($5::uuid[], ',')))",
        )
        .bind(TEXT_EVENTS)
        .bind(channel_id)
        .bind(id)
        .bind(author_id)
        .bind(&mentions)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    pub(crate) async fn reconcile_text(
        &self,
        member_id: Uuid,
        mut send_ids: Vec<String>,
    ) -> Result<Vec<String>, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member(&mut transaction, member_id).await?;
        if send_ids.len() > MAX_RECONCILE_IDS {
            return Err(TextError::Rejected(
                "Reconcile at most 256 sends at a time.",
            ));
        }
        let ids = send_ids
            .iter()
            .map(|id| parse_send_id(id))
            .collect::<Result<Vec<_>, _>>()?;
        let confirmed = sqlx::query_scalar::<_, i64>(
            "SELECT DISTINCT requested.position
             FROM unnest($2::uuid[]) WITH ORDINALITY AS requested(send_id, position)
             JOIN (
                 SELECT membership_id, send_id FROM text_send_receipts
                 UNION ALL
                 SELECT membership_id, send_id FROM direct_send_receipts
             ) AS receipt
               ON receipt.membership_id = $1 AND receipt.send_id = requested.send_id
             ORDER BY requested.position",
        )
        .bind(member_id)
        .bind(&ids)
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(confirmed
            .into_iter()
            .map(|position| std::mem::take(&mut send_ids[(position - 1) as usize]))
            .collect())
    }

    pub(crate) async fn live_text_message(
        &self,
        member_id: Uuid,
        id: i64,
        retention_days: Option<i32>,
    ) -> Result<Option<TextMessage>, TextError> {
        let mut transaction = self
            .0
            .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
            .await?;
        let message = retained_message(&mut transaction, member_id, id, retention_days).await?;
        if message.is_none() && !is_active(&mut transaction, member_id).await? {
            return Err(TextError::MembershipRemoved);
        }
        transaction.commit().await?;
        Ok(message)
    }

    pub(crate) async fn live_text_activity(
        &self,
        member_id: Uuid,
        message_id: i64,
        retention_days: Option<i32>,
    ) -> Result<Option<TextActivity>, TextError> {
        let mut connection = self.0.acquire().await?;
        let (
            active,
            retained,
            authored_by_caller,
            mentions_caller,
            channel_id,
            author_id,
            author_name,
            body,
        ) = sqlx::query_as::<
            _,
            (
                bool,
                bool,
                bool,
                bool,
                Option<Uuid>,
                Option<String>,
                Option<String>,
                Option<String>,
            ),
        >(
            "SELECT
                     EXISTS (SELECT 1 FROM memberships WHERE id = $1 AND removed_at IS NULL),
                     EXISTS (SELECT 1 FROM text_messages m
                             WHERE m.id = $2
                               AND m.created_at > COALESCE(statement_timestamp() - make_interval(days => $3), '-infinity'::timestamptz)),
                     EXISTS (SELECT 1 FROM text_messages m
                             WHERE m.id = $2 AND m.author_id = $1),
                     EXISTS (SELECT 1 FROM text_message_mentions tm
                             JOIN text_messages m ON m.id = tm.message_id
                             WHERE tm.message_id = $2 AND tm.membership_id = $1
                               AND m.author_id <> $1
                               AND m.created_at > COALESCE(statement_timestamp() - make_interval(days => $3), '-infinity'::timestamptz)),
                     (SELECT m.channel_id FROM text_messages m
                      WHERE m.id = $2
                        AND m.created_at > COALESCE(statement_timestamp() - make_interval(days => $3), '-infinity'::timestamptz)),
                     (SELECT m.author_id::text FROM text_messages m
                      WHERE m.id = $2
                        AND m.created_at > COALESCE(statement_timestamp() - make_interval(days => $3), '-infinity'::timestamptz)),
                     (SELECT m.author_name FROM text_messages m
                      WHERE m.id = $2
                        AND m.created_at > COALESCE(statement_timestamp() - make_interval(days => $3), '-infinity'::timestamptz)),
                     (SELECT m.body FROM text_messages m
                      WHERE m.id = $2
                        AND m.created_at > COALESCE(statement_timestamp() - make_interval(days => $3), '-infinity'::timestamptz))",
            )
            .bind(member_id)
            .bind(message_id)
            .bind(retention_days)
            .fetch_one(&mut *connection)
            .await?;
        if !active {
            return Err(TextError::MembershipRemoved);
        }
        if !retained || authored_by_caller {
            return Ok(None);
        }
        let (Some(channel_id), Some(author_id), Some(author_name), Some(body)) =
            (channel_id, author_id, author_name, body)
        else {
            return Ok(None);
        };
        let summary = channel_summary_query(member_id, retention_days, Some(channel_id))
            .fetch_one(&mut *connection)
            .await?
            .into_summary();
        Ok(Some(TextActivity {
            mentions_caller,
            unread_count: summary.unread_count,
            mention_count: summary.mention_count,
            author_id,
            author_name,
            body,
        }))
    }

    pub(crate) async fn mark_channel_read(
        &self,
        member_id: Uuid,
        channel_id: &str,
        message_id: Option<i64>,
        retention_days: Option<i32>,
    ) -> Result<ChannelSummary, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member_for_update(&mut transaction, member_id).await?;
        let channel_id = parse_channel_id(channel_id)?;
        require_text_channel(&mut transaction, channel_id).await?;
        let target = match message_id {
            Some(id) => {
                if id <= 0 {
                    return Err(TextError::Rejected("The read marker is invalid."));
                }
                let exists = sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM text_messages
                     WHERE id = $1 AND channel_id = $2
                       AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                                 '-infinity'::timestamptz)
                     FOR KEY SHARE",
                )
                .bind(id)
                .bind(channel_id)
                .bind(retention_days)
                .fetch_optional(&mut *transaction)
                .await?;
                if exists.is_none() {
                    return Err(TextError::Rejected(
                        "The read marker is no longer available in this channel.",
                    ));
                }
                Some(id)
            }
            None => {
                sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM text_messages
                     WHERE channel_id = $1
                       AND created_at > COALESCE(statement_timestamp() - make_interval(days => $2),
                                                 '-infinity'::timestamptz)
                     ORDER BY id DESC LIMIT 1
                     FOR KEY SHARE",
                )
                .bind(channel_id)
                .bind(retention_days)
                .fetch_optional(&mut *transaction)
                .await?
            }
        };
        if let Some(id) = target {
            sqlx::query(
                "INSERT INTO channel_read_markers (membership_id, channel_id, last_read_message_id)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (membership_id, channel_id) DO UPDATE SET
                     last_read_message_id = GREATEST(
                         channel_read_markers.last_read_message_id,
                         EXCLUDED.last_read_message_id
                     ),
                     updated_at = statement_timestamp()",
            )
            .bind(member_id)
            .bind(channel_id)
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        }
        let summary = channel_summary_query(member_id, retention_days, Some(channel_id))
            .fetch_one(&mut *transaction)
            .await?
            .into_summary();
        transaction.commit().await?;
        Ok(summary)
    }

    pub(crate) async fn mark_channel_unread(
        &self,
        member_id: Uuid,
        channel_id: &str,
        message_id: i64,
        retention_days: Option<i32>,
    ) -> Result<ChannelSummary, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member_for_update(&mut transaction, member_id).await?;
        let channel_id = parse_channel_id(channel_id)?;
        require_text_channel(&mut transaction, channel_id).await?;
        if message_id <= 0 {
            return Err(TextError::Rejected("The unread marker is invalid."));
        }
        let exists = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM text_messages
             WHERE id = $1 AND channel_id = $2
               AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                         '-infinity'::timestamptz)
             FOR KEY SHARE",
        )
        .bind(message_id)
        .bind(channel_id)
        .bind(retention_days)
        .fetch_optional(&mut *transaction)
        .await?;
        if exists.is_none() {
            return Err(TextError::Rejected(
                "The unread marker is no longer available in this channel.",
            ));
        }
        let current = sqlx::query_scalar::<_, i64>(
            "SELECT last_read_message_id FROM channel_read_markers
             WHERE membership_id = $1 AND channel_id = $2
             FOR UPDATE",
        )
        .bind(member_id)
        .bind(channel_id)
        .fetch_optional(&mut *transaction)
        .await?;
        if let Some(current) = current
            && current >= message_id
        {
            let previous = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM text_messages
                 WHERE channel_id = $1 AND id < $2
                   AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                             '-infinity'::timestamptz)
                 ORDER BY id DESC LIMIT 1
                 FOR KEY SHARE",
            )
            .bind(channel_id)
            .bind(message_id)
            .bind(retention_days)
            .fetch_optional(&mut *transaction)
            .await?;
            match previous {
                Some(previous) => {
                    sqlx::query(
                        "UPDATE channel_read_markers
                         SET last_read_message_id = $3, updated_at = statement_timestamp()
                         WHERE membership_id = $1 AND channel_id = $2",
                    )
                    .bind(member_id)
                    .bind(channel_id)
                    .bind(previous)
                    .execute(&mut *transaction)
                    .await?;
                }
                None => {
                    sqlx::query(
                        "DELETE FROM channel_read_markers
                         WHERE membership_id = $1 AND channel_id = $2",
                    )
                    .bind(member_id)
                    .bind(channel_id)
                    .execute(&mut *transaction)
                    .await?;
                }
            }
        }
        let summary = channel_summary_query(member_id, retention_days, Some(channel_id))
            .fetch_one(&mut *transaction)
            .await?
            .into_summary();
        transaction.commit().await?;
        Ok(summary)
    }

    pub(crate) async fn prune_text(&self, retention_days: i32) -> Result<bool, DatabaseError> {
        let mut transaction = self.0.begin().await?;
        let text_deleted = sqlx::query(
            "DELETE FROM text_messages
             WHERE created_at <= statement_timestamp() - make_interval(days => $1)",
        )
        .bind(retention_days)
        .execute(&mut *transaction)
        .await?
        .rows_affected()
            > 0;
        let direct_deleted = sqlx::query(
            "DELETE FROM direct_messages
             WHERE created_at <= statement_timestamp() - make_interval(days => $1)",
        )
        .bind(retention_days)
        .execute(&mut *transaction)
        .await?
        .rows_affected()
            > 0;
        if text_deleted || direct_deleted {
            sqlx::query(
                "DELETE FROM channel_read_markers m
                 WHERE NOT EXISTS (SELECT 1 FROM text_messages t WHERE t.id = m.last_read_message_id)
                   AND NOT EXISTS (SELECT 1 FROM text_messages t
                                   WHERE t.channel_id = m.channel_id
                                     AND t.id < m.last_read_message_id)",
            )
            .execute(&mut *transaction)
            .await?;
            sqlx::query(
                "UPDATE channel_read_markers m
                 SET last_read_message_id = (
                         SELECT max(t.id) FROM text_messages t
                         WHERE t.channel_id = m.channel_id AND t.id < m.last_read_message_id
                     ),
                     updated_at = statement_timestamp()
                 WHERE NOT EXISTS (SELECT 1 FROM text_messages t WHERE t.id = m.last_read_message_id)
                   AND EXISTS (SELECT 1 FROM text_messages t
                               WHERE t.channel_id = m.channel_id
                                 AND t.id < m.last_read_message_id)",
            )
            .execute(&mut *transaction)
            .await?;
            sqlx::query(
                "DELETE FROM direct_read_markers m
                 WHERE NOT EXISTS (SELECT 1 FROM direct_messages d WHERE d.id = m.last_read_message_id)
                   AND NOT EXISTS (SELECT 1 FROM direct_messages d
                                   WHERE d.conversation_id = m.conversation_id
                                     AND d.id < m.last_read_message_id)",
            )
            .execute(&mut *transaction)
            .await?;
            sqlx::query(
                "UPDATE direct_read_markers m
                 SET last_read_message_id = (
                         SELECT max(d.id) FROM direct_messages d
                         WHERE d.conversation_id = m.conversation_id AND d.id < m.last_read_message_id
                     ),
                     updated_at = statement_timestamp()
                 WHERE NOT EXISTS (SELECT 1 FROM direct_messages d WHERE d.id = m.last_read_message_id)
                   AND EXISTS (SELECT 1 FROM direct_messages d
                               WHERE d.conversation_id = m.conversation_id
                                 AND d.id < m.last_read_message_id)",
            )
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(text_deleted || direct_deleted)
    }
}

fn channel_summary_query(
    member_id: Uuid,
    retention_days: Option<i32>,
    channel_id: Option<Uuid>,
) -> sqlx::query::QueryAs<'static, sqlx::Postgres, ChannelSummaryRow, sqlx::postgres::PgArguments> {
    sqlx::query_as(
        "SELECT c.id AS channel_id,
                lm.id AS latest_message_id,
                mm.id AS latest_mention_id,
                rm.last_read_message_id,
                counts.unread_count,
                counts.mention_count
         FROM (
             SELECT id, name FROM channels WHERE kind = 'text' AND $3::uuid IS NULL
             UNION ALL
             SELECT id, name FROM channels WHERE kind = 'text' AND id = $3
         ) c
         LEFT JOIN channel_read_markers rm
           ON rm.membership_id = $1 AND rm.channel_id = c.id
         LEFT JOIN LATERAL (
             SELECT t.id
             FROM text_messages t
             WHERE t.channel_id = c.id
               AND t.author_id <> $1
               AND t.created_at > COALESCE(statement_timestamp() - make_interval(days => $2), '-infinity'::timestamptz)
             ORDER BY t.id DESC
             LIMIT 1
         ) lm ON true
         LEFT JOIN LATERAL (
             SELECT t.id
             FROM text_message_mentions tm
             JOIN text_messages t ON t.id = tm.message_id
             WHERE tm.membership_id = $1
               AND t.channel_id = c.id
               AND t.author_id <> $1
               AND t.created_at > COALESCE(statement_timestamp() - make_interval(days => $2), '-infinity'::timestamptz)
             ORDER BY t.id DESC
             LIMIT 1
         ) mm ON true
         LEFT JOIN LATERAL (
             SELECT count(*)::bigint AS unread_count,
                    count(*) FILTER (WHERE EXISTS (
                        SELECT 1 FROM text_message_mentions tm
                        WHERE tm.message_id = t.id AND tm.membership_id = $1
                    ))::bigint AS mention_count
             FROM text_messages t
             WHERE t.channel_id = c.id
               AND t.author_id <> $1
               AND t.id > COALESCE(rm.last_read_message_id, 0)
               AND t.created_at > COALESCE(statement_timestamp() - make_interval(days => $2), '-infinity'::timestamptz)
         ) counts ON true
         WHERE EXISTS (SELECT 1 FROM memberships WHERE id = $1 AND removed_at IS NULL)
         ORDER BY c.name, c.id",
    )
    .bind(member_id)
    .bind(retention_days)
    .bind(channel_id)
}

async fn retarget_channel_markers(
    connection: &mut PgConnection,
    channel_id: Uuid,
    deleted_id: i64,
    retention_days: Option<i32>,
) -> Result<(), sqlx::Error> {
    let previous = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM text_messages
         WHERE channel_id = $1 AND id < $2
           AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                     '-infinity'::timestamptz)
         ORDER BY id DESC LIMIT 1",
    )
    .bind(channel_id)
    .bind(deleted_id)
    .bind(retention_days)
    .fetch_optional(&mut *connection)
    .await?;
    match previous {
        Some(previous) => {
            sqlx::query(
                "UPDATE channel_read_markers
                 SET last_read_message_id = $3, updated_at = statement_timestamp()
                 WHERE channel_id = $1 AND last_read_message_id = $2",
            )
            .bind(channel_id)
            .bind(deleted_id)
            .bind(previous)
            .execute(connection)
            .await?;
        }
        None => {
            sqlx::query(
                "DELETE FROM channel_read_markers
                 WHERE channel_id = $1 AND last_read_message_id = $2",
            )
            .bind(channel_id)
            .bind(deleted_id)
            .execute(connection)
            .await?;
        }
    }
    Ok(())
}

async fn require_text_channel(
    connection: &mut PgConnection,
    channel_id: Uuid,
) -> Result<(), TextError> {
    let exists = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS (SELECT 1 FROM channels WHERE id = $1 AND kind = 'text')",
    )
    .bind(channel_id)
    .fetch_one(connection)
    .await?;
    if exists {
        Ok(())
    } else {
        Err(TextError::Rejected("No text channel has that ID."))
    }
}

async fn lock_text_channel(
    connection: &mut PgConnection,
    channel_id: Uuid,
) -> Result<bool, TextError> {
    sqlx::query_scalar("SELECT archived FROM channels WHERE id = $1 AND kind = 'text' FOR UPDATE")
        .bind(channel_id)
        .fetch_optional(connection)
        .await?
        .ok_or(TextError::Rejected("No text channel has that ID."))
}

async fn lock_retained_text(
    connection: &mut PgConnection,
    channel_id: Uuid,
    id: i64,
    retention_days: Option<i32>,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT author_id FROM text_messages WHERE id = $1 AND channel_id = $2
           AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                     '-infinity'::timestamptz)
         FOR NO KEY UPDATE",
    )
    .bind(id)
    .bind(channel_id)
    .bind(retention_days)
    .fetch_optional(connection)
    .await
}

async fn message_mention_ids(
    connection: &mut PgConnection,
    id: i64,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT membership_id FROM text_message_mentions WHERE message_id = $1 ORDER BY membership_id",
    )
    .bind(id)
    .fetch_all(connection)
    .await
}

async fn insert_mentions(
    connection: &mut PgConnection,
    id: i64,
    mentions: &[Uuid],
) -> Result<(), sqlx::Error> {
    if !mentions.is_empty() {
        sqlx::query(
            "INSERT INTO text_message_mentions (message_id, membership_id)
             SELECT $1, unnest($2::uuid[])",
        )
        .bind(id)
        .bind(mentions)
        .execute(connection)
        .await?;
    }
    Ok(())
}

fn parse_channel_id(id: &str) -> Result<Uuid, TextError> {
    Uuid::parse_str(id).map_err(|_| TextError::Rejected("The text channel ID is invalid."))
}

pub(super) fn parse_send_id(id: &str) -> Result<Uuid, TextError> {
    Uuid::parse_str(id).map_err(|_| TextError::Rejected("The send ID must be a UUID."))
}

pub(super) async fn is_active(
    connection: &mut PgConnection,
    member_id: Uuid,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM memberships WHERE id = $1 AND removed_at IS NULL)",
    )
    .bind(member_id)
    .fetch_one(connection)
    .await
}

pub(super) async fn lock_active_member(
    connection: &mut PgConnection,
    member_id: Uuid,
) -> Result<(), TextError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM memberships WHERE id = $1 AND removed_at IS NULL FOR SHARE",
    )
    .bind(member_id)
    .fetch_optional(connection)
    .await?
    .ok_or(TextError::MembershipRemoved)?;
    Ok(())
}

pub(super) async fn lock_active_member_for_update(
    connection: &mut PgConnection,
    member_id: Uuid,
) -> Result<(), TextError> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM memberships WHERE id = $1 AND removed_at IS NULL FOR UPDATE",
    )
    .bind(member_id)
    .fetch_optional(connection)
    .await?
    .ok_or(TextError::MembershipRemoved)?;
    Ok(())
}

async fn retained_message(
    connection: &mut PgConnection,
    member_id: Uuid,
    id: i64,
    retention_days: Option<i32>,
) -> Result<Option<TextMessage>, sqlx::Error> {
    let row = sqlx::query_as::<_, MessageRow>(
        "SELECT m.id, m.channel_id, m.author_id, m.author_name, m.body, m.edited_at_unix_ms,
                floor(extract(epoch FROM m.created_at) * 1000)::bigint AS sent_at_unix_ms,
                (extract(epoch FROM (m.created_at - (statement_timestamp() - make_interval(days => $3)))) * 1000)::bigint AS expires_in_ms,
                r.id AS reply_id,
                r.author_id AS reply_author_id,
                r.author_name AS reply_author_name,
                r.body AS reply_body,
                floor(extract(epoch FROM r.created_at) * 1000)::bigint AS reply_sent_at_unix_ms
         FROM text_messages m
         LEFT JOIN text_messages r ON r.id = m.reply_to_id
           AND r.created_at > COALESCE(statement_timestamp() - make_interval(days => $3), '-infinity'::timestamptz)
         WHERE m.id = $1 AND EXISTS (SELECT 1 FROM memberships WHERE id = $2 AND removed_at IS NULL)
           AND m.created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                     '-infinity'::timestamptz)",
    )
    .bind(id)
    .bind(member_id)
    .bind(retention_days)
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let id = row.id;
    let mut mentions = text_mentions(&mut *connection, &[id]).await?;
    let mut attachments = load_text_attachments(&mut *connection, &[id]).await?;
    let mut previews = load_text_previews(&mut *connection, &[id]).await?;
    Ok(Some(row.into_message(
        mentions.remove(&id).unwrap_or_default(),
        attachments.remove(&id).unwrap_or_default(),
        previews.remove(&id),
    )))
}

async fn filter_mentions(
    connection: &mut PgConnection,
    author_id: Uuid,
    mentions: &[String],
) -> Result<Vec<Uuid>, TextError> {
    let mut candidates = Vec::new();
    let mut seen = HashSet::new();
    for mention in mentions {
        let Ok(id) = Uuid::parse_str(mention) else {
            continue;
        };
        if id == author_id || !seen.insert(id) {
            continue;
        }
        candidates.push(id);
    }
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut active: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM memberships
         WHERE id = ANY($1::uuid[]) AND removed_at IS NULL
         ORDER BY id",
    )
    .bind(&candidates)
    .fetch_all(&mut *connection)
    .await?;
    active.truncate(16);
    Ok(active)
}

async fn text_mentions(
    connection: &mut PgConnection,
    message_ids: &[i64],
) -> Result<HashMap<i64, Vec<String>>, sqlx::Error> {
    let mut mentions = HashMap::new();
    if message_ids.is_empty() {
        return Ok(mentions);
    }
    let rows: Vec<(i64, Uuid)> = sqlx::query_as(
        "SELECT message_id, membership_id
         FROM text_message_mentions
         WHERE message_id = ANY($1::bigint[])
         ORDER BY message_id, membership_id",
    )
    .bind(message_ids.to_vec())
    .fetch_all(connection)
    .await?;
    for (message_id, membership_id) in rows {
        mentions
            .entry(message_id)
            .or_insert_with(Vec::new)
            .push(membership_id.to_string());
    }
    Ok(mentions)
}

pub(super) fn reply_preview(
    id: Option<i64>,
    author_id: Option<Uuid>,
    author_name: Option<String>,
    body: Option<String>,
    sent_at_unix_ms: Option<i64>,
) -> Option<ReplyPreview> {
    Some(ReplyPreview {
        id: id?,
        author_id: author_id?.to_string(),
        author_name: author_name?,
        excerpt: body?
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(160)
            .collect(),
        sent_at_unix_ms,
    })
}

#[derive(sqlx::FromRow)]
struct MessageRow {
    id: i64,
    channel_id: Uuid,
    author_id: Uuid,
    author_name: String,
    body: String,
    sent_at_unix_ms: i64,
    edited_at_unix_ms: Option<i64>,
    expires_in_ms: Option<i64>,
    reply_id: Option<i64>,
    reply_author_id: Option<Uuid>,
    reply_author_name: Option<String>,
    reply_body: Option<String>,
    reply_sent_at_unix_ms: Option<i64>,
}

impl MessageRow {
    fn into_message(
        self,
        mentions: Vec<String>,
        attachments: Vec<Attachment>,
        preview: Option<LinkPreview>,
    ) -> TextMessage {
        let reply_to = reply_preview(
            self.reply_id,
            self.reply_author_id,
            self.reply_author_name,
            self.reply_body,
            self.reply_sent_at_unix_ms,
        );
        TextMessage {
            id: self.id,
            channel_id: self.channel_id.to_string(),
            author_id: self.author_id.to_string(),
            author_name: self.author_name,
            body: self.body,
            sent_at_unix_ms: Some(self.sent_at_unix_ms),
            edited_at_unix_ms: self.edited_at_unix_ms,
            expires_in_ms: self.expires_in_ms,
            reply_to,
            mentions,
            attachments,
            preview,
        }
    }
}

#[derive(sqlx::FromRow)]
struct ChannelSummaryRow {
    channel_id: Uuid,
    latest_message_id: Option<i64>,
    latest_mention_id: Option<i64>,
    last_read_message_id: Option<i64>,
    unread_count: i64,
    mention_count: i64,
}

impl ChannelSummaryRow {
    fn into_summary(self) -> ChannelSummary {
        ChannelSummary {
            channel_id: self.channel_id.to_string(),
            latest_message_id: self.latest_message_id,
            latest_mention_id: self.latest_mention_id,
            last_read_message_id: self.last_read_message_id,
            unread_count: u32::try_from(self.unread_count).unwrap_or(u32::MAX),
            mention_count: u32::try_from(self.mention_count).unwrap_or(u32::MAX),
        }
    }
}
