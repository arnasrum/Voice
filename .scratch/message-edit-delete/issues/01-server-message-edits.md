# 01: Server message editing and deletion

**What to build:** Persist edits/deletions for text-channel and direct messages
with permissions, validation, link-preview/attachment/mention cleanup, and
live event delivery. See the [spec](../spec.md).

**Blocked by:** better-text-and-media 01, 03, 05 (reply/mention, attachment and preview models).

**Status:** ready-for-agent

Spec: [Message editing and deletion](../spec.md).

- [ ] Add authenticated edit and delete requests/responses for text-channel and direct messages, plus `edited_at` on both message payloads. Edits validate the same body/control rules as sends (empty body allowed only when immutable attachments exist), replace text-channel mention rows with the same active filtering/cap, reject archived/direct-unavailable/removed cases per spec, and expose the edited message to the author; direct messages carry no mentions.
- [ ] Permissions: only the active author can edit/delete their own retained message; active admins can delete any retained text-channel message but never edit another member's message; direct messages are author-only, with no admin override; removed members and nonparticipants are rejected. Deletion is idempotent for an authorized actor and does not recreate a receipt-backed message.
- [ ] Edit side effects: reply target and attachments stay immutable; old link preview is removed and at most one new async fetch runs for the edited body, with stale completions from older edit revisions discarded; mention metadata is replaced; no edit history/body copy is retained; last accepted edit wins; edits do not create new unread message ids.
- [ ] Deletion hard-deletes body, mentions, preview rows and attachment bytes/storage, keeps send receipts for idempotent expired/deleted resend, clears reply relations so replies remain ordinary, and recomputes latest-message/mention summaries. Archived-channel rules allow author/admin delete but reject edits.
- [ ] Live delivery sends full edited messages/deleted ids only to active channel readers on the affected channel, lightweight summary refreshes to other channel connections only when latest/mention metadata changes, and edit/delete events only to active direct-message participants. Offline/expired/deleted/removed cases never leak changes.
- [ ] Server tests cover text/DM edit validation and permissions, admin delete-any vs edit-denied, archived rules, mention replacement, immutable attachments and empty-body rules, preview invalidation/stale fetch drop, delete storage cleanup/receipt idempotency/reply clearing/summary recompute, direct participant isolation and live event targeting.
