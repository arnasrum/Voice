ALTER TABLE text_messages
    ADD COLUMN reply_to_id bigint REFERENCES text_messages (id) ON DELETE SET NULL;

ALTER TABLE direct_messages
    ADD COLUMN reply_to_id bigint REFERENCES direct_messages (id) ON DELETE SET NULL;

CREATE INDEX text_messages_reply_to ON text_messages (reply_to_id);
CREATE INDEX direct_messages_reply_to ON direct_messages (reply_to_id);

CREATE TABLE text_message_mentions (
    message_id bigint NOT NULL REFERENCES text_messages (id) ON DELETE CASCADE,
    membership_id uuid NOT NULL REFERENCES memberships (id),
    PRIMARY KEY (message_id, membership_id)
);

CREATE INDEX text_message_mentions_member
    ON text_message_mentions (membership_id, message_id);
