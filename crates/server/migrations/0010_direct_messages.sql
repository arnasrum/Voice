-- One-to-one direct-message conversations, keyed by an ordered pair of
-- memberships so a pair can never be duplicated.
CREATE TABLE direct_conversations (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    member_low uuid NOT NULL REFERENCES memberships (id),
    member_high uuid NOT NULL REFERENCES memberships (id),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    CHECK (member_low < member_high)
);

CREATE UNIQUE INDEX direct_conversations_pair ON direct_conversations (member_low, member_high);
CREATE INDEX direct_conversations_member_high ON direct_conversations (member_high, member_low);

CREATE TABLE direct_messages (
    id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    conversation_id uuid NOT NULL REFERENCES direct_conversations (id),
    author_id uuid NOT NULL REFERENCES memberships (id),
    author_name text NOT NULL,
    body text NOT NULL CHECK (octet_length(body) BETWEEN 1 AND 4096),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp()
);

CREATE INDEX direct_messages_conversation_history ON direct_messages (conversation_id, id DESC);
CREATE INDEX direct_messages_retention ON direct_messages (created_at);

-- Receipts deliberately outlive message bodies deleted by retention.
CREATE TABLE direct_send_receipts (
    membership_id uuid NOT NULL REFERENCES memberships (id),
    send_id uuid NOT NULL,
    message_id bigint NOT NULL,
    PRIMARY KEY (membership_id, send_id)
);
