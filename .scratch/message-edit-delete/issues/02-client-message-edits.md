# 02: Client message editing and deletion

**What to build:** Add edit/delete message actions, composer edit mode,
confirmation, edited markers and live edit/delete state updates for text
channels and direct conversations in the GPUI client. See the [spec](../spec.md).

**Blocked by:** 01, better-text-and-media 02, 04, 06.

**Status:** ready-for-agent

Spec: [Message editing and deletion](../spec.md).

- [x] Author message actions (pointer and keyboard) let the author edit or delete their own messages in text channels and direct conversations; admins also see Delete on text-channel messages they do not own but never Edit. Non-admins and nonparticipants see no unauthorized controls; archived channels show delete only, no edit/send; DMs show author-only actions even for admins.
- [x] Edit mode shows the original body and mention chips in the composer with Save/Cancel, displays original attachments as read-only, disallows changing attachments/reply target, validates blank bodies only when attachments exist, keeps the edit open with an error on send/validation failure, restores the draft on cancel, and clears/abandons edit mode safely when switching channel, server or direct conversation. Accepted edits update the message and show an “edited” marker.
- [x] Delete action requires explicit confirmation; failure keeps the message visible with an inline error, slow requests show pending state, and success removes the message. Author delete works in archived channels and admins can delete others' channel messages. Direct messages never expose admin delete.
- [x] Live edit events update the message in place, replace rendered links/previews/emotes, and keep attachments; preview update events update the card without duplicate cards/scroll jump. Live delete removes the message, clears quotes whose target was deleted, updates direct-list last-message previews/unread state, and closure/expiry removes the message without scroll jumps or stale controls.
- [x] Client state/widget tests cover permission/control visibility (author, admin, DM, archived, nonparticipant), edit start/save/cancel/error and channel-or-conversation switching, immutable attachments and blank-body rule, mention-chip edits, delete confirmation/failure/success, live edit/delete updates in channel and DM, deleted reply quotes, direct-list preview/unread updates and admin-vs-DM controls.

## Verification

- `cargo fmt --all -- --check` — clean.
- `cargo test --locked -p voice-client` — 109 passed on macOS.
- `cargo check --locked --workspace --all-targets` — clean.
- Rendered GPUI tests exercise pointer and keyboard activation, edit/delete permissions, archived/unavailable/offline/removed states, draft restoration, read-only attachments, mention-chip edits, validation/timeout/rejection handling, live updates, deleted quotes and direct-list unread/preview changes.
