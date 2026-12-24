# 01: Version and compatibility endpoints

**What to build:** One release version, server version/health endpoints, a
protocol version handshake, and clear client/server version mismatch surfaces.
See the [release updates spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [x] Move the workspace to one version in the root `Cargo.toml`
      (`[workspace.package] version`, with crates inheriting it), set it to
      `0.7.0` for this release line, and bake an optional git SHA/build
      identifier into server and client binaries for support diagnostics.
- [x] Add unauthenticated `GET /v1/version` returning server version, protocol
      version and minimum supported client protocol/version, and `GET /healthz`
      returning a minimal 200 OK suitable for container and update health
      checks. Neither endpoint leaks secrets, member data or server config.
- [x] Add a protocol version constant and exchange it on text/voice WebSocket
      and API connections as appropriate: compatible versions continue, and an
      unsupported client or server produces a specific compatibility error
      with the versions involved and an update instruction (not a generic
      network/auth error).
- [x] Client shows its own version and the selected server's version in
      Settings/About, and renders a clear update-required/update-available
      message when a handshake reports an unsupported pairing, keeping cached
      history readable where the existing offline behavior allows.
- [x] Add server tests for endpoint payloads, health, protocol compatibility and
      rejection, and client tests for version display and mismatch messages;
      record checks and macOS limits.

## Implementation notes

- Root `Cargo.toml` owns `[workspace.package] version = "0.7.0"` and edition;
  all three crates inherit it. `voice_protocol::APP_VERSION` is the shared
  release version. `voice_protocol::build_id()` reads optional
  `VOICE_BUILD_SHA` or `VOICE_BUILD_ID` at build time; the
  `Dockerfile` accepts `VOICE_BUILD_SHA` as a build argument.
- `GET /v1/version` returns `server_version`, `protocol_version`,
  `minimum_client_protocol`, `minimum_client_version`, and optional `build`.
  `GET /healthz` remains the minimal `ok` liveness probe; both are exempt from
  authentication and the protocol gate.
- Protocol version `1` is exchanged in `x-voice-protocol` and
  `x-voice-client-version` headers on all API and WebSocket requests. The
  server protocol gate and text/voice upgrade handlers return HTTP 426 with a
  structured `ProtocolErrorResponse`: compatible versions continue, older
  clients receive an update-client instruction, and newer clients against an
  older server receive an update-server instruction. The client preflights
  `/v1/version`, caches the server version, and maps 426/404/mismatch responses
  to explicit compatibility messages.
- Settings → Account → About shows the client version, optional build
  identifier, and selected server version/protocol. Compatibility errors avoid
  reconnect loops, show the server message in the unavailable/join surface, and
  preserve cached server data for an existing loaded server.

## Verification (2026-12-24)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  unused-import warning in `crates/client/src/update.rs`).
- `cargo test -p voice-protocol --offline` — 2 passed (version payload and both
  compatibility directions).
- `env -u DATABASE_URL cargo test -p voice-server --offline` — 73 passed
  (including 3 new version/health/protocol gate tests). The ambient
  `DATABASE_URL` fixture was unreachable, so database-guarded tests were run
  without it as the existing tests intend.
- `cargo test -p voice-client --offline` — 248 passed (including protocol
  headers, compatibility error text, Settings About rendering, and cached-data
  preservation regressions).
- `sh scripts/tests/setup-server && sh scripts/tests/update-server && sh -n ...`
  — passed after changing the setup TLS probe to `/v1/version`.
- Limits: live cross-release client/server binaries and macOS packaged app
  verification were not possible; no Apple credentials or published release
  images exist in this environment. Linux/Windows auto-update remains deferred.
