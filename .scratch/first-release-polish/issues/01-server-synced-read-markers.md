# 01: Server-synced read markers and unread counts

**What to build:** Store each membership's read position for text channels and
direct conversations on the server, return unread and mention counts with
channel summaries and direct conversations, and let installations of the same
membership stay in sync. See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [x] Persist per-membership read positions for text channels and direct
      conversations (new migration), advanced only when the referenced message
      belongs to that channel/conversation and the membership is active;
      removed memberships and other members' markers are never readable or
      writable.
- [x] Protocol and text WebSocket accept mark-read operations for channels and
      DMs (including explicit rewind for mark-unread), broadcast updated
      summaries to the membership's other active sessions, and keep markers
      consistent with retention/deleted messages.
- [x] `Home`/channel summaries and direct-conversation payloads expose the
      caller's read position plus unread and mention counts (own messages
      excluded; mention counts respect existing mention tracking).
- [x] Client uses server markers as the source of truth for sidebar/DM markers
      and unread state; existing local `channel-reads.json` / `dm-reads.json`
      markers are migrated once by advancing server state where the server has
      none, then local files are no longer the source of truth. Opening or
      viewing a channel/DM advances the marker as today, without marking while
      another conversation is selected or offline.
- [x] Add server store/API/WebSocket tests (including two sessions of one
      membership and cross-member isolation) and client state tests; record
      checks and platform limits.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets` — passed (one pre-existing warning in concurrent unrelated `crates/client/src/update.rs` work).
- `env -u DATABASE_URL cargo test --workspace --locked -- --test-threads=1` — 158 client tests passed (includes unrelated concurrent update tests) and 62 server tests passed.
- Fresh temporary PostgreSQL 17 container (`DATABASE_URL=…`): `cargo test -p voice-server --locked -- --test-threads=1` — 62 server tests passed against migrations 0001–0019, including marker validation/counts/rewind, retention pruning retargeting, Home counts, two-session WebSocket sync, cross-member isolation, and unselected-channel deletion summary broadcasts.
- Client state tests cover legacy file migration/rewrite/removal, settled server markers taking precedence, DM history timestamp mapping, selected-only/offline marker gating, and Home snapshot merging while online.
- Platform limits: multi-installation synchronization was verified with two authenticated WebSocket sessions against PostgreSQL and client state tests, not live GPUI screenshots; no database-backed tests were run without a live PostgreSQL URL.
