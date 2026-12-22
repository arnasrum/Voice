ALTER TABLE text_messages ADD COLUMN preview_attempted boolean NOT NULL DEFAULT false;
ALTER TABLE direct_messages ADD COLUMN preview_attempted boolean NOT NULL DEFAULT false;

CREATE TABLE link_previews (
    text_message_id bigint UNIQUE REFERENCES text_messages (id) ON DELETE CASCADE,
    direct_message_id bigint UNIQUE REFERENCES direct_messages (id) ON DELETE CASCADE,
    source_url text NOT NULL CHECK (source_url <> ''),
    domain text NOT NULL CHECK (domain <> ''),
    title text NOT NULL CHECK (title <> ''),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    CHECK ((text_message_id IS NULL) <> (direct_message_id IS NULL))
);

CREATE INDEX link_previews_direct_message ON link_previews (direct_message_id)
    WHERE direct_message_id IS NOT NULL;
