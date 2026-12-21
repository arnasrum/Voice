# 03: Join, mute, and leave voice

**What to build:** Members explicitly join the server's one group voice room to talk while playing. They can mute their microphone without leaving or losing incoming audio.

**Blocked by:** [01](01-host-and-join-by-invite.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), criterion 3.

- [ ] Opening the server does not join voice or start microphone capture. Two members who explicitly join can hear each other through the shipped client.
- [ ] Muting a participant stops their outgoing microphone audio; they can still hear the other participant. Unmuting allows them to speak again.
- [ ] Leaving ends capture and playback for that participant. A member outside the room does not receive its audio, and nonmembers cannot join.
- [ ] Voice traffic is encrypted in transit. Verify the voice flow with known audio through the client's normal input and output and smoke-test with a real microphone and speakers.
