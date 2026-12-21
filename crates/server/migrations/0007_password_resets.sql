CREATE TABLE password_resets (
    token_digest bytea PRIMARY KEY,
    membership_id uuid NOT NULL REFERENCES memberships (id) ON DELETE CASCADE,
    expires_at timestamptz NOT NULL,
    created_at timestamptz NOT NULL DEFAULT statement_timestamp()
);

CREATE UNIQUE INDEX password_resets_membership
    ON password_resets (membership_id);
