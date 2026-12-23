# 07: Admin channel management

**What to build:** Let server admins list, create, rename, archive and restore
text and voice channels from Settings, backed by admin-authorized HTTP
endpoints and live updates for connected members. See the
[polish spec](../spec.md).

**Blocked by:** 06.

**Status:** done

- [x] Add admin-only server endpoints to list all channels (active and
      archived) and create, rename, archive and restore channels. Use the same
      name validation as the CLI (1–64 characters, control characters
      rejected) and require admin authorization on every request; non-admins
      get 403 and unchanged state. Keep host CLI commands working.
- [x] Broadcast channel changes to connected members so sidebars and channel
      lists update live without a restart; archiving a voice channel ends its
      active voice sessions, and archiving a text channel keeps history
      readable and blocked for sends as today; restoring never auto-joins or
      auto-selects a channel.
- [x] Add the Settings → Server → Channels admin section: list active and
      archived channels by kind, create with name and kind, rename, archive
      with confirmation, and restore. Show validation and request errors
      inline, keep controls disabled while a request is in flight, and keep
      every action keyboard accessible.
- [x] Ensure non-admins see no channel-management controls and that admin
      revocation hides them on the next home refresh as with existing admin
      controls.
- [x] Add server and client tests for authorization, validation, archive/restore
      effects and live updates; verify the admin flow live on macOS and record
      limits.

## Implementation notes

- `crates/server/src/http/channels.rs` adds admin-authorized list/create/rename/
  archive/restore endpoints with CLI-equivalent NFC name validation, admin
  checks on every request, unknown/malformed ID handling, and live member
  broadcasts. Voice archive cancels active rooms; text archive preserves
  history and existing send-blocking; restore does not select or join channels.
  Host CLI channel commands remain functional.
- Settings → Server → Channels lists active and archived text/voice channels,
  supports create with kind, inline rename, confirmed archive, restore, inline
  validation/request errors, disabled controls while loading/in-flight, retry
  after failed initial channel load, and live server updates. Pending request
  kinds drive accurate success notices. Non-admin/revoked admins see no
  channel-management controls.
- Client channel list syncs from both admin replies and live `TextEvent::Channels`;
  worker channel failures no longer generate redundant member/home requests.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  unrelated warning in `crates/client/src/update.rs`).
- Temporary PostgreSQL 17 (`DATABASE_URL=...`, `--test-threads=1`):
  `cargo test -p voice-server --locked --offline -- --test-threads=1` — 69
  server tests passed, including admin authorization, non-admin 403/unchanged
  state, validation boundaries (empty/whitespace/65 chars/control chars/NFC),
  live WebSocket channel broadcasts, text archive history behavior, and a new
  HTTP voice-archive test asserting active sessions are cancelled.
- `cargo test -p voice-client --offline` — 221 client tests passed, including
  admin channel visibility, create/rename/archive-confirm/restore command and
  busy-state behavior, validation and request errors, initial-load retry,
  live channel list updates/order, and non-admin hiding.
- Independent review fixes resolved P2/P3 findings: live admin list sync,
  initial-load race/retry, busy guards for all controls, action-specific
  notices, duplicate refresh cleanup, NFC parity, list ordering, and voice
  HTTP archive coverage.
- Limits: no OS pointer/keyboard automation was available for a live macOS GUI
  run, so the admin flow is covered through rendered GPUI tests at 1100×900 and
  database-backed HTTP/WebSocket tests; host CLI manual smoke and visual
  screenshots were not performed in this environment.
