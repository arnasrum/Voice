CREATE TABLE invites (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    code_digest bytea UNIQUE NOT NULL CHECK (octet_length(code_digest) = 32),
    created_at timestamptz NOT NULL DEFAULT statement_timestamp(),
    expires_at timestamptz NOT NULL CHECK (expires_at > created_at),
    revoked_at timestamptz,
    redeemed_at timestamptz CHECK (redeemed_at < expires_at),
    CHECK (revoked_at IS NULL OR redeemed_at IS NULL)
);

CREATE TABLE memberships (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    invite_id uuid UNIQUE NOT NULL REFERENCES invites (id),
    token_digest bytea UNIQUE NOT NULL CHECK (octet_length(token_digest) = 32),
    display_name text NOT NULL,
    display_name_key text COLLATE "C" NOT NULL,
    removed_at timestamptz
);

CREATE UNIQUE INDEX memberships_active_display_name
    ON memberships (display_name_key) WHERE removed_at IS NULL;

CREATE TYPE channel_kind AS ENUM ('text', 'voice');

CREATE TABLE channels (
    id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name text NOT NULL,
    kind channel_kind NOT NULL
);

INSERT INTO channels (name, kind) VALUES ('General', 'text'), ('General', 'voice');
