# 01: Version and compatibility endpoints

**What to build:** One release version, server version/health endpoints, a
protocol version handshake, and clear client/server version mismatch surfaces.
See the [release updates spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Move the workspace to one version in the root `Cargo.toml`
      (`[workspace.package] version`, with crates inheriting it), set it to
      `0.7.0` for this release line, and bake an optional git SHA/build
      identifier into server and client binaries for support diagnostics.
- [ ] Add unauthenticated `GET /v1/version` returning server version, protocol
      version and minimum supported client protocol/version, and `GET /healthz`
      returning a minimal 200 OK suitable for container and update health
      checks. Neither endpoint leaks secrets, member data or server config.
- [ ] Add a protocol version constant and exchange it on text/voice WebSocket
      and API connections as appropriate: compatible versions continue, and an
      unsupported client or server produces a specific compatibility error
      with the versions involved and an update instruction (not a generic
      network/auth error).
- [ ] Client shows its own version and the selected server's version in
      Settings/About, and renders a clear update-required/update-available
      message when a handshake reports an unsupported pairing, keeping cached
      history readable where the existing offline behavior allows.
- [ ] Add server tests for endpoint payloads, health, protocol compatibility and
      rejection, and client tests for version display and mismatch messages;
      record checks and macOS limits.
