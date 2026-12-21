# 04: Show who is speaking

**What to build:** Show when a participant is speaking in their own voice room, independently of which text conversation the viewer is reading.

**Blocked by:** [03](03-show-room-participants-and-mute.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), speaking activity in criterion 2 and known-signal checks in criterion 4.

- [ ] Feed a known signal through the normal audio input. Only the correct participant in the correct room and server shows speaking; silence clears the indicator without a manual refresh. The indicator represents voice activity, not proof another participant heard it.
- [ ] Muting clears speaking without interrupting incoming audio. Leaving, switching rooms, disconnecting, archiving, and membership removal do not leave a stale speaking indicator in the old room.
- [ ] Verify that another server never receives the indicator and that members can still read it without joining voice on the selected server. Use a state distinguishable without color alone.
