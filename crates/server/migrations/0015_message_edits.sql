ALTER TABLE text_messages ADD COLUMN edited_at_unix_ms bigint;
ALTER TABLE direct_messages ADD COLUMN edited_at_unix_ms bigint;
