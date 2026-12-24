# 05: Server update visibility for admins

**What to build:** Show admins when their server is behind the latest release
and make client/server compatibility messages actionable, without letting the
client update the server. See the [release updates spec](../spec.md).

**Blocked by:** 01, 02, and 0.6 first-release-polish ticket 06 (Settings
information architecture).

**Status:** done

- [x] Fetch and cache `releases.json` from its stable HTTPS URL with a short
      timeout and graceful offline/failure behavior; never block startup or
      send document content outside the update check. Provide a refresh action
      in Settings.
- [x] In the admin-only Settings → Server area, show the selected server's
      version from `/v1/version` against the latest published server release
      and display an "Update available" notice with the version and a concise
      pointer to the self-hosting update instructions when newer. Hide this
      from non-admins and mark unavailable/older servers clearly.
- [x] Surface unsupported client/server compatibility as an actionable message
      for both admins (server needs update) and members (client needs update),
      linking to the relevant update instructions without pretending to update
      automatically.
- [x] Keep version/update notices readable in compact windows and across
      default/light/saturated themes, with accessible labels and no
      color-only state.
- [x] Add client tests for manifest fetch/cache/timeout, newer/current/older
  comparisons, admin-only visibility and mismatch messages; verify live on
  macOS against a local manifest/server and record limits.

## Implementation notes

- `VOICE_RELEASES_URL` (debug runtime override) or the sibling
  `releases.json` of `VOICE_UPDATE_URL` supplies the manifest URL; it must be
  HTTPS without credentials. Fetch uses a 5-second timeout, a 512 KiB cap,
  and only a User-Agent header. Manifest validation requires stable release
  and server versions. Results are cached atomically at
  `<profile>/release-manifest.json`, loaded on startup, fetched once in the
  background without blocking the window, and retained on refresh failure.
- Admin Settings → Server shows the selected `/v1/version` against the
  latest published server release with explicit non-color-only states:
  Update available, Up to date, Newer than latest, Server version
  unavailable, Loading, and Latest unavailable. A Refresh release manifest
  action retries; newer states link to the GitHub-hosted self-hosting update
  guide when available and always include the docs path. Non-admins never see
  the section or refresh action.
- Protocol compatibility errors now carry `CompatibilityAction`
  (`update_client`/`update_server`) through the server 426 payload and client
  API errors. The unavailable screen shows role-specific guidance: client
  update link for anyone needing a newer client, server update link for
  admins when the server is behind, and an ask-the-host message for non-admin
  members. Reconnecting is paused during compatibility errors; the client
  never updates the server.
- Notices use wrapped, min-width-zero layouts with text labels and keyboard
  focusable guide/refresh buttons, fitting both compact and wide dialogs.

## Verification (2026-12-24)

- `cargo test -p voice-client update::tests --offline` — 9 passed, including
  Version comparison (newer/current/older), manifest parse/cache/validation,
  docs URL derivation, HTTPS requirement, and a 150 ms timeout against a
  silent local TLS socket.
- `cargo test -p voice-client rendered_server_settings_shows_admin_release_status_and_updates rendered_server_release_status_fits_compact_window rendered_compatibility_errors_offer_role_specific_update_guides --offline`
  — passed; admin-only visibility, all release states, docs URL opening,
  compact-window bounds, and client/server/member compatibility guidance.
- `cargo test -p voice-protocol --offline` — 2 passed.
- `env -u DATABASE_URL cargo test -p voice-server --offline` — 73 passed
  (including 426 action assertions).
- `cargo test -p voice-client --offline` — 254 passed.
- `cargo fmt --all -- --check` and `cargo check --workspace --all-targets --offline`
  — passed (one pre-existing unused `Ed25519KeyPair` import warning in
  `update.rs`).
- `sh scripts/tests/release-tools`, `sh scripts/tests/update-server`,
  `sh scripts/tests/setup-server` — passed.
- Limits: rendered GPUI tests ran on macOS; no packaged GUI app was manually
  driven and no trusted local HTTPS manifest was served end-to-end. The live
  timeout path and non-HTTPS rejection were exercised; a real published
  GitHub release/host remains untested in this environment.
