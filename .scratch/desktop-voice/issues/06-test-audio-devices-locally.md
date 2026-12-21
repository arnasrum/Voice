# 06: Test microphone and speakers locally

**What to build:** Let a member confirm the selected audio devices work before joining a call.

**Blocked by:** [05](05-select-voice-devices.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), local device tests in criterion 3 and hardware checks in criterion 4.

- [ ] Outside a voice call, explicitly start a mic test and see the selected microphone's input level. The speaker test plays a short tone on the selected output without opening the microphone.
- [ ] Stop microphone capture when the test closes or the member joins voice. The test needs no server connection, and neither test sends audio to a server. A member in a voice room on that server hears neither the test tone nor microphone input.
- [ ] Check a real microphone and speakers and use a known signal to verify the selected input and output on both desktop targets. A missing device or denied microphone permission produces actionable feedback.
