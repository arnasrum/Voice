# 03: Join, mute, and leave voice

**What to build:** Members choose a voice channel to talk while playing. They join muted and can mute again without leaving or losing incoming audio.

**Blocked by:** [01](01-host-and-join-by-invite.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), criterion 3.

- [ ] Host commands create, rename, archive, and restore voice channels. Archiving ends active sessions and prevents new joins. Restoration makes the channel available without auto-joining anyone.
- [ ] Opening a server does not join voice. Four members explicitly join the same channel, initially muted. Once one unmutes, the other three hear them through the host's encrypted WebRTC transport carrying Opus over UDP.
- [ ] Muting stops outgoing audio but keeps playback. Leaving or disconnecting ends capture and playback. Only active members can join, and only participants in that channel receive its audio. Removing a membership ends its voice session.
- [ ] Verify with known audio through the client's normal input and output, and smoke-test with a real microphone and speakers.
