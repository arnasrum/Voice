use sqlx::PgConnection;
use uuid::Uuid;
use voice_protocol::{Attachment, DirectConversation, DirectMessage, LinkPreview};

use super::attachments::{
    attach_direct_attachments, load_direct_attachments, parse_attachment_ids,
    validate_body_with_attachments,
};
use super::previews::load_direct_previews;
use super::text::{
    PAGE_SIZE, TEXT_EVENTS, is_active, lock_active_member, lock_active_member_for_update,
    parse_send_id, reply_preview,
};
use super::{Store, TextError, avatar_url, membership};

pub(crate) struct DirectHistoryPage {
    pub(crate) conversation_id: Uuid,
    pub(crate) messages: Vec<DirectMessage>,
    pub(crate) has_more: bool,
}

impl Store {
    pub(crate) async fn open_direct_conversation(
        &self,
        member_id: Uuid,
        other_id: &str,
        retention_days: Option<i32>,
    ) -> Result<DirectConversation, TextError> {
        let mut transaction = self.0.begin().await?;
        if !is_active(&mut transaction, member_id).await? {
            return Err(TextError::MembershipRemoved);
        }
        let unavailable = || TextError::Rejected("No active member has that ID.");
        let other_id = Uuid::parse_str(other_id).map_err(|_| unavailable())?;
        if other_id == member_id {
            return Err(TextError::Rejected(
                "You cannot start a direct-message conversation with yourself.",
            ));
        }
        // Match the membership lock order used by direct writes.
        if member_id < other_id {
            lock_active_member(&mut transaction, member_id).await?;
        }
        let other_active = sqlx::query_scalar::<_, bool>(
            "SELECT removed_at IS NULL FROM memberships WHERE id = $1 FOR SHARE",
        )
        .bind(other_id)
        .fetch_optional(&mut *transaction)
        .await?;
        if member_id > other_id {
            lock_active_member(&mut transaction, member_id).await?;
        }
        if other_active != Some(true) {
            return Err(unavailable());
        }
        let (low, high) = if member_id < other_id {
            (member_id, other_id)
        } else {
            (other_id, member_id)
        };
        let conversation_id: Uuid = sqlx::query_scalar(
            "INSERT INTO direct_conversations (member_low, member_high)
             VALUES ($1, $2)
             ON CONFLICT (member_low, member_high)
             DO UPDATE SET member_low = direct_conversations.member_low
             RETURNING id",
        )
        .bind(low)
        .bind(high)
        .fetch_one(&mut *transaction)
        .await?;
        let conversation = query_direct_conversations(
            &mut transaction,
            member_id,
            Some(conversation_id),
            retention_days,
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(unavailable)?;
        transaction.commit().await?;
        Ok(conversation)
    }

    pub(crate) async fn direct_conversations(
        &self,
        member_id: Uuid,
        retention_days: Option<i32>,
    ) -> Result<Vec<DirectConversation>, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member(&mut transaction, member_id).await?;
        let conversations =
            query_direct_conversations(&mut transaction, member_id, None, retention_days).await?;
        transaction.commit().await?;
        Ok(conversations)
    }

    pub(crate) async fn typing_direct_access(
        &self,
        member_id: Uuid,
        conversation_id: &str,
    ) -> Result<(Uuid, String), TextError> {
        let mut connection = self.0.acquire().await?;
        let unavailable =
            || TextError::Rejected("This direct-message conversation is unavailable.");
        let conversation_id = Uuid::parse_str(conversation_id).map_err(|_| unavailable())?;
        let Some(other_id) = participant_other(&mut connection, conversation_id, member_id).await?
        else {
            if !is_active(&mut connection, member_id).await? {
                return Err(TextError::MembershipRemoved);
            }
            return Err(unavailable());
        };
        let rows = sqlx::query_as::<_, (Uuid, String, bool)>(
            "SELECT id, display_name, removed_at IS NULL
             FROM memberships WHERE id IN ($1, $2) ORDER BY id",
        )
        .bind(member_id)
        .bind(other_id)
        .fetch_all(&mut *connection)
        .await?;
        let mut sender_name = None;
        let mut other_active = false;
        for (id, name, active) in rows {
            if id == member_id {
                if active {
                    sender_name = Some(name);
                } else {
                    return Err(TextError::MembershipRemoved);
                }
            } else {
                other_active = active;
            }
        }
        let sender_name = sender_name.ok_or(TextError::MembershipRemoved)?;
        if !other_active {
            return Err(TextError::Rejected(
                "This member is no longer available for direct messages.",
            ));
        }
        Ok((conversation_id, sender_name))
    }

    pub(crate) async fn direct_conversation(
        &self,
        member_id: Uuid,
        conversation_id: &str,
        retention_days: Option<i32>,
    ) -> Result<DirectConversation, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member(&mut transaction, member_id).await?;
        let unavailable =
            || TextError::Rejected("This direct-message conversation is unavailable.");
        let conversation_id = Uuid::parse_str(conversation_id).map_err(|_| unavailable())?;
        let conversation = query_direct_conversations(
            &mut transaction,
            member_id,
            Some(conversation_id),
            retention_days,
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(unavailable)?;
        transaction.commit().await?;
        Ok(conversation)
    }

    pub(crate) async fn mark_direct_read(
        &self,
        member_id: Uuid,
        conversation_id: &str,
        message_id: Option<i64>,
        retention_days: Option<i32>,
    ) -> Result<DirectConversation, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member_for_update(&mut transaction, member_id).await?;
        let unavailable =
            || TextError::Rejected("This direct-message conversation is unavailable.");
        let conversation_id = Uuid::parse_str(conversation_id).map_err(|_| unavailable())?;
        if participant_other(&mut transaction, conversation_id, member_id)
            .await?
            .is_none()
        {
            return Err(unavailable());
        }
        let target = match message_id {
            Some(id) => {
                if id <= 0 {
                    return Err(TextError::Rejected("The read marker is invalid."));
                }
                let exists = sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM direct_messages
                     WHERE id = $1 AND conversation_id = $2
                       AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                                 '-infinity'::timestamptz)
                     FOR KEY SHARE",
                )
                .bind(id)
                .bind(conversation_id)
                .bind(retention_days)
                .fetch_optional(&mut *transaction)
                .await?;
                if exists.is_none() {
                    return Err(TextError::Rejected(
                        "The read marker is no longer available in this conversation.",
                    ));
                }
                Some(id)
            }
            None => {
                sqlx::query_scalar::<_, i64>(
                    "SELECT id FROM direct_messages
                     WHERE conversation_id = $1
                       AND created_at > COALESCE(statement_timestamp() - make_interval(days => $2),
                                                 '-infinity'::timestamptz)
                     ORDER BY id DESC LIMIT 1
                     FOR KEY SHARE",
                )
                .bind(conversation_id)
                .bind(retention_days)
                .fetch_optional(&mut *transaction)
                .await?
            }
        };
        if let Some(id) = target {
            sqlx::query(
                "INSERT INTO direct_read_markers (membership_id, conversation_id, last_read_message_id)
                 VALUES ($1, $2, $3)
                 ON CONFLICT (membership_id, conversation_id) DO UPDATE SET
                     last_read_message_id = GREATEST(
                         direct_read_markers.last_read_message_id,
                         EXCLUDED.last_read_message_id
                     ),
                     updated_at = statement_timestamp()",
            )
            .bind(member_id)
            .bind(conversation_id)
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        }
        let conversation = query_direct_conversations(
            &mut transaction,
            member_id,
            Some(conversation_id),
            retention_days,
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(unavailable)?;
        transaction.commit().await?;
        Ok(conversation)
    }

    pub(crate) async fn mark_direct_unread(
        &self,
        member_id: Uuid,
        conversation_id: &str,
        message_id: i64,
        retention_days: Option<i32>,
    ) -> Result<DirectConversation, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member_for_update(&mut transaction, member_id).await?;
        let unavailable =
            || TextError::Rejected("This direct-message conversation is unavailable.");
        let conversation_id = Uuid::parse_str(conversation_id).map_err(|_| unavailable())?;
        if participant_other(&mut transaction, conversation_id, member_id)
            .await?
            .is_none()
        {
            return Err(unavailable());
        }
        if message_id <= 0 {
            return Err(TextError::Rejected("The unread marker is invalid."));
        }
        let exists = sqlx::query_scalar::<_, i64>(
            "SELECT id FROM direct_messages
             WHERE id = $1 AND conversation_id = $2
               AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                         '-infinity'::timestamptz)
             FOR KEY SHARE",
        )
        .bind(message_id)
        .bind(conversation_id)
        .bind(retention_days)
        .fetch_optional(&mut *transaction)
        .await?;
        if exists.is_none() {
            return Err(TextError::Rejected(
                "The unread marker is no longer available in this conversation.",
            ));
        }
        let current = sqlx::query_scalar::<_, i64>(
            "SELECT last_read_message_id FROM direct_read_markers
             WHERE membership_id = $1 AND conversation_id = $2
             FOR UPDATE",
        )
        .bind(member_id)
        .bind(conversation_id)
        .fetch_optional(&mut *transaction)
        .await?;
        if let Some(current) = current
            && current >= message_id
        {
            let previous = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM direct_messages
                 WHERE conversation_id = $1 AND id < $2
                   AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                             '-infinity'::timestamptz)
                 ORDER BY id DESC LIMIT 1
                 FOR KEY SHARE",
            )
            .bind(conversation_id)
            .bind(message_id)
            .bind(retention_days)
            .fetch_optional(&mut *transaction)
            .await?;
            match previous {
                Some(previous) => {
                    sqlx::query(
                        "UPDATE direct_read_markers
                         SET last_read_message_id = $3, updated_at = statement_timestamp()
                         WHERE membership_id = $1 AND conversation_id = $2",
                    )
                    .bind(member_id)
                    .bind(conversation_id)
                    .bind(previous)
                    .execute(&mut *transaction)
                    .await?;
                }
                None => {
                    sqlx::query(
                        "DELETE FROM direct_read_markers
                         WHERE membership_id = $1 AND conversation_id = $2",
                    )
                    .bind(member_id)
                    .bind(conversation_id)
                    .execute(&mut *transaction)
                    .await?;
                }
            }
        }
        let conversation = query_direct_conversations(
            &mut transaction,
            member_id,
            Some(conversation_id),
            retention_days,
        )
        .await?
        .into_iter()
        .next()
        .ok_or_else(unavailable)?;
        transaction.commit().await?;
        Ok(conversation)
    }

    pub(crate) async fn direct_history(
        &self,
        member_id: Uuid,
        conversation_id: &str,
        before: Option<i64>,
        retention_days: Option<i32>,
    ) -> Result<DirectHistoryPage, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member(&mut transaction, member_id).await?;
        let parse = || TextError::Rejected("This direct-message conversation is unavailable.");
        let conversation_id = Uuid::parse_str(conversation_id).map_err(|_| parse())?;
        if before.is_some_and(|id| id <= 0) {
            return Err(TextError::Rejected("The history cursor is invalid."));
        }
        if participant_other(&mut transaction, conversation_id, member_id)
            .await?
            .is_none()
        {
            return Err(parse());
        }
        let mut rows = sqlx::query_as::<_, DirectMessageRow>(
            "SELECT dm.id, dm.conversation_id, dm.author_id, dm.author_name, dm.body, dm.edited_at_unix_ms,
                    floor(extract(epoch FROM dm.created_at) * 1000)::bigint AS sent_at_unix_ms,
                    (extract(epoch FROM (dm.created_at - (statement_timestamp() - make_interval(days => $3)))) * 1000)::bigint AS expires_in_ms,
                    r.id AS reply_id,
                    r.author_id AS reply_author_id,
                    r.author_name AS reply_author_name,
                    r.body AS reply_body,
                    floor(extract(epoch FROM r.created_at) * 1000)::bigint AS reply_sent_at_unix_ms
             FROM direct_messages dm
             LEFT JOIN direct_messages r ON r.id = dm.reply_to_id
               AND r.created_at > COALESCE(statement_timestamp() - make_interval(days => $3), '-infinity'::timestamptz)
             WHERE dm.conversation_id = $1 AND ($2::bigint IS NULL OR dm.id < $2)
               AND dm.created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                         '-infinity'::timestamptz)
             ORDER BY dm.id DESC LIMIT $4",
        )
        .bind(conversation_id)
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
        let mut attachments = load_direct_attachments(&mut transaction, &ids).await?;
        let mut previews = load_direct_previews(&mut transaction, &ids).await?;
        let messages = rows
            .into_iter()
            .rev()
            .map(|row| {
                let id = row.id;
                row.into_message(
                    attachments.remove(&id).unwrap_or_default(),
                    previews.remove(&id),
                )
            })
            .collect();
        transaction.commit().await?;
        Ok(DirectHistoryPage {
            conversation_id,
            messages,
            has_more,
        })
    }

    pub(crate) async fn send_direct(
        &self,
        member_id: Uuid,
        conversation_id: &str,
        send_id: &str,
        body: String,
        reply_to: Option<i64>,
        attachments: &[String],
        retention_days: Option<i32>,
    ) -> Result<Option<DirectMessage>, TextError> {
        let mut transaction = self.0.begin().await?;
        if !is_active(&mut transaction, member_id).await? {
            return Err(TextError::MembershipRemoved);
        }
        let send_id = parse_send_id(send_id)?;
        if let Some(id) = sqlx::query_scalar::<_, i64>(
            "SELECT message_id FROM direct_send_receipts
             WHERE membership_id = $1 AND send_id = $2",
        )
        .bind(member_id)
        .bind(send_id)
        .fetch_optional(&mut *transaction)
        .await?
        {
            lock_active_member(&mut transaction, member_id).await?;
            let message =
                retained_direct_message(&mut transaction, id, None, retention_days).await?;
            transaction.commit().await?;
            return Ok(message);
        }

        let attachment_ids = parse_attachment_ids(attachments)?;
        validate_body_with_attachments(&body, attachment_ids.len())?;
        let (conversation_id, author_name) =
            lock_direct_write(&mut transaction, member_id, conversation_id).await?;
        if let Some(target) = reply_to {
            if target <= 0 {
                return Err(TextError::Rejected("The reply target is invalid."));
            }
            let target_exists = sqlx::query_scalar::<_, i64>(
                "SELECT id FROM direct_messages
                 WHERE id = $1 AND conversation_id = $2
                   AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                             '-infinity'::timestamptz)
                 FOR KEY SHARE",
            )
            .bind(target)
            .bind(conversation_id)
            .bind(retention_days)
            .fetch_optional(&mut *transaction)
            .await?;
            if target_exists.is_none() {
                return Err(TextError::Rejected(
                    "The reply target is no longer available in this conversation.",
                ));
            }
        }

        let id: i64 = sqlx::query_scalar(
            "INSERT INTO direct_messages (conversation_id, author_id, author_name, body, reply_to_id)
             VALUES ($1, $2, $3, $4, $5)
             RETURNING id",
        )
        .bind(conversation_id)
        .bind(member_id)
        .bind(&author_name)
        .bind(&body)
        .bind(reply_to)
        .fetch_one(&mut *transaction)
        .await?;
        attach_direct_attachments(
            &mut transaction,
            member_id,
            conversation_id,
            id,
            &attachment_ids,
        )
        .await?;
        sqlx::query(
            "INSERT INTO direct_send_receipts (membership_id, send_id, message_id)
             VALUES ($1, $2, $3)",
        )
        .bind(member_id)
        .bind(send_id)
        .bind(id)
        .execute(&mut *transaction)
        .await?;
        let message =
            retained_direct_message(&mut transaction, id, Some(conversation_id), retention_days)
                .await?;
        transaction.commit().await?;
        Ok(message)
    }

    pub(crate) async fn edit_direct(
        &self,
        member_id: Uuid,
        conversation_id: &str,
        id: i64,
        body: String,
        retention_days: Option<i32>,
    ) -> Result<DirectMessage, TextError> {
        let mut transaction = self.0.begin().await?;
        let (conversation_id, _) =
            lock_direct_write(&mut transaction, member_id, conversation_id).await?;
        let unavailable = || TextError::Rejected("This direct message is no longer available.");
        let (author_id, has_attachments) = sqlx::query_as::<_, (Uuid, bool)>(
            "SELECT author_id, EXISTS (SELECT 1 FROM attachments WHERE direct_message_id = dm.id)
             FROM direct_messages dm
             WHERE dm.id = $1 AND dm.conversation_id = $2
               AND dm.created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                            '-infinity'::timestamptz)
             FOR NO KEY UPDATE",
        )
        .bind(id)
        .bind(conversation_id)
        .bind(retention_days)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or_else(unavailable)?;
        if author_id != member_id {
            return Err(TextError::Rejected("You can only edit your own messages."));
        }
        validate_body_with_attachments(&body, has_attachments as usize)?;
        sqlx::query(
            "UPDATE direct_messages
             SET body = $2, preview_attempted = false,
                 edited_at_unix_ms = GREATEST(edited_at_unix_ms + 1,
                     floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint)
             WHERE id = $1",
        )
        .bind(id)
        .bind(body)
        .execute(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM link_previews WHERE direct_message_id = $1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        let message =
            retained_direct_message(&mut transaction, id, Some(conversation_id), retention_days)
                .await?
                .ok_or_else(unavailable)?;
        notify_direct_mutation(&mut transaction, conversation_id, id, "direct_edit").await?;
        transaction.commit().await?;
        Ok(message)
    }

    pub(crate) async fn delete_direct(
        &self,
        member_id: Uuid,
        conversation_id: &str,
        id: i64,
        retention_days: Option<i32>,
    ) -> Result<(), TextError> {
        let mut transaction = self.0.begin().await?;
        let (conversation_id, _) =
            lock_direct_write(&mut transaction, member_id, conversation_id).await?;
        let author_id = sqlx::query_scalar::<_, Uuid>(
            "SELECT author_id FROM direct_messages
             WHERE id = $1 AND conversation_id = $2
               AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                         '-infinity'::timestamptz)
             FOR UPDATE",
        )
        .bind(id)
        .bind(conversation_id)
        .bind(retention_days)
        .fetch_optional(&mut *transaction)
        .await?;
        if let Some(author_id) = author_id {
            if author_id != member_id {
                return Err(TextError::Rejected(
                    "You can only delete your own messages.",
                ));
            }
            sqlx::query("DELETE FROM direct_messages WHERE id = $1")
                .bind(id)
                .execute(&mut *transaction)
                .await?;
            retarget_direct_markers(&mut transaction, conversation_id, id, retention_days).await?;
            notify_direct_mutation(&mut transaction, conversation_id, id, "direct_delete").await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    pub(crate) async fn live_direct_message(
        &self,
        member_id: Uuid,
        conversation_id: Uuid,
        id: i64,
        retention_days: Option<i32>,
    ) -> Result<Option<DirectMessage>, TextError> {
        let mut transaction = self.0.begin().await?;
        if !live_direct_participants(&mut transaction, member_id, conversation_id).await? {
            return Ok(None);
        }
        let message =
            retained_direct_message(&mut transaction, id, Some(conversation_id), retention_days)
                .await?;
        transaction.commit().await?;
        Ok(message)
    }

    pub(crate) async fn live_direct_last_message(
        &self,
        member_id: Uuid,
        conversation_id: Uuid,
        retention_days: Option<i32>,
    ) -> Result<Option<Option<DirectMessage>>, TextError> {
        let mut transaction = self.0.begin().await?;
        if !live_direct_participants(&mut transaction, member_id, conversation_id).await? {
            return Ok(None);
        }
        let message =
            last_direct_message(&mut transaction, conversation_id, retention_days).await?;
        transaction.commit().await?;
        Ok(Some(message))
    }
}

async fn retarget_direct_markers(
    connection: &mut PgConnection,
    conversation_id: Uuid,
    deleted_id: i64,
    retention_days: Option<i32>,
) -> Result<(), sqlx::Error> {
    let previous = sqlx::query_scalar::<_, i64>(
        "SELECT id FROM direct_messages
         WHERE conversation_id = $1 AND id < $2
           AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                     '-infinity'::timestamptz)
         ORDER BY id DESC LIMIT 1",
    )
    .bind(conversation_id)
    .bind(deleted_id)
    .bind(retention_days)
    .fetch_optional(&mut *connection)
    .await?;
    match previous {
        Some(previous) => {
            sqlx::query(
                "UPDATE direct_read_markers
                 SET last_read_message_id = $3, updated_at = statement_timestamp()
                 WHERE conversation_id = $1 AND last_read_message_id = $2",
            )
            .bind(conversation_id)
            .bind(deleted_id)
            .bind(previous)
            .execute(connection)
            .await?;
        }
        None => {
            sqlx::query(
                "DELETE FROM direct_read_markers
                 WHERE conversation_id = $1 AND last_read_message_id = $2",
            )
            .bind(conversation_id)
            .bind(deleted_id)
            .execute(connection)
            .await?;
        }
    }
    Ok(())
}

fn direct_conversation_query(
    member_id: Uuid,
    retention_days: Option<i32>,
    conversation_id: Option<Uuid>,
) -> sqlx::query::QueryAs<'static, sqlx::Postgres, ConversationRow, sqlx::postgres::PgArguments> {
    sqlx::query_as(
        "SELECT c.id AS conversation_id,
                m.id AS other_id,
                m.display_name AS other_display_name,
                m.username AS other_username,
                m.is_admin AS other_is_admin,
                m.thumbnail_hash AS other_thumbnail_hash,
                m.removed_at IS NULL AS other_active,
                rm.last_read_message_id,
                counts.unread_count,
                counts.mention_count,
                lm.id AS message_id,
                lm.author_id,
                lm.author_name,
                lm.body,
                lm.sent_at_unix_ms,
                lm.edited_at_unix_ms,
                lm.expires_in_ms,
                lm.reply_id,
                lm.reply_author_id,
                lm.reply_author_name,
                lm.reply_body,
                lm.reply_sent_at_unix_ms
         FROM direct_conversations c
         JOIN memberships m
           ON m.id = CASE WHEN c.member_low = $1 THEN c.member_high ELSE c.member_low END
         LEFT JOIN direct_read_markers rm
           ON rm.membership_id = $1 AND rm.conversation_id = c.id
         LEFT JOIN LATERAL (
             SELECT dm.id, dm.author_id, dm.author_name, dm.body, dm.edited_at_unix_ms,
                    floor(extract(epoch FROM dm.created_at) * 1000)::bigint AS sent_at_unix_ms,
                    (extract(epoch FROM (dm.created_at - (statement_timestamp() - make_interval(days => $2)))) * 1000)::bigint AS expires_in_ms,
                    r.id AS reply_id,
                    r.author_id AS reply_author_id,
                    r.author_name AS reply_author_name,
                    r.body AS reply_body,
                    floor(extract(epoch FROM r.created_at) * 1000)::bigint AS reply_sent_at_unix_ms
             FROM direct_messages dm
             LEFT JOIN direct_messages r ON r.id = dm.reply_to_id
               AND r.created_at > COALESCE(statement_timestamp() - make_interval(days => $2), '-infinity'::timestamptz)
             WHERE dm.conversation_id = c.id
               AND dm.created_at > COALESCE(statement_timestamp() - make_interval(days => $2), '-infinity'::timestamptz)
             ORDER BY dm.id DESC
             LIMIT 1
         ) lm ON true
         LEFT JOIN LATERAL (
             SELECT count(*)::bigint AS unread_count,
                    0::bigint AS mention_count
             FROM direct_messages dm
             WHERE dm.conversation_id = c.id
               AND dm.author_id <> $1
               AND dm.id > COALESCE(rm.last_read_message_id, 0)
               AND dm.created_at > COALESCE(statement_timestamp() - make_interval(days => $2), '-infinity'::timestamptz)
         ) counts ON true
         WHERE (c.member_low = $1 OR c.member_high = $1)
           AND ($3::uuid IS NULL OR c.id = $3)
         ORDER BY COALESCE(lm.id, 0) DESC, m.display_name_key, c.id",
    )
    .bind(member_id)
    .bind(retention_days)
    .bind(conversation_id)
}

async fn query_direct_conversations(
    connection: &mut PgConnection,
    member_id: Uuid,
    conversation_id: Option<Uuid>,
    retention_days: Option<i32>,
) -> Result<Vec<DirectConversation>, sqlx::Error> {
    let rows = direct_conversation_query(member_id, retention_days, conversation_id)
        .fetch_all(&mut *connection)
        .await?;
    let message_ids: Vec<i64> = rows.iter().filter_map(|row| row.message_id).collect();
    let mut attachments = load_direct_attachments(connection, &message_ids).await?;
    let mut previews = load_direct_previews(connection, &message_ids).await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let message_id = row.message_id;
            let attachments = message_id
                .and_then(|id| attachments.remove(&id))
                .unwrap_or_default();
            let preview = message_id.and_then(|id| previews.remove(&id));
            row.into_conversation(attachments, preview)
        })
        .collect())
}

async fn lock_direct_write(
    connection: &mut PgConnection,
    member_id: Uuid,
    conversation_id: &str,
) -> Result<(Uuid, String), TextError> {
    if let Ok(conversation_id) = Uuid::parse_str(conversation_id)
        && let Some(other_id) = participant_other(connection, conversation_id, member_id).await?
    {
        // Take membership locks in UUID order, and hold them through commit to exclude removals.
        let rows = sqlx::query_as::<_, (Uuid, String, bool)>(
            "SELECT id, display_name, removed_at IS NULL FROM memberships
             WHERE id IN ($1, $2) ORDER BY id FOR NO KEY UPDATE",
        )
        .bind(member_id)
        .bind(other_id)
        .fetch_all(connection)
        .await?;
        let mut author_name = None;
        let mut other_active = false;
        for (id, name, active) in rows {
            if id == member_id {
                author_name = active.then_some(name);
            } else {
                other_active = active;
            }
        }
        let author_name = author_name.ok_or(TextError::MembershipRemoved)?;
        return if other_active {
            Ok((conversation_id, author_name))
        } else {
            Err(TextError::Rejected(
                "This member is no longer available for direct messages.",
            ))
        };
    }
    if !is_active(connection, member_id).await? {
        return Err(TextError::MembershipRemoved);
    }
    Err(TextError::Rejected(
        "This direct-message conversation is unavailable.",
    ))
}

async fn live_direct_participants(
    connection: &mut PgConnection,
    member_id: Uuid,
    conversation_id: Uuid,
) -> Result<bool, TextError> {
    let rows = sqlx::query_as::<_, (Uuid, bool)>(
        "SELECT m.id, m.removed_at IS NULL
         FROM direct_conversations c
         JOIN memberships m ON m.id IN (c.member_low, c.member_high)
         WHERE c.id = $1 AND $2 IN (c.member_low, c.member_high)
         ORDER BY m.id FOR SHARE OF m",
    )
    .bind(conversation_id)
    .bind(member_id)
    .fetch_all(connection)
    .await?;
    if rows.iter().any(|&(id, active)| id == member_id && !active) {
        return Err(TextError::MembershipRemoved);
    }
    Ok(rows.len() == 2 && rows.iter().all(|&(_, active)| active))
}

pub(super) async fn notify_direct_mutation(
    connection: &mut PgConnection,
    conversation_id: Uuid,
    id: i64,
    kind: &'static str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "SELECT pg_notify($1, format('%s:%s:%s:%s:%s', $2::text, id, $4::bigint, member_low, member_high))
         FROM direct_conversations WHERE id = $3",
    )
    .bind(TEXT_EVENTS)
    .bind(kind)
    .bind(conversation_id)
    .bind(id)
    .execute(connection)
    .await?;
    Ok(())
}

async fn last_direct_message(
    connection: &mut PgConnection,
    conversation_id: Uuid,
    retention_days: Option<i32>,
) -> Result<Option<DirectMessage>, sqlx::Error> {
    let row = sqlx::query_as::<_, DirectMessageRow>(
        "SELECT dm.id, dm.conversation_id, dm.author_id, dm.author_name, dm.body, dm.edited_at_unix_ms,
                floor(extract(epoch FROM dm.created_at) * 1000)::bigint AS sent_at_unix_ms,
                (extract(epoch FROM (dm.created_at - (statement_timestamp() - make_interval(days => $2)))) * 1000)::bigint AS expires_in_ms,
                r.id AS reply_id,
                r.author_id AS reply_author_id,
                r.author_name AS reply_author_name,
                r.body AS reply_body,
                floor(extract(epoch FROM r.created_at) * 1000)::bigint AS reply_sent_at_unix_ms
         FROM direct_messages dm
         LEFT JOIN direct_messages r ON r.id = dm.reply_to_id
           AND r.created_at > COALESCE(statement_timestamp() - make_interval(days => $2), '-infinity'::timestamptz)
         WHERE dm.conversation_id = $1
           AND dm.created_at > COALESCE(statement_timestamp() - make_interval(days => $2),
                                     '-infinity'::timestamptz)
         ORDER BY dm.id DESC LIMIT 1",
    )
    .bind(conversation_id)
    .bind(retention_days)
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let id = row.id;
    let mut attachments = load_direct_attachments(&mut *connection, &[id]).await?;
    let mut previews = load_direct_previews(&mut *connection, &[id]).await?;
    Ok(Some(row.into_message(
        attachments.remove(&id).unwrap_or_default(),
        previews.remove(&id),
    )))
}

async fn retained_direct_message(
    connection: &mut PgConnection,
    id: i64,
    conversation_id: Option<Uuid>,
    retention_days: Option<i32>,
) -> Result<Option<DirectMessage>, sqlx::Error> {
    let row = sqlx::query_as::<_, DirectMessageRow>(
        "SELECT dm.id, dm.conversation_id, dm.author_id, dm.author_name, dm.body, dm.edited_at_unix_ms,
                floor(extract(epoch FROM dm.created_at) * 1000)::bigint AS sent_at_unix_ms,
                (extract(epoch FROM (dm.created_at - (statement_timestamp() - make_interval(days => $2)))) * 1000)::bigint AS expires_in_ms,
                r.id AS reply_id,
                r.author_id AS reply_author_id,
                r.author_name AS reply_author_name,
                r.body AS reply_body,
                floor(extract(epoch FROM r.created_at) * 1000)::bigint AS reply_sent_at_unix_ms
         FROM direct_messages dm
         LEFT JOIN direct_messages r ON r.id = dm.reply_to_id
           AND r.created_at > COALESCE(statement_timestamp() - make_interval(days => $2), '-infinity'::timestamptz)
         WHERE dm.id = $1 AND ($3::uuid IS NULL OR dm.conversation_id = $3)
           AND dm.created_at > COALESCE(statement_timestamp() - make_interval(days => $2),
                                     '-infinity'::timestamptz)",
    )
    .bind(id)
    .bind(retention_days)
    .bind(conversation_id)
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let id = row.id;
    let mut attachments = load_direct_attachments(&mut *connection, &[id]).await?;
    let mut previews = load_direct_previews(&mut *connection, &[id]).await?;
    Ok(Some(row.into_message(
        attachments.remove(&id).unwrap_or_default(),
        previews.remove(&id),
    )))
}

/// The other participant's id, but only when `member_id` is a participant.
/// `None` covers missing, invalid, and non-participant conversations with one
/// indistinguishable outcome.
async fn participant_other(
    connection: &mut PgConnection,
    conversation_id: Uuid,
    member_id: Uuid,
) -> Result<Option<Uuid>, sqlx::Error> {
    sqlx::query_scalar::<_, Uuid>(
        "SELECT m.id
         FROM direct_conversations c
         JOIN memberships m
           ON m.id = CASE WHEN c.member_low = $2 THEN c.member_high ELSE c.member_low END
         WHERE c.id = $1 AND (c.member_low = $2 OR c.member_high = $2)",
    )
    .bind(conversation_id)
    .bind(member_id)
    .fetch_optional(connection)
    .await
}

#[derive(sqlx::FromRow)]
struct DirectMessageRow {
    id: i64,
    conversation_id: Uuid,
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

impl DirectMessageRow {
    fn into_message(
        self,
        attachments: Vec<Attachment>,
        preview: Option<LinkPreview>,
    ) -> DirectMessage {
        let reply_to = reply_preview(
            self.reply_id,
            self.reply_author_id,
            self.reply_author_name,
            self.reply_body,
            self.reply_sent_at_unix_ms,
        );
        DirectMessage {
            id: self.id,
            conversation_id: self.conversation_id.to_string(),
            author_id: self.author_id.to_string(),
            author_name: self.author_name,
            body: self.body,
            sent_at_unix_ms: Some(self.sent_at_unix_ms),
            edited_at_unix_ms: self.edited_at_unix_ms,
            expires_in_ms: self.expires_in_ms,
            reply_to,
            attachments,
            preview,
        }
    }
}

#[derive(sqlx::FromRow)]
struct ConversationRow {
    conversation_id: Uuid,
    other_id: Uuid,
    other_display_name: String,
    other_username: Option<String>,
    other_is_admin: bool,
    other_thumbnail_hash: Option<String>,
    other_active: bool,
    last_read_message_id: Option<i64>,
    unread_count: i64,
    mention_count: i64,
    message_id: Option<i64>,
    author_id: Option<Uuid>,
    author_name: Option<String>,
    body: Option<String>,
    sent_at_unix_ms: Option<i64>,
    edited_at_unix_ms: Option<i64>,
    expires_in_ms: Option<i64>,
    reply_id: Option<i64>,
    reply_author_id: Option<Uuid>,
    reply_author_name: Option<String>,
    reply_body: Option<String>,
    reply_sent_at_unix_ms: Option<i64>,
}

impl ConversationRow {
    fn into_conversation(
        self,
        attachments: Vec<Attachment>,
        preview: Option<LinkPreview>,
    ) -> DirectConversation {
        let avatar = self
            .other_thumbnail_hash
            .as_deref()
            .map(|hash| avatar_url(self.other_id, hash));
        let last_message = self.message_id.map(|id| DirectMessage {
            id,
            conversation_id: self.conversation_id.to_string(),
            author_id: self.author_id.map(|id| id.to_string()).unwrap_or_default(),
            author_name: self.author_name.unwrap_or_default(),
            body: self.body.unwrap_or_default(),
            sent_at_unix_ms: self.sent_at_unix_ms,
            edited_at_unix_ms: self.edited_at_unix_ms,
            expires_in_ms: self.expires_in_ms,
            reply_to: reply_preview(
                self.reply_id,
                self.reply_author_id,
                self.reply_author_name,
                self.reply_body,
                self.reply_sent_at_unix_ms,
            ),
            attachments,
            preview,
        });
        DirectConversation {
            id: self.conversation_id.to_string(),
            member: membership(
                self.other_id,
                self.other_display_name,
                self.other_username,
                self.other_is_admin,
                avatar,
            ),
            available: self.other_active,
            last_message,
            last_read_message_id: self.last_read_message_id,
            unread_count: u32::try_from(self.unread_count).unwrap_or(u32::MAX),
            mention_count: u32::try_from(self.mention_count).unwrap_or(u32::MAX),
        }
    }
}
