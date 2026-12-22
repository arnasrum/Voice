# 01: Server replies, mentions and channel activity

**What to build:** Let text messages reference a retained message in the same
channel, record explicit member mentions, and give members per-channel activity
metadata for the sidebar. See the [spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [ ] A text message can carry an optional reply target id. The server accepts it only when the target is a retained message in the same text channel and rejects missing, expired or other-channel targets. Only the target id is stored; history and live responses join the retained target for a preview (author id/name, timestamp and the first 160 characters of the body with whitespace collapsed). Retention/removal clears the relation without deleting the reply.
- [ ] A text send can carry explicit mention membership IDs. The server stores at most 16 distinct active members of this server other than the author; self, unknown, removed and other-server IDs are dropped. History, live and accepted responses include the stored mention IDs; existing messages without replies/mentions remain valid.
- [ ] On connect and channel refresh, each member receives each text channel's latest retained message id and latest retained message id (by another member) that mentions that member. Messages sent in a channel the connection is not reading produce a lightweight activity notice (channel id, message id, caller-mentioned flag) without the body; the selected channel still receives the full message and reply/mention payload.
- [ ] Channel activity and mention metadata are computed per requesting member: another member's mentions never appear as the caller's, removed members stop receiving activity, and archived channels remain readable with their latest retained ids but reject sends.
- [ ] Server tests cover same-channel/other-channel/missing reply targets, reply preview encoding and retention clearing, mention filtering/deduplication/cap, per-member latest/mention queries, unselected-channel activity without body, selected-channel full messages, membership removal and migration defaults.
