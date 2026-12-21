# Run a Voice server

## Prepare a Linux VPS

- Install Docker with the Compose plugin.
- Point a public DNS hostname at the VPS. Allow inbound TCP ports 80 and 443 for HTTPS and certificate validation. Keep the application port 8080 off the public interface. This ticket uses HTTPS only; voice media is not available yet.
- Provision an empty PostgreSQL database and a login that can create and update objects in it. Use an address reachable **from the server container** over a private network or Docker network. A PostgreSQL instance listening on the VPS loopback only is not reachable from the container. Use TLS with server verification for a remote database.

## Start the server

From the repository root, create a private `.env` file with your connection string and public hostname:

```dotenv
VOICE_HOSTNAME=voice.example.com
VOICE_SERVER_NAME=Friday Games
DATABASE_URL='postgresql://voice:your-password@db.example.com/voice?sslmode=verify-full'
```

Restrict access to `.env` (for example, `chmod 600 .env`) and percent-encode any reserved URL characters in the PostgreSQL credentials. Do not share the database connection string with members. If PostgreSQL uses a private CA, add this `compose.override.yaml` and append `&sslrootcert=/run/voice/postgres-ca.pem` to the connection URL. Mount the CA certificate only, not its private key.

```yaml
services:
  server:
    volumes:
      - ./postgres-ca.pem:/run/voice/postgres-ca.pem:ro
```

```sh
docker compose up -d --build
```

The Rust server applies its database migrations on startup. Caddy obtains and renews a publicly trusted TLS certificate automatically. Keep the `caddy-data` volume across restarts so Caddy can retain its certificate state. If HTTPS does not become available, inspect `docker compose logs caddy server` and check DNS and port reachability.

## Manage access

Run these commands from the deployment directory:

```sh
docker compose run --rm --no-deps server invite create
docker compose run --rm --no-deps server invite create --hours 48
docker compose run --rm --no-deps server invite revoke INVITE_ID
docker compose run --rm --no-deps server member list
docker compose run --rm --no-deps server member remove MEMBER_ID
```

An invite's JSON output contains an `id` for the host and a secret `code` for the recipient. Share the HTTPS server URL and that code privately. Issue a separate invite for each client installation. The code works once and expires in 24 hours unless the host specifies a different duration. Revoking an unused invite prevents admission; use member removal to withdraw a membership that already exists.

## Join from the desktop client

Build on Apple Silicon macOS or x86-64 Linux with a current Rust toolchain and the platform's native build tools. On Linux the desktop needs its normal X11 or Wayland, OpenGL, and keyboard libraries.

```sh
cargo build --locked --release -p voice-client
./target/release/voice-client
```

Enter the server's HTTPS URL, the invite code, and an unused display name. The client shows the initial text and voice channels and remembers the membership when reopened. An independent installation needs its own invite; to exercise this on one machine, launch the client with `--profile /path/to/another/profile`.
