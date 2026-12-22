CREATE TABLE attachments (
    id uuid PRIMARY KEY,
    uploader_id uuid NOT NULL REFERENCES memberships (id),
    channel_id uuid REFERENCES channels (id),
    conversation_id uuid REFERENCES direct_conversations (id),
    text_message_id bigint REFERENCES text_messages (id) ON DELETE CASCADE,
    direct_message_id bigint REFERENCES direct_messages (id) ON DELETE CASCADE,
    position smallint NOT NULL DEFAULT 0 CHECK (position BETWEEN 0 AND 3),
    kind text NOT NULL CHECK (kind IN ('image', 'audio', 'video')),
    name text NOT NULL,
    media_type text NOT NULL,
    byte_size bigint NOT NULL CHECK (byte_size > 0 AND byte_size = octet_length(data)),
    width integer CHECK (width IS NULL OR width > 0),
    height integer CHECK (height IS NULL OR height > 0),
    data bytea NOT NULL,
    content_hash text NOT NULL CHECK (octet_length(content_hash) = 64),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    CHECK ((channel_id IS NULL) <> (conversation_id IS NULL)),
    CHECK (text_message_id IS NULL OR channel_id IS NOT NULL),
    CHECK (direct_message_id IS NULL OR conversation_id IS NOT NULL),
    CHECK (text_message_id IS NULL OR direct_message_id IS NULL)
);

CREATE INDEX attachments_draft_expiry
    ON attachments (created_at)
    WHERE text_message_id IS NULL AND direct_message_id IS NULL;
CREATE INDEX attachments_text_message
    ON attachments (text_message_id)
    WHERE text_message_id IS NOT NULL;
CREATE INDEX attachments_direct_message
    ON attachments (direct_message_id)
    WHERE direct_message_id IS NOT NULL;
CREATE INDEX attachments_uploader ON attachments (uploader_id);
