# Run a Voice server

To test on your own machine without a public hostname, use the [local development setup](local-development.md).

## Prepare a Linux VPS

- Install Docker with the Compose plugin.
- Point a public DNS hostname at the VPS. Allow inbound TCP ports 80 and 443 for certificate validation, HTTPS, and secure WebSocket connections, and UDP port 8444 for WebRTC voice. Keep the application port 8080 off the public interface. If you are behind NAT, forward UDP 8444 to the same port on the host.
- Provision an empty PostgreSQL database and a login that can create and update objects in it. Use an address reachable **from the server container** over a private network or Docker network. A PostgreSQL instance listening on the VPS loopback only is not reachable from the container. Use TLS with server verification for a remote database. Connect directly or through a session-mode pooler so the server can receive PostgreSQL notifications.

## Start the server

### Automated setup on one VPS

On a fresh Linux VPS with the repository checked out, run:

```sh
sudo ./scripts/setup-server --hostname voice.example.com
```

The script installs Docker and the Compose plugin if needed, creates `.env` and a `compose.override.yaml` with a local PostgreSQL container (`postgres-data` volume), allows TCP 80/443 and UDP 8444 in `ufw` or `firewalld` when present, starts the stack, waits for `/healthz` and HTTPS, creates a `General` text channel when none exists, and prints the first invite code. It accepts `--server-name` (default `Voice`), `--media-ip` (default detected public IPv4), and `--media-port` (default 8444). Rerunning preserves existing `.env` values and does not issue another invite once a member exists. Generated `.env` and `compose.override.yaml` are mode `600`; when run with `sudo`, ownership is transferred to `SUDO_USER` so later non-root `scripts/update-server` and `docker compose` commands can read them.

Point the hostname's DNS record at the VPS before running. If DNS is not ready the script warns and finishes; Caddy obtains the certificate later once DNS resolves. Use `--database-url` (or a pre-set `DATABASE_URL` in `.env`) for an external PostgreSQL database, and `--no-firewall` when the firewall is managed outside the host. With the local database, the script sets `VOICE_BACKUP_COMMAND='scripts/backup-postgres "$1"'` so `scripts/update-server` can dump it without a host `pg_dump`. Enable daily scheduled backups with `sudo ./scripts/backup-voice --install`.

Switching an existing local-PostgreSQL deployment to an external database with `--database-url` is refused before any files change. Back up and restore the local data first, then remove the `postgres` service and `postgres-data` volume from `compose.override.yaml` and remove the local `VOICE_BACKUP_COMMAND` from `.env` (the error message repeats the steps), then rerun the script.

The stack uses the fixed Compose project name `voice` (`name: voice` in `compose.yaml`), so moving or renaming the deployment directory keeps the same volumes (`voice_postgres-data`, `voice_caddy-data`, `voice_caddy-config`). Existing deployments whose old project name was not `voice` must check `docker compose ls` before starting the updated file so Compose does not silently create empty volumes. Before running `scripts/backup-voice`, `scripts/backup-postgres`, or any `docker compose` command, set `COMPOSE_PROJECT_NAME=<old name>` in `.env` so the existing `<old name>_postgres-1` container and volumes stay reachable. Then either copy the old `*_postgres-data` (and Caddy) volume contents into the `voice_*` volumes, or continue running with that override until you migrate them; remove the override after migration.

### Manual setup

From the repository root, create a private `.env` file with your connection string and public hostname:

```dotenv
VOICE_HOSTNAME=voice.example.com
VOICE_SERVER_NAME=Friday Games
VOICE_MEDIA_IP=203.0.113.4
VOICE_SERVER_IMAGE=ghcr.io/owner/voice-server:stable
DATABASE_URL='postgresql://voice:your-password@db.example.com/voice?sslmode=verify-full'
```

Set `VOICE_MEDIA_IP` to the public IP that receives UDP 8444. If that port is already in use, set `VOICE_MEDIA_PORT` to an available UDP port and use it in your firewall or port forwarding rules. Voice connects directly to that endpoint; if UDP is blocked, text still works.

Authentication endpoints (`signup`, `signin`, account upgrade, and password reset) share a per-client-IP limit of 20 attempts per 5 minutes and return `429` with `Retry-After` when exceeded. Failed sign-ins are also tracked per case-folded username across client IPs: 5 failures within 15 minutes temporarily lock sign-in for that username for 15 minutes, and rejected attempts do not extend the lockout. Unknown and removed usernames follow the same policy. A successful sign-in or password reset clears the failure state. For administrator recovery, issue a reset token with `docker compose run --rm --no-deps server member reset-password USERNAME`; otherwise wait for the 15-minute lockout to expire. Compose sets `VOICE_TRUSTED_PROXIES` to Docker's `172.16.0.0/12` bridge range so the server uses Caddy's `X-Forwarded-For` client address. If your Docker network or reverse proxy uses another subnet, set `VOICE_TRUSTED_PROXIES` in `.env` to a comma-separated list of trusted proxy IPs/CIDRs; forwarded headers from untrusted peers are ignored. A standalone server with no value trusts only loopback proxies.

Restrict access to `.env` (for example, `chmod 600 .env`) and percent-encode any reserved URL characters in the PostgreSQL credentials. Do not share the database connection string with members. If PostgreSQL uses a private CA, add this `compose.override.yaml` and append `&sslrootcert=/run/voice/postgres-ca.pem` to the connection URL. Mount the CA certificate only, not its private key.

```yaml
services:
  server:
    volumes:
      - ./postgres-ca.pem:/run/voice/postgres-ca.pem:ro
```

```sh
docker compose pull
docker compose up -d
```

Set `VOICE_SERVER_IMAGE` to the published server image. Use `:stable` to track releases or pin an exact version such as `:0.7.0`. To run a local build instead, omit `VOICE_SERVER_IMAGE` and run `docker compose up -d --build`; the local image is tagged `voice-server:stable`.

The Rust server applies its database migrations on startup. Caddy obtains and renews a publicly trusted TLS certificate automatically. Keep the `caddy-data` volume across restarts so Caddy can retain its certificate state. If HTTPS does not become available, inspect `docker compose logs caddy server` and check DNS and port reachability.

## Update the server

Run the updater from the deployment directory:

```sh
./scripts/update-server
./scripts/update-server --to 0.7.1
```

The updater records the running image, dumps PostgreSQL (`pg_dump --format=custom` using `DATABASE_URL`) into `backups/` before changing anything, pulls the target image, restarts only the `server` service and waits for `/healthz`. If the new container exits or reports unhealthy, it restores the previous image and restarts it. It never edits `.env` or Caddy volumes.

- `--to TAG` updates within the same image repository (`0.7.1`); `--to IMAGE` uses a full image reference.
- `--backup-dir DIR` changes the backup location; `--timeout SEC` changes the health wait (default 90).
- `--no-backup` skips the dump (not recommended).
- If `pg_dump` is unavailable on the host, set `VOICE_BACKUP_COMMAND` in `.env` to a command that receives the backup file path once as `$1` (for example `scripts/backup-postgres "$1"`). The dump is created with mode `600`; a failing or empty dump is removed and aborts before the image pull or restart.

Rollback restores the previous container image only. Database migrations are forward-only, so if a new release migrated the schema and the old image is incompatible, stop the server and restore the pre-update dump with the existing `pg_restore` procedure before restarting. Read release notes for migration warnings before updating production servers. Health status from Docker is visible with `docker compose ps` and `/healthz` is served by the server.

### Automatic updates (opt-in)

To let Docker pull the server's moving tag automatically, start the deployment with the auto-update override:

```sh
docker compose -f compose.yaml -f compose.auto-update.yaml up -d
```

This runs a pinned Watchtower container (with Docker socket access) that checks every `VOICE_AUTO_UPDATE_INTERVAL` seconds (default 86400) and restarts only the labeled `server` service. It requires `VOICE_SERVER_IMAGE` to point at a published public image; keep external PostgreSQL backups because this path does not run `scripts/update-server`'s backup or health rollback. Pin an exact version in `VOICE_SERVER_IMAGE` to freeze updates, or prefer scheduling `scripts/update-server` from cron/systemd if you want backups and rollback on every update.

## Manage access

Administrators can also create a single-use invite code in the desktop app under **Server settings → Invites**. Run these commands from the deployment directory for CLI or recovery access:

```sh
docker compose run --rm --no-deps server invite create
docker compose run --rm --no-deps server invite create --hours 48
docker compose run --rm --no-deps server invite revoke INVITE_ID
docker compose run --rm --no-deps server member list
docker compose run --rm --no-deps server member remove MEMBER_ID
```

An invite's JSON output contains an `id` for the host and a secret `code` for the recipient. Share the HTTPS server URL and that code privately. Issue a separate invite for each client installation. The code works once and expires in 24 hours unless the host specifies a different duration. Revoking an unused invite prevents admission; use member removal to withdraw a membership that already exists.

## Manage text channels

```sh
docker compose run --rm --no-deps server channel list
docker compose run --rm --no-deps server channel create Games
docker compose run --rm --no-deps server channel rename CHANNEL_ID "Game night"
docker compose run --rm --no-deps server channel archive CHANNEL_ID
docker compose run --rm --no-deps server channel restore CHANNEL_ID
```

Use the UUID from the list or create output. All members can send in active text channels without joining them. Archiving moves a channel to the desktop archive view: members can read retained messages there but cannot send until the host restores it.

## Manage voice channels

```sh
docker compose run --rm --no-deps server channel list --kind voice
docker compose run --rm --no-deps server channel create --kind voice "Game room"
```

Rename, archive, and restore voice channels by UUID using the same commands as for text channels. Archiving a voice channel ends its calls. Restoring it lets members join again without reopening a previous call.

## Retain and back up history

The server keeps text messages indefinitely by default. To expire older messages in both active and archived channels, set `VOICE_TEXT_RETENTION_DAYS` to a whole number from 1 to 36,500 in `.env` and apply the change with `docker compose up -d`. Back up the database before enabling or shortening retention. Expiration removes message content; send IDs are retained so reconnecting clients cannot accidentally recreate expired messages.

Attachment uploads are stored in PostgreSQL. `VOICE_UPLOAD_MAX_BYTES` (1024–268435456 bytes, default 104857600) sets the default per-file limit and `VOICE_STORAGE_MAX_BYTES` (0 disables new uploads; default 1073741824, up to 1099511627776) sets default total attachment storage. `VOICE_MESSAGE_MAX_BYTES` (256–1048576 bytes, default 4096) sets the default message body limit. Administrators can override these limits in Settings → Account; overrides persist in PostgreSQL and apply immediately to new uploads and messages. Supported attachments are images, audio, video and ZIP archives (ZIP files are stored and downloaded as opaque archives, never extracted). Pending upload drafts expire after one hour; attachment bytes follow message retention and are deleted with expired messages.

Link previews are enabled by default. After a message is accepted, the server may make one outbound HTTP(S) request for the first URL in its body to fetch a public page title and final domain. Set `VOICE_LINK_PREVIEWS=off` in `.env` and apply the change with `docker compose up -d` to disable all outbound preview fetching and preview storage. Previews only fetch public internet destinations, follow at most three redirects, time out within three seconds, and read at most 64 KiB.

From a machine that can reach PostgreSQL, use a `pg_dump` client at least as new as the database server. Configure a libpq connection service called `voice` with the same database and TLS settings. Store backups somewhere private; they contain membership data and messages.

```sh
(umask 077; pg_dump --format=custom --dbname=service=voice --file=voice.dump)
```

To verify or recover a backup, point a separate libpq service called `voice-restore` at an empty database, restore into it, and only then point the app at it. The manual backups made by `scripts/update-server` live under `backups/` and are `pg_dump --format=custom` archives:

```sh
pg_restore --exit-on-error --no-owner --no-acl --dbname=service=voice-restore voice.dump
```

For the local `postgres` service created by `scripts/setup-server`, the PostgreSQL tools (`psql`, `pg_dump`, `pg_restore`) live inside the container and port 5432 is not published, so the VPS host needs no PostgreSQL client package. `scripts/update-server` calls `scripts/backup-postgres` to dump into `backups/`. Inspect the database with:

```sh
docker compose exec postgres psql -U voice -d voice
```

To restore one of those dumps, stop only the server, recreate an empty database, restore, and start the server again:

```sh
docker compose stop server
docker compose exec postgres psql -U voice -d postgres \
    -c 'DROP DATABASE voice' -c 'CREATE DATABASE voice OWNER voice'
docker compose cp backups/voice-YYYYMMDDTHHMMSSZ.dump postgres:/tmp/voice.dump
docker compose exec postgres pg_restore --exit-on-error --no-owner --no-acl -U voice -d voice /tmp/voice.dump
docker compose start server
```

### Scheduled backups

`scripts/backup-voice` writes two timestamped files under `backups/scheduled/`: `voice-<UTC timestamp>.dump` (PostgreSQL custom-format dump via `VOICE_BACKUP_COMMAND` or `pg_dump` with `DATABASE_URL`) and `server-<UTC timestamp>.tar.gz` (`.env`, `compose.yaml`, `compose.override.yaml`, `Caddyfile`, `Dockerfile`, `Cargo.toml`, `Cargo.lock`, `crates/`, and `scripts/`). It deletes scheduled backups older than `VOICE_BACKUP_RETENTION_DAYS` (default 14; set it in `.env` to change) and leaves manual backups from `scripts/update-server` in `backups/` alone.

Install the daily systemd timer from the deployment directory:

```sh
sudo ./scripts/backup-voice --install
sudo systemctl start voice-backup.service
journalctl -u voice-backup.service
```

The timer runs at 03:17 local time with a randomized delay and `Persistent=true`, so a backup runs after the VPS comes back if it missed the scheduled time. Backups stay on the same VPS; periodically copy `backups/scheduled/` to off-host storage. To restore, extract a server archive (`tar -xzf backups/scheduled/server-<timestamp>.tar.gz -C /root/voice`) and restore its database dump using the procedure above.

## Join from the desktop client

Packaged builds can update themselves from a signed release feed; build settings and the feed format are documented in [release updates](release-updates.md). The update feed is not configured in the default source build.

Build on Apple Silicon macOS or x86-64 Linux with a current Rust toolchain and the platform's native build tools. See the [local development guide](local-development.md) for audio and MP4 playback dependencies. On Linux the desktop also needs its normal X11 or Wayland, OpenGL, and keyboard libraries.

```sh
cargo build --locked --release -p voice-client
./target/release/voice-client
```

Enter the server's HTTPS URL, the invite code, and an unused display name. Select a text channel to read or send messages. If a send is unconfirmed, the client checks its history on reconnect; use the retry control if the send is still unconfirmed. Join a voice channel explicitly; the microphone starts muted, and text remains usable during the call. The client remembers the membership when reopened but never automatically rejoins voice. An independent installation needs its own invite; to exercise this on one machine, launch the client with `--profile /path/to/another/profile`.
