use std::collections::HashMap;

use sqlx::PgConnection;
use uuid::Uuid;
use voice_protocol::{Attachment, DirectMessage, LinkPreview, ReplyPreview, TextMessage};

use super::attachments::{load_direct_attachments, load_text_attachments};

// Compose static SQL at the call sites. Each caller still owns its filters,
// bind positions, authorization, ordering, and transaction.
macro_rules! retained_sql {
    (columns, $days:literal) => {
        concat!(
            "msg.id, msg.author_id, msg.author_name, msg.body, msg.edited_at_unix_ms,
             floor(extract(epoch FROM msg.created_at) * 1000)::bigint AS sent_at_unix_ms,
             (extract(epoch FROM (msg.created_at - (",
            $crate::store::retained::retained_sql!(cutoff, $days),
            "))) * 1000)::bigint AS expires_in_ms,
             r.id AS reply_id, r.author_id AS reply_author_id, r.author_name AS reply_author_name,
             r.body AS reply_body,
             floor(extract(epoch FROM r.created_at) * 1000)::bigint AS reply_sent_at_unix_ms"
        )
    };
    (from, $table:literal, $days:literal) => {
        concat!(
            " FROM ", $table, " msg LEFT JOIN ", $table, " r ON r.id = msg.reply_to_id AND ",
            $crate::store::retained::retained_sql!(unexpired, "r", $days)
        )
    };
    (unexpired, $alias:literal, $days:literal) => {
        concat!(
            $alias, ".created_at > COALESCE(",
            $crate::store::retained::retained_sql!(cutoff, $days),
            ", '-infinity'::timestamptz)"
        )
    };
    (cutoff, $days:literal) => {
        concat!("statement_timestamp() - make_interval(days => ", $days, ")")
    };
}
pub(super) use retained_sql;

#[derive(sqlx::FromRow)]
pub(super) struct ReplyRow {
    reply_id: Option<i64>,
    reply_author_id: Option<Uuid>,
    reply_author_name: Option<String>,
    reply_body: Option<String>,
    reply_sent_at_unix_ms: Option<i64>,
}

impl ReplyRow {
    pub(super) fn into_preview(self) -> Option<ReplyPreview> {
        Some(ReplyPreview {
            id: self.reply_id?,
            author_id: self.reply_author_id?.to_string(),
            author_name: self.reply_author_name?,
            excerpt: self
                .reply_body?
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(160)
                .collect(),
            sent_at_unix_ms: self.reply_sent_at_unix_ms,
        })
    }
}

#[derive(sqlx::FromRow)]
pub(super) struct RetainedRow {
    pub(super) id: i64,
    scope_id: Uuid,
    author_id: Uuid,
    author_name: String,
    body: String,
    sent_at_unix_ms: i64,
    edited_at_unix_ms: Option<i64>,
    expires_in_ms: Option<i64>,
    #[sqlx(flatten)]
    reply: ReplyRow,
}

impl RetainedRow {
    pub(super) fn into_text(self, mentions: Vec<String>, media: &mut MessageMedia) -> TextMessage {
        let (attachments, preview) = media.take(self.id);
        TextMessage {
            id: self.id,
            channel_id: self.scope_id.to_string(),
            author_id: self.author_id.to_string(),
            author_name: self.author_name,
            body: self.body,
            sent_at_unix_ms: Some(self.sent_at_unix_ms),
            edited_at_unix_ms: self.edited_at_unix_ms,
            expires_in_ms: self.expires_in_ms,
            reply_to: self.reply.into_preview(),
            mentions,
            attachments,
            preview,
        }
    }

    pub(super) fn into_direct(self, media: &mut MessageMedia) -> DirectMessage {
        let (attachments, preview) = media.take(self.id);
        DirectMessage {
            id: self.id,
            conversation_id: self.scope_id.to_string(),
            author_id: self.author_id.to_string(),
            author_name: self.author_name,
            body: self.body,
            sent_at_unix_ms: Some(self.sent_at_unix_ms),
            edited_at_unix_ms: self.edited_at_unix_ms,
            expires_in_ms: self.expires_in_ms,
            reply_to: self.reply.into_preview(),
            attachments,
            preview,
        }
    }
}

pub(super) enum MessageTable {
    Text,
    Direct,
}

#[derive(Default)]
pub(super) struct MessageMedia {
    attachments: HashMap<i64, Vec<Attachment>>,
    previews: HashMap<i64, LinkPreview>,
}

impl MessageMedia {
    pub(super) async fn load(
        connection: &mut PgConnection,
        table: MessageTable,
        ids: &[i64],
    ) -> Result<Self, sqlx::Error> {
        if ids.is_empty() {
            return Ok(Self::default());
        }
        let (attachments, preview_query) = match table {
            MessageTable::Text => (
                load_text_attachments(connection, ids).await?,
                "SELECT text_message_id, source_url, domain, title FROM link_previews
                 WHERE text_message_id = ANY($1::bigint[])",
            ),
            MessageTable::Direct => (
                load_direct_attachments(connection, ids).await?,
                "SELECT direct_message_id, source_url, domain, title FROM link_previews
                 WHERE direct_message_id = ANY($1::bigint[])",
            ),
        };
        let previews = sqlx::query_as::<_, (i64, String, String, String)>(preview_query)
            .bind(ids)
            .fetch_all(connection)
            .await?
            .into_iter()
            .map(|(id, url, domain, title)| (id, LinkPreview { url, domain, title }))
            .collect();
        Ok(Self {
            attachments,
            previews,
        })
    }

    pub(super) fn take(&mut self, id: i64) -> (Vec<Attachment>, Option<LinkPreview>) {
        (
            self.attachments.remove(&id).unwrap_or_default(),
            self.previews.remove(&id),
        )
    }
}
