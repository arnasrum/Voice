# 05: Isolate chats and server outages

**What to build:** A member can send text independently of their voice session and keep using one server if another goes offline. Channels and servers never mix conversations.

**Blocked by:** [02](02-exchange-text-and-retain-history.md), [03](03-join-mute-and-leave-voice.md), [04](04-join-and-switch-between-servers.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), isolation in criterion 4 and outage behavior in criterion 5.

- [x] While in voice on one server, send text in different channels on that server and on a second server. Voice stays put, the active voice server and channel are visible with mute and leave controls, and each message appears only in its addressed channel.
- [x] Joining a different voice channel ends the prior session. Only participants in the joined channel on the correct server receive its audio.
- [x] Stop one server while a voice session is active on the other. The stopped server is visibly offline, its unconfirmed sends are not shown as accepted, and voice and text on the other server remain usable.
- [x] After an affected connection returns, text reconnects automatically and a dropped voice session requires an explicit, muted rejoin.
- [x] Block UDP media while keeping HTTPS reachable. The client reports voice unavailable on the affected server, but text continues to work without a media relay.

## Verification

- The Apple Silicon macOS and x86-64 Linux desktop clients sent text in two channels on one Compose server and a channel on a second server. Each message appeared only in the addressed channel, with the original call and its controls still visible.
- On Linux, injected a 700 Hz tone through normal audio input and measured normal playback output. The correct room received it, the other room and server did not, and the old room stayed silent after handoff. The tone continued on one server while the other was stopped.
- On macOS, stopped one server with a send awaiting confirmation. Its server entry reported text offline, the send remained unconfirmed, and the other server could still send text while in voice. Text reconnected automatically, the interrupted send was not replayed, and manual retry stored exactly one message. Dropped voice required an explicit rejoin and started muted.
- Reopened the macOS client with a server stopped; it showed the server as unavailable and recovered automatically after restart. A revoked saved credential stopped retrying and showed membership removal. Blocking only UDP reported voice unavailable while text still worked.
