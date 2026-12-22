# Message editing and deletion

Status: ready-for-agent

Let authors edit and delete their retained messages in text channels and direct
messages, and let server admins delete messages in text channels for
moderation. Changes propagate to other connected members and never leave old
content or attachment bytes behind.

Tickets: [01](issues/01-server-message-edits.md), [02](issues/02-client-message-edits.md), [03](issues/03-verify-message-edits.md).

## Decisions

- **Permissions:** an active member can edit or delete their own retained
  message in a text channel or direct-message conversation they can read.
  Server admins can delete any text-channel message (moderation) but cannot
  edit another member's message. Admins have no special access to direct
  messages they do not participate in; only the author can edit or delete a
  direct message. Removed members and nonparticipants cannot act.
- **Archived channels:** editing and sending are rejected in archived text
  channels. The author and admins may still delete retained messages in an
  archived channel; existing attachments stay readable until deleted/expired.
- **What an edit changes:** editing replaces the message body and (in text
  channels) the explicit mention IDs, under the same body/mention validation as
  sending. A message with attachments may be edited to an empty body; a message
  without attachments cannot. Reply target and attachments are immutable on
  edit: attachments cannot be added, removed or reordered, and the reply target
  does not change. The message keeps its id, author and original timestamp and
  gains an `edited_at` timestamp displayed as an “edited” marker. There is no
  edit history; the last accepted edit wins and old body text is not retained.
- **Edit side effects:** edited mention rows replace the previous ones using
  the same active-member filtering/cap. An edit does not make an
  already-read message unread and does not create a new message id; if an
  unread message’s mentions change, sidebar summary metadata reflects the
  current mentions on refresh/activity. If link previews are enabled, the old
  preview for the message is removed immediately and the new body gets at most
  one async preview fetch; a completion from an older edit revision is
  discarded. Emote/link rendering uses the current message body and catalogs.
- **Deletion:** deleting hard-deletes the message body, mention rows, link
  preview and attachment bytes, and frees attachment storage; no tombstone or
  content is kept in history. Send receipts are retained so retrying the
  original send id cannot recreate a deleted or expired message. Deletion is
  idempotent for an authorized actor in that channel/conversation (an already
  absent message is a no-op). Replies targeting the deleted message lose their
  preview relation and remain ordinary messages. Latest-message/mention
  summaries are recomputed after deletion.
- **Live delivery:** text-channel connections reading the affected channel
  receive the full edited message or deleted id; unselected channels receive
  a lightweight summary/activity refresh only when latest-message or mention
  metadata changes, never the body. Direct-message edit/delete events are
  delivered only to the two active participants so an open conversation and
  the direct list update; offline participants see the result on their next
  history/list load. Events for a deleted or expired message are not delivered
  to removed members or nonparticipants.
- **Client behavior:** message actions are available by pointer and keyboard.
  Editing opens the message composer in edit mode with Save/Cancel, preserves
  the original attachments as read-only, restores the draft on cancel, keeps
  the edit open on validation/send error, and shows the edited marker after
  acceptance. Delete requires an explicit confirmation; failures keep the
  message and show an error. Live edits/deletes update or remove the message
  without a scroll jump; a deleted reply target’s quote disappears. Admin
  delete-any controls appear only for text-channel messages and only for
  admins; DM and non-admin views never show them.

## Out of scope

- Edit history/audit log, undelete/restore, bulk delete/purge, pinned/saved
  messages, admin editing others' messages, and admin access to DMs they are
  not part of.
- Editing/adding/removing attachments, changing a reply target, reactions,
  threads, message forwarding, and offline edit/delete queues.
- Server-synchronized read receipts or push notifications for edits/deletes.
