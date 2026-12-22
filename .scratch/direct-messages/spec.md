# Direct messages

Status: ready-for-agent

Members can exchange private one-to-one text messages outside server
channels. A direct-message conversation belongs to exactly its two members:
nobody else on the server — including admins — can read it.

Tickets: [01](issues/01-direct-message-conversations.md), [02](issues/02-client-direct-messages.md), [03](issues/03-verify-direct-messages.md), [04](issues/04-aggregate-direct-messages.md).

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
- **Client surface:** direct messages are a top-level view outside any
  server, opened from a DM button in the server rail (or narrow top bar).
  Its own sidebar holds the aggregate list across every joined server:
  conversations show the other member's display name/avatar, last-message
  preview, unread dot, and the server they belong to, with `All` plus
  per-server filter chips. Selecting a conversation opens the familiar
  message list + composer pane and switches to that conversation's server
  when needed. New conversations start from the picker in the DM view
  (all joined servers' members, filtered by the active server filter) or
  from a server's member roster. Unread state is a dot derived from
  locally stored last-read timestamps per server + conversation.
- **Members sidebar:** each server view shows its members in a dedicated
  sidebar on the right (own column, separate from channels; includes self),
  rather than inside the channel sidebar. Clicking another member opens a
  direct message with them in the top-level DM view.
- **Aggregation is a client view only:** server storage, identity, and
  privacy remain strictly per server; conversation data is never shared
  between servers or sent to another server's users. Clients poll the
  conversation list of every connected server so aggregate previews/unread
  stay current, while read markers only advance for the selected server's
  open conversation.
- **Scope limits:** text only (media attachments remain the 0.3 channel
  feature), two participants only (no group DMs), no read receipts beyond
  the local unread dot, no message editing/deletion.

## Out of scope

- Group conversations, message editing/deletion, read receipts, DM media
  attachments, and cross-server conversation storage/federation (the
  aggregate list is a local UI view over per-server conversations).
