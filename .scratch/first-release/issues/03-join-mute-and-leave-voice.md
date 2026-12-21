# 03: Join, mute, and leave voice

**What to build:** Members choose a voice channel to talk while playing. They join muted and can mute again without leaving or losing incoming audio.

**Blocked by:** [01](01-host-and-join-by-invite.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), criterion 3.

- [x] Host commands create, rename, archive, and restore voice channels. Archiving ends active sessions and prevents new joins. Restoration makes the channel available without auto-joining anyone.
- [x] Opening a server does not join voice. Four members explicitly join the same channel, initially muted. Once one unmutes, the other three hear them through the host's encrypted WebRTC transport carrying Opus over UDP.
- [x] Muting stops outgoing audio but keeps playback. Leaving or disconnecting ends capture and playback. Only active members can join, and only participants in that channel receive its audio. Removing a membership ends its voice session.
- [x] Verify with known audio through the client's normal input and output, and smoke-test with a real microphone and speakers.

## Verification

- Four x86-64 Linux desktop clients joined explicitly and started muted. A 700 Hz tone entered one client's normal audio input and reached the other three clients' normal audio outputs. Muting stopped the tone without stopping playback. Switching rooms, leaving, and removing membership stopped audio from reaching the affected clients.
- An Apple Silicon Mac played the received tone through its built-in speakers. Its built-in microphone picked up the tone and sent it to a Linux client in a separate channel. Muting the Mac stopped the tone at that receiver.
- Verified host channel creation, rename, archive, and restore against PostgreSQL. Archive ended the affected sessions and removed the join control. Restore and server restart did not auto-join anyone; explicit rejoin started muted. The voice endpoint rejected an unauthenticated WebSocket upgrade.
- Dropped voice UDP in the isolated Compose stack. The desktop reported voice unavailable while a message still reached another member over secure WebSocket.
