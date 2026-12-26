ALTER TABLE server_appearance
    ADD COLUMN message_max_bytes bigint
        CHECK (message_max_bytes IS NULL OR message_max_bytes BETWEEN 256 AND 1048576);

ALTER TABLE text_messages DROP CONSTRAINT text_messages_body_check;
ALTER TABLE text_messages ADD CONSTRAINT text_messages_body_check
    CHECK (octet_length(body) <= 1048576);

ALTER TABLE direct_messages DROP CONSTRAINT direct_messages_body_check;
ALTER TABLE direct_messages ADD CONSTRAINT direct_messages_body_check
    CHECK (octet_length(body) <= 1048576);
