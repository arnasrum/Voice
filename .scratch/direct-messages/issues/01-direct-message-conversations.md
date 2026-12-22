# 01: Direct-message conversations on the server

**What to build:** Server-side one-to-one conversations: create/reuse by
pair, list with previews, send and read messages — participants only,
admins included in "nobody else". See the [spec](../spec.md).

**Blocked by:** none beyond shipped 0.2 text channels and 0.4 memberships.

**Status:** ready-for-agent

Spec: [Direct messages](../spec.md).

- [ ] Creating/opening a conversation with a member returns the existing conversation for that pair instead of duplicating it; self-conversations are rejected.
- [ ] Either participant can send and read messages (latest-page history like channels); a third member — including a server admin — gets the same rejection as a non-participant on every DM endpoint.
- [ ] The conversation list for a member includes only their conversations, with the other member's display identity and last-message preview/timestamp.
- [ ] A removed member loses access (404/403 as with other removed-member paths); the remaining participant keeps readable history but sending is rejected.
- [ ] Server tests cover pair uniqueness, participant-only read/send, admin-no-bypass, removed-member behavior, and list scoping.
