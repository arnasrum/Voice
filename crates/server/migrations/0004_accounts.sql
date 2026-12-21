ALTER TABLE memberships
    ADD COLUMN username text,
    ADD COLUMN username_key text COLLATE "C",
    ADD COLUMN password_hash text;

CREATE UNIQUE INDEX memberships_active_username
    ON memberships (username_key)
    WHERE removed_at IS NULL AND username_key IS NOT NULL;
