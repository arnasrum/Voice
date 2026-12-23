CREATE TABLE channel_read_markers (
    membership_id uuid NOT NULL REFERENCES memberships (id),
    channel_id uuid NOT NULL REFERENCES channels (id),
    last_read_message_id bigint NOT NULL CHECK (last_read_message_id > 0),
    updated_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (membership_id, channel_id)
);

CREATE TABLE direct_read_markers (
    membership_id uuid NOT NULL REFERENCES memberships (id),
    conversation_id uuid NOT NULL REFERENCES direct_conversations (id),
    last_read_message_id bigint NOT NULL CHECK (last_read_message_id > 0),
    updated_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    PRIMARY KEY (membership_id, conversation_id)
);
