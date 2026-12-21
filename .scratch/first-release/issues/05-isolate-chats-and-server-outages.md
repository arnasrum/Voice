# 05: Isolate chats and server outages

**What to build:** A member can send text independently of their voice session and keep using one server if another goes offline. Channels and servers never mix conversations.

**Blocked by:** [02](02-exchange-text-and-retain-history.md), [03](03-join-mute-and-leave-voice.md), [04](04-join-and-switch-between-servers.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), isolation in criterion 4 and outage behavior in criterion 5.

- [ ] While in voice on one server, send text in different channels on that server and on a second server. Voice stays put, the active voice server and channel are visible with mute and leave controls, and each message appears only in its addressed channel.
- [ ] Joining a different voice channel ends the prior session. Only participants in the joined channel on the correct server receive its audio.
- [ ] Stop one server while a voice session is active on the other. The stopped server is visibly offline, its unconfirmed sends are not shown as accepted, and voice and text on the other server remain usable.
- [ ] After an affected connection returns, text reconnects automatically and a dropped voice session requires an explicit, muted rejoin.
- [ ] Block UDP media while keeping HTTPS reachable. The client reports voice unavailable on the affected server, but text continues to work without a media relay.
