# 01: Server message editing and deletion

**What to build:** Persist edits/deletions for text-channel and direct messages
with permissions, validation, link-preview/attachment/mention cleanup, and
live event delivery. See the [spec](../spec.md).

**Blocked by:** better-text-and-media 01, 03, 05 (reply/mention, attachment and preview models).

**Status:** ready-for-agent

Spec: [Message editing and deletion](../spec.md).

- [x] Add authenticated edit and delete requests/responses for text-channel and direct messages, plus `edited_at` on both message payloads. Edits validate the same body/control rules as sends (empty body allowed only when immutable attachments exist), replace text-channel mention rows with the same active filtering/cap, reject archived/direct-unavailable/removed cases per spec, and expose the edited message to the author; direct messages carry no mentions.
- [x] Permissions: only the active author can edit/delete their own retained message; active admins can delete any retained text-channel message but never edit another member's message; direct messages are author-only, with no admin override; removed members and nonparticipants are rejected. Deletion is idempotent for an authorized actor and does not recreate a receipt-backed message.
- [x] Edit side effects: reply target and attachments stay immutable; old link preview is removed and at most one new async fetch runs for the edited body, with stale completions from older edit revisions discarded; mention metadata is replaced; no edit history/body copy is retained; last accepted edit wins; edits do not create new unread message ids.
- [x] Deletion hard-deletes body, mentions, preview rows and attachment bytes/storage, keeps send receipts for idempotent expired/deleted resend, clears reply relations so replies remain ordinary, and recomputes latest-message/mention summaries. Archived-channel rules allow author/admin delete but reject edits.
- [x] Live delivery sends full edited messages/deleted ids only to active channel readers on the affected channel, lightweight summary refreshes to other channel connections only when latest/mention metadata changes, and edit/delete events only to active direct-message participants. Offline/expired/deleted/removed cases never leak changes.
- [x] Server tests cover text/DM edit validation and permissions, admin delete-any vs edit-denied, archived rules, mention replacement, immutable attachments and empty-body rules, preview invalidation/stale fetch drop, delete storage cleanup/receipt idempotency/reply clearing/summary recompute, direct participant isolation and live event targeting.

## Verification

- `cargo fmt --all -- --check` — clean.
- `cargo test --locked -p voice-server -- --test-threads=1 message_mutations link_previews_persist previews_fetch_once completed_preview_pushes direct_requests_route live_text_delivery attachments_are_scoped` — 9 passed using a disposable PostgreSQL 17 database and real WebSocket clients on macOS.
- `cargo test --locked -p voice-client -- channel_markers rendered_link_and_preview_card_open_only_on_click view_switches_clear_selection direct_list attachment` — 11 passed on macOS, including mention/unread summary replacement. Desktop edit/delete controls and end-to-end GUI verification are tickets 02 and 03.
