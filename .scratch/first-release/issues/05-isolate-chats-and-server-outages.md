# 05: Isolate chats and server outages

**What to build:** A member can use multiple servers without mixing their conversations or depending on all servers being online. One server going down must not interrupt an active conversation on another.

**Blocked by:** [02](02-exchange-text-and-retain-history.md), [03](03-join-mute-and-leave-voice.md), [04](04-join-and-switch-between-servers.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), isolation in criterion 4 and outage behavior in criterion 5.

- [ ] With two independently hosted servers, a text message sent to one appears only in that server's live chat and recent history. Each server uses its own membership and sender identity.
- [ ] Voice is heard only by members who joined the same room on the same server. A client has at most one active voice session; joining voice on another server ends the prior session.
- [ ] Stop one of the two servers. The client shows which server is offline and does not report an attempted send to it as accepted.
- [ ] Voice already active on the other server continues, and members can still exchange text there through the shipped client.
