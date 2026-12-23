CREATE TABLE server_emotes (
    id uuid PRIMARY KEY,
    name text NOT NULL UNIQUE
        CHECK (name ~ '^[a-z][a-z0-9_]{1,31}$'),
    png bytea,
    content_hash text
        CHECK (content_hash IS NULL OR octet_length(content_hash) = 64),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    deleted_at timestamptz,
    CHECK ((png IS NULL) = (content_hash IS NULL)),
    CHECK (deleted_at IS NOT NULL OR png IS NOT NULL)
);

CREATE INDEX server_emotes_active
    ON server_emotes (name)
    WHERE deleted_at IS NULL;
