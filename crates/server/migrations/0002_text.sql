ALTER TABLE channels ADD COLUMN archived boolean NOT NULL DEFAULT false;

CREATE TABLE text_messages (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    channel_id uuid NOT NULL REFERENCES channels (id),
    author_id uuid NOT NULL REFERENCES memberships (id),
    author_name text NOT NULL,
    body text NOT NULL CHECK (octet_length(body) BETWEEN 1 AND 4096),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp()
);

CREATE INDEX text_messages_channel_history ON text_messages (channel_id, id DESC);
CREATE INDEX text_messages_retention ON text_messages (created_at);

-- Receipts deliberately outlive the message bodies deleted by retention.
CREATE TABLE text_send_receipts (
    membership_id uuid NOT NULL REFERENCES memberships (id),
    send_id uuid NOT NULL,
    message_id bigint NOT NULL,
    PRIMARY KEY (membership_id, send_id)
);
