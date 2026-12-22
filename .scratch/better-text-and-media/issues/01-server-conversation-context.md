# 01: Server replies, mentions and channel activity

**What to build:** Let text-channel and direct messages reference a retained
message in the same conversation, record explicit channel mentions, and give
members per-channel activity metadata for the sidebar. See the
[spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [x] A text-channel message or direct message can carry an optional reply target id. The server accepts it only when the target is a retained message in the same text channel or the same direct-message conversation and rejects missing, expired, other-channel and other-conversation targets. Only the target id is stored; text and direct history/live responses join the retained target for a preview (author id/name, timestamp and the first 160 characters of the body with whitespace collapsed). Retention/removal clears the relation without deleting the reply.
- [x] A text-channel send can carry explicit mention membership IDs. The server stores at most 16 distinct active members of this server other than the author; self, unknown, removed and other-server IDs are dropped. Text history, live and accepted responses include the stored mention IDs; direct messages have no mention metadata. Existing messages without replies/mentions remain valid.
- [x] On connect and channel refresh, each member receives each text channel's latest retained message id by another member and latest retained message id by another member that mentions that member. Messages by another member sent in a channel the connection is not reading produce a lightweight activity notice (channel id, message id, caller-mentioned flag) without the body; the selected channel still receives the full message and reply/mention payload. Own messages never advance unread/mention summaries or produce activity.
- [x] Channel activity and mention metadata are computed per requesting member: the caller's own messages and another member's mentions never appear as the caller's unread/mention metadata, removed members stop receiving activity, and archived channels remain readable with their latest retained other-authored ids but reject sends. Direct-message reply previews are visible only to conversation participants.
- [x] Server tests cover same-channel/other-channel/missing reply targets, direct same-conversation/other-conversation/missing reply targets, reply preview encoding and retention clearing in both message kinds, mention filtering/deduplication/cap, per-member latest/mention queries, unselected-channel activity without body, selected-channel full messages, membership removal, direct participant authorization and migration defaults.

## Implementation notes

- Migration `0011_conversation_context.sql` adds nullable self-referencing `reply_to_id` foreign keys (`ON DELETE SET NULL`) to `text_messages`/`direct_messages`, plus `text_message_mentions` with a `(membership_id, message_id)` index.
- Protocol adds `ReplyPreview`, `ChannelSummary`, optional reply/mention fields with serde defaults, and `ChannelSummaries`/`ChannelActivity` events. Client changes are compile-only for ticket 02: new events are ignored, requests send no reply/mentions yet.
- Store joins retained reply targets at read time (same 160-character collapsed excerpt builder for text and direct), filters mentions to deduplicated active non-author members capped at 16, and locks reply targets `FOR KEY SHARE` during validation so concurrent pruning cannot turn a reply into a foreign-key error.
- Channel summaries exclude the requesting member's own authored messages; live activity returns none for own messages. Connections receive summaries on connect and channel-list refresh, full `Message` for their selected channel, and body-free `ChannelActivity` for other channels. A retention-only summary change is reflected on the next reconnect/channel refresh.

## Verification

Ran against a fresh PostgreSQL 17 container (`DATABASE_URL=postgresql://voice:voice@127.0.0.1:55432/voice_test?sslmode=disable`):

- `cargo fmt --all -- --check` clean
- `cargo check --workspace --all-targets` 0 warnings
- `cargo test --locked --workspace` → **64 client + 29 server tests pass**
- New server coverage: 4 DB-backed store tests (reply/mention/summary/activity, mention cap, direct replies, legacy rows) plus a real WebSocket test (channel-list refresh summaries, selected full message with mentions, unselected activity without body, direct mention flag false, own-reply activity suppression).
- Independent review found a retention race, own-message summary/activity behavior, and missing edge-case tests; fixes and added tests were re-reviewed with no remaining findings.
