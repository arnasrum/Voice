ALTER TABLE text_messages DROP CONSTRAINT text_messages_body_check;
ALTER TABLE text_messages ADD CONSTRAINT text_messages_body_check
    CHECK (octet_length(body) <= 4096);

ALTER TABLE direct_messages DROP CONSTRAINT direct_messages_body_check;
ALTER TABLE direct_messages ADD CONSTRAINT direct_messages_body_check
    CHECK (octet_length(body) <= 4096);
