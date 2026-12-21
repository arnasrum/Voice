# 05: Select microphone and playback devices

**What to build:** One Audio Settings screen for choosing the microphone and playback device separately, or following the system default independently for either.

**Blocked by:** [02](02-build-desktop-layout.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), device choice and recovery in criterion 3.

- [x] Show the next-call device selections and, while in a call, which devices are in use. Choices are per installation, apply across its servers, and survive app restart. Explicit choices apply on the next join.
- [x] On each release target, select a non-default input and output, verify the normal call paths use them, restart, and verify those selections remain in effect. Exercise the system-default choice independently for input and output.
- [x] Unplug an explicitly selected device and exercise denied microphone permission. Explain which device or permission needs attention; never silently switch to another microphone or unmute. Let the member select a replacement and explicitly rejoin muted. Text remains usable.

## Verification

### Passed

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets`, and `cargo test --locked --workspace` (8 tests, including an audio-settings persistence roundtrip).
- Apple Silicon macOS real desktop: Audio settings enumerated real input/output devices with independent System default choices; a persisted non-default output selection (Steam Streaming Speakers) survived relaunch, applied on the next join, and the settings screen showed it under "In use now" alongside the system-default microphone.
- With a seeded unavailable microphone name, joining connected muted but unmuting ended the call with the strip naming the device and directing to Audio settings; no substitute microphone was opened, nothing auto-unmuted, and text remained usable.
- Independent spec and quality review completed. Findings fixed before this record: permission recovery guidance now applies to system-default mic failures too, the output-open timeout names the selected device, in-use labels mark unavailable named devices, device lists are cached while settings are open, corrupt settings surface a warning instead of silently resetting, and save failures are reported in the settings screen.

### Outstanding

- Selecting via the combo boxes was not click-driven on the surface (dropdown enumeration verified; selection verified via persisted file load and the roundtrip test).
- Denied microphone permission was not exercised (TCC cannot be toggled in this environment); mic open/start failures now include permission recovery guidance.
- Linux desktop surface not run for this ticket; ticket 08 verifies both platforms release-wide.
