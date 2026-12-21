# 05: Select microphone and playback devices

**What to build:** One Audio Settings screen for choosing the microphone and playback device separately, or following the system default independently for either.

**Blocked by:** [02](02-build-desktop-layout.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), device choice and recovery in criterion 3.

- [ ] Show the next-call device selections and, while in a call, which devices are in use. Choices are per installation, apply across its servers, and survive app restart. Explicit choices apply on the next join.
- [ ] On each release target, select a non-default input and output, verify the normal call paths use them, restart, and verify those selections remain in effect. Exercise the system-default choice independently for input and output.
- [ ] Unplug an explicitly selected device and exercise denied microphone permission. Explain which device or permission needs attention; never silently switch to another microphone or unmute. Let the member select a replacement and explicitly rejoin muted. Text remains usable.
