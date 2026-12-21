# 02: Exchange text and retain history

**What to build:** Members use the server's default text chat to plan a game. They see messages from the group as they arrive and can catch up on recent messages when they return.

**Blocked by:** [01](01-host-and-join-by-invite.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), criterion 2.

- [ ] Two members exchange plain-text messages through the shipped client. Each sees the correct author and message without refreshing.
- [ ] After a normal server restart and client relaunch, a returning member can read previously accepted messages in recent history.
- [ ] If the server does not accept a send, the client shows failure rather than presenting it as accepted.
- [ ] The server admits only members to read or send messages. Text traffic is encrypted in transit.
- [ ] The host can follow the backup instructions to save the persistent data, including recent message history.
