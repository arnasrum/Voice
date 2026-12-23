# Release updates

Status: ready-for-agent

Release: 0.7 — Release updates

Make it easy to ship updates: a tagged release should publish the server
container and a signed macOS client app, servers and clients should learn about
new versions, and both should update without manual rebuilding while keeping
data, rollback and compatibility safe.

Prerequisite: first-release polish (0.6) should land first so update UI has a
settled Settings structure.

Tickets: [01](issues/01-version-and-compatibility.md),
[02](issues/02-ci-release-pipeline.md),
[03](issues/03-server-update-flow.md),
[04](issues/04-macos-client-auto-update.md),
[05](issues/05-server-update-visibility.md),
[06](issues/06-verify-release-updates.md).

## Current gaps (verified in code)

- No CI workflow or release publishing; `compose.yaml` builds the server from
  source (`build: .`), and the self-hosting guide builds the client from source
  with `cargo build --release`.
- All crates declare version `0.1.0`; there is no version or health endpoint
  (`crates/server/src/http.rs` routes only `/v1/...` API endpoints), and no
  protocol version handshake.
- The macOS client is a raw binary with no `.app` bundle, signing,
  notarization, update feed or in-app updater.
- The server applies migrations automatically on startup
  (`sqlx::migrate!()`, `crates/server/src/store.rs:75`); any update path needs a
  backup/rollback story and clear compatibility rules.

## Decisions

- **Tagged releases drive everything.** A tag `vX.Y.Z` matching the workspace
  version is the release trigger. CI (GitHub Actions default; registry GHCR,
  artifacts GitHub Releases) runs checks, publishes the server image, builds and
  signs the macOS client, and publishes release notes, checksums, the Sparkle
  appcast and a small release manifest (`releases.json`).
- **Server images, not self-modifying containers.** Publish a Linux amd64 image
  as immutable `X.Y.Z` plus a moving `stable` tag. Production Compose pulls the
  image; local development keeps building from source. The container never
  replaces itself. Hosts update with a script that backs up PostgreSQL, pulls,
  restarts, checks health and restores the previous image on failure; fully
  automatic updates are an explicit opt-in watcher watching `stable`.
- **macOS client updates through a signed feed.** Release builds check a stable
  HTTPS feed containing a base64 payload and an Ed25519 signature over the
  payload bytes. The payload lists per-platform assets (HTTPS URL, SHA-256,
  binary or `.app` tar.gz). The client checks on launch and from Settings,
  downloads and verifies in the background and prompts for restart; it never
  silently restarts during a voice session. Linux/Windows auto-update is
  deferred.
- **Compatibility is explicit.** Add `/v1/version` and `/healthz`, a protocol
  version, and handshake checks. Within a supported protocol range the client
  and server work across adjacent releases; an unsupported pairing shows a
  clear "update the client/server" message instead of a generic failure.
- **Hosts keep control.** Auto-updating is opt-in, exact-version pinning always
  works, and database rollback is a documented backup restore rather than an
  automatic downgrade. Client update checks are visible and can be disabled;
  the profile, memberships and history are never touched by an update.
- **No secrets in the repo.** Apple Developer ID, notarization and Sparkle
  signing credentials live in CI secrets; local packaging scripts run unsigned
  or with environment-provided credentials. Linux verification remains
  deferred and is recorded as a limit.

## Out of scope

- Linux/Windows client auto-update, app-store distribution, delta update
  formats beyond Sparkle's defaults, server cluster/rolling updates, automatic
  database rollback, and self-hosted update servers beyond the published
  release feed.
