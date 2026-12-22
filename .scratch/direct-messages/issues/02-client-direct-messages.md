# 02: Direct messages in the desktop client

**What to build:** The client DM surface: sidebar section, conversation
pane reusing the channel message list/composer, unread dots, and starting
conversations. See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Direct messages](../spec.md).

- [x] A Direct Messages sidebar section lists the signed-in member's conversations (other member's name/avatar, last-message preview); selecting one opens its history in the familiar pane with working composer/send.
- [x] New conversations can be started from the member roster and from a picker in the DM section; reopening an existing pair navigates to it instead of duplicating.
- [x] Unread conversations show a dot from locally stored last-read timestamps; opening a conversation clears it.
- [x] Sending stops working (with an explanatory state, not a silent failure) when the other member was removed; channel text/voice behavior is unchanged.
- [x] Narrow-window layout fits the DM section and conversation pane like channels.

## Implementation notes

- **State/protocol** (`gpui_shell.rs`): `DirectData` per server (conversation list, open `DirectChat` with history/pending/scroll, pending sends, error/warning) plus `Expected::{DirectOpen, DirectList, DirectHistory}` in the ordered request queue. Requests polled every 2 s for the selected server (`DirectList` + latest `DirectRead` when a DM is open; 2s cadence uses the existing 100 ms tick); `DirectOpen` on demand for new pairs. Reconcile includes direct pending send ids; expiry marks DM pending unconfirmed.
- **Sidebar/pane**: wide sidebar gains scrollable DIRECT MESSAGES section (New picker + conversation rows with avatar/name/unread dot/preview/unavailable marker) and a MEMBERS roster (click starts/opens DM); narrow layout gains a bounded-scroll DM section with picker/member chips and conversation chips. DM pane reuses the familiar message-list renderer (avatars, timestamps, pending/retry rows, Load older, reconnect/cached/offline states), explains when the other member was removed and hides the composer; submit is also guarded in state. Selected channel highlight is hidden while a DM pane is open; drafts swap per channel/DM and per server.
- **Unread**: locally persisted `dm-reads.json` in the profile directory (`<origin>|dm|<conversation_id>` → last-read `sent_at_unix_ms`); dots derived from newer last messages by the other member and cleared when opening/viewing (only while the server is selected).
- **Reviews** fixed pre-commit: late `DirectConversation` no longer steals the composer/channel (pending-open member token, cleared on selecting another conversation/channel/server); `start_direct` checks existing pairs before the busy guard; latest-history gap detection replaces a non-overlapping page and adopts `has_more`; unread only advances while the DM is actually selected; channel/chip highlight cleared during DM view; stale warning cleared on successful history/reconnect; narrow DM section height capped; roster/picker member avatars now fetched; archived-channel focus guard fixed for DM composer; loading placeholder for the initial list; narrowed expected-queue consumption for DirectHistory.
- **Verification**: `cargo fmt --all -- --check` clean; `cargo check --workspace --all-targets` 0 warnings; `cargo test --locked --workspace` 48 client (7 new DM tests: list/open/history/persistence, send pending accept/reject/retry, removed-member history readable+send blocked, pair reuse/drafts, gap replacement, selection-gated unread, late-open cancellation) + 21 server pass. No live GPUI screenshot was captured for DM surfaces (dev-stack server image predates DM schema); behavior is covered by state tests and the ticket-01 live WebSocket smoke.
