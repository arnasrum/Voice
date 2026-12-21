CREATE TABLE sessions (
    token_digest bytea PRIMARY KEY,
    membership_id uuid NOT NULL REFERENCES memberships (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT statement_timestamp()
);
