DROP INDEX memberships_active_username;

CREATE UNIQUE INDEX memberships_username
    ON memberships (username_key)
    WHERE username_key IS NOT NULL;
