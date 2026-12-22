# Direct messages

Status: ready-for-agent

Members can exchange private one-to-one text messages outside server
channels. A direct-message conversation belongs to exactly its two members:
nobody else on the server — including admins — can read it.

Tickets: [01](issues/01-direct-message-conversations.md), [02](issues/02-client-direct-messages.md), [03](issues/03-verify-direct-messages.md).

## Decisions

- **Conversation = a pair of memberships.** Opening a direct message with a
  member creates (or reuses) the single conversation for that pair;
  messages are stored against the conversation, visible only to its two
  participants.
- **Privacy is structural:** every DM read/send endpoint requires an active
  membership in that conversation. Server admins get no bypass — the admin
  role manages membership and appearance (0.4/0.5), never DM content.
- **Removed members:** a removed membership loses access entirely. The
  remaining member keeps the readable history but cannot send (the
  conversation shows the member as unavailable).
- **Delivery reuses text polling:** the existing membership text session
  also polls direct conversations (list with last-message preview and
  timestamp) and per-conversation messages, mirroring channel history
  pagination. No new realtime transport.
- **Client surface:** a Direct Messages section in the sidebar lists
  conversations by the other member's display name/avatar; selecting one
  opens the familiar message list + composer pane. New conversations start
  from the member roster or a picker in the DM section. Unread state is a
  dot derived from locally stored last-read timestamps per conversation.
- **Scope limits:** text only (media attachments remain the 0.3 channel
  feature), two participants only (no group DMs), no read receipts beyond
  the local unread dot, no message editing/deletion.

## Out of scope

- Group conversations, message editing/deletion, read receipts, DM media
  attachments, and cross-server direct messages.
