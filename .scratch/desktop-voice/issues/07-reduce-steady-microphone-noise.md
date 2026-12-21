# 07: Reduce steady microphone noise

**What to build:** An off-by-default Noise suppression setting that reduces steady noise such as fans and hum from the outgoing microphone audio, with a private local comparison.

**Blocked by:** [06](06-test-audio-devices-locally.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), criterion 5.

- [ ] Apply suppression on the client before encoding. Switching it on or off does not move the current call, change microphone mute, or interrupt incoming audio.
- [ ] In the local mic test, explicitly record a short sample and listen to the same sample with suppression off and on. Keep it only in memory, discard it on closing the test, and never send it to a server.
- [ ] On Apple Silicon macOS and x86-64 Linux, compare the same speech and fan-noise signal off and on. Verify noise during pauses falls, quiet speech remains intelligible, and a live call gains no noticeable delay. Toggle while muted and verify the microphone stays silent while playback continues.
- [ ] No nearby-voice removal, echo cancellation, or call recording.
