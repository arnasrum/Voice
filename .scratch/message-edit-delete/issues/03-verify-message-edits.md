# 03: Verify message editing and deletion

**What to build:** Exercise edit/delete end-to-end with real GPUI clients for
text channels and direct messages, and record outcomes and limitations. Do not
mark verified for paths not actually exercised.

**Blocked by:** 02, better-text-and-media 07.

**Status:** ready-for-agent

Spec: [Message editing and deletion](../spec.md).

- [ ] Two members edit their own text-channel and direct messages: both connected clients update live, the edit marker appears, original timestamp/author persist, mention chips change, attachments remain read-only, an attachments-only message can be edited to an empty body, and non-attachment blank/invalid edits are rejected while the edit stays open. Links/previews update or disappear according to the edited body; no edit history is shown.
- [ ] Permission matrix is exercised: non-author/non-admin cannot edit or delete someone else's message (controls absent, endpoints reject), an admin can delete another member's text-channel message but cannot edit it, admins have no DM override, and archived channels reject edits while author/admin deletion follows the spec.
- [ ] Deletion removes message content/attachments/storage from history and live clients, replies targeting it become ordinary messages, retrying the original send id does not recreate it, repeated deletion is idempotent, offline/rejoining clients no longer see it, and direct-list/unread metadata updates.
- [ ] Admin/author direct-message edits/deletes reach only the two participants; nonparticipants and removed users see nothing. Configured attachment storage is freed/accounted after delete.
- [ ] Record exact commands/suites, screenshots/observations and platforms exercised. Leave a required acceptance item unchecked and the ticket incomplete if it is blocked; record limits actually encountered rather than marking untested modes verified.
