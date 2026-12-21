use sqlx::{PgConnection, postgres::PgListener};
use uuid::Uuid;
use voice_protocol::{Channel, TextMessage};

use super::{ChannelRow, DatabaseError, Store};

const PAGE_SIZE: usize = 50;
const MAX_BODY_BYTES: usize = 4096;
const MAX_RECONCILE_IDS: usize = 256;
const TEXT_EVENTS: &str = "voice_text_events";

pub(crate) struct HistoryPage {
    pub(crate) channel_id: Uuid,
    pub(crate) messages: Vec<TextMessage>,
    pub(crate) has_more: bool,
}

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

    pub(crate) async fn list_text_channels(&self) -> Result<Vec<Channel>, DatabaseError> {
        Ok(sqlx::query_as::<_, ChannelRow>(
            "SELECT id, name, kind, archived FROM channels WHERE kind = 'text' ORDER BY name, id",
        )
        .fetch_all(&self.0)
        .await?
        .into_iter()
        .map(Channel::from)
        .collect())
    }

    pub(crate) async fn create_text_channel(&self, name: &str) -> Result<Channel, DatabaseError> {
        Ok(sqlx::query_as::<_, ChannelRow>(
            "INSERT INTO channels (name, kind) VALUES ($1, 'text')
             RETURNING id, name, kind, archived",
        )
        .bind(name)
        .fetch_one(&self.0)
        .await?
        .into())
    }

    pub(crate) async fn rename_text_channel(
        &self,
        id: Uuid,
        name: &str,
    ) -> Result<bool, DatabaseError> {
        let result = sqlx::query("UPDATE channels SET name = $2 WHERE id = $1 AND kind = 'text'")
            .bind(id)
            .bind(name)
            .execute(&self.0)
            .await?;
        Ok(result.rows_affected() != 0)
    }

    pub(crate) async fn set_text_channel_archived(
        &self,
        id: Uuid,
        archived: bool,
    ) -> Result<bool, DatabaseError> {
        let result =
            sqlx::query("UPDATE channels SET archived = $2 WHERE id = $1 AND kind = 'text'")
                .bind(id)
                .bind(archived)
                .execute(&self.0)
                .await?;
        Ok(result.rows_affected() != 0)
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

    pub(crate) async fn text_history(
        &self,
        member_id: Uuid,
        channel_id: &str,
        before: Option<i64>,
        retention_days: Option<i32>,
    ) -> Result<HistoryPage, TextError> {
        let mut transaction = self.0.begin().await?;
        lock_active_member(&mut transaction, member_id).await?;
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
            "SELECT id, channel_id, author_id, author_name, body,
                    (extract(epoch FROM (created_at - (statement_timestamp() - make_interval(days => $3)))) * 1000)::bigint AS expires_in_ms
             FROM text_messages
             WHERE channel_id = $1 AND ($2::bigint IS NULL OR id < $2)
               AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                         '-infinity'::timestamptz)
             ORDER BY id DESC LIMIT $4",
        )
        .bind(channel_id)
        .bind(before)
        .bind(retention_days)
        .bind((PAGE_SIZE + 1) as i64)
        .fetch_all(&mut *transaction)
        .await?;
        transaction.commit().await?;

        let has_more = rows.len() > PAGE_SIZE;
        if has_more {
            rows.pop();
        }
        Ok(HistoryPage {
            channel_id,
            messages: rows.into_iter().rev().map(TextMessage::from).collect(),
            has_more,
        })
    }

    pub(crate) async fn send_text(
        &self,
        member_id: Uuid,
        channel_id: &str,
        send_id: &str,
        body: String,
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
        if body.len() > MAX_BODY_BYTES {
            return Err(TextError::Rejected(
                "Messages must be at most 4096 UTF-8 bytes.",
            ));
        }
        if body.trim().is_empty() {
            return Err(TextError::Rejected("Enter a message."));
        }
        if body
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            return Err(TextError::Rejected(
                "Messages cannot contain control characters other than line breaks and tabs.",
            ));
        }

        // Serialize against archiving and assign IDs in commit order within each channel.
        let archived = sqlx::query_scalar::<_, bool>(
            "SELECT archived FROM channels WHERE id = $1 AND kind = 'text' FOR UPDATE",
        )
        .bind(channel_id)
        .fetch_optional(&mut *transaction)
        .await?
        .ok_or(TextError::Rejected("No text channel has that ID."))?;
        if archived {
            return Err(TextError::Rejected("This text channel is archived."));
        }

        let (id, expires_in_ms) = sqlx::query_as::<_, (i64, Option<i64>)>(
            "INSERT INTO text_messages (channel_id, author_id, author_name, body)
             VALUES ($1, $2, $3, $4)
             RETURNING id, (extract(epoch FROM (created_at - (statement_timestamp() - make_interval(days => $5)))) * 1000)::bigint",
        )
        .bind(channel_id)
        .bind(member_id)
        .bind(&author_name)
        .bind(&body)
        .bind(retention_days)
        .fetch_one(&mut *transaction)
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
        transaction.commit().await?;
        Ok(Some(TextMessage {
            id,
            channel_id: channel_id.to_string(),
            author_id: member_id.to_string(),
            author_name,
            body,
            expires_in_ms,
        }))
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
            "SELECT requested.position
             FROM unnest($2::uuid[]) WITH ORDINALITY AS requested(send_id, position)
             JOIN text_send_receipts AS receipt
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
        let mut connection = self.0.acquire().await?;
        let message = retained_message(&mut connection, member_id, id, retention_days).await?;
        if message.is_none() && !is_active(&mut connection, member_id).await? {
            return Err(TextError::MembershipRemoved);
        }
        Ok(message)
    }

    pub(crate) async fn prune_text(&self, retention_days: i32) -> Result<(), DatabaseError> {
        sqlx::query(
            "DELETE FROM text_messages
             WHERE created_at <= statement_timestamp() - make_interval(days => $1)",
        )
        .bind(retention_days)
        .execute(&self.0)
        .await?;
        Ok(())
    }
}

fn parse_channel_id(id: &str) -> Result<Uuid, TextError> {
    Uuid::parse_str(id).map_err(|_| TextError::Rejected("The text channel ID is invalid."))
}

fn parse_send_id(id: &str) -> Result<Uuid, TextError> {
    Uuid::parse_str(id).map_err(|_| TextError::Rejected("The send ID must be a UUID."))
}

async fn is_active(connection: &mut PgConnection, member_id: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM memberships WHERE id = $1 AND removed_at IS NULL)",
    )
    .bind(member_id)
    .fetch_one(connection)
    .await
}

async fn lock_active_member(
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

async fn retained_message(
    connection: &mut PgConnection,
    member_id: Uuid,
    id: i64,
    retention_days: Option<i32>,
) -> Result<Option<TextMessage>, sqlx::Error> {
    Ok(sqlx::query_as::<_, MessageRow>(
        "SELECT id, channel_id, author_id, author_name, body,
                (extract(epoch FROM (created_at - (statement_timestamp() - make_interval(days => $3)))) * 1000)::bigint AS expires_in_ms
         FROM text_messages
         WHERE id = $1 AND EXISTS (SELECT 1 FROM memberships WHERE id = $2 AND removed_at IS NULL)
           AND created_at > COALESCE(statement_timestamp() - make_interval(days => $3),
                                     '-infinity'::timestamptz)",
    )
    .bind(id)
    .bind(member_id)
    .bind(retention_days)
    .fetch_optional(connection)
    .await?
    .map(TextMessage::from))
}

#[derive(sqlx::FromRow)]
struct MessageRow {
    id: i64,
    channel_id: Uuid,
    author_id: Uuid,
    author_name: String,
    body: String,
    expires_in_ms: Option<i64>,
}

impl From<MessageRow> for TextMessage {
    fn from(row: MessageRow) -> Self {
        Self {
            id: row.id,
            channel_id: row.channel_id.to_string(),
            author_id: row.author_id.to_string(),
            author_name: row.author_name,
            body: row.body,
            expires_in_ms: row.expires_in_ms,
        }
    }
}
