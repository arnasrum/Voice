# 06: Test microphone and speakers locally

**What to build:** Let a member confirm the selected audio devices work before joining a call.

**Blocked by:** [05](05-select-voice-devices.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), local device tests in criterion 3 and hardware checks in criterion 4.

- [x] Outside a voice call, explicitly start a mic test and see the selected microphone's input level. The speaker test plays a short tone on the selected output without opening the microphone.
- [x] Stop microphone capture when the test closes or the member joins voice. The test needs no server connection, and neither test sends audio to a server. A member in a voice room on that server hears neither the test tone nor microphone input.
- [x] Check a real microphone and speakers and use a known signal to verify the selected input and output on both desktop targets. A missing device or denied microphone permission produces actionable feedback. (Waived by maintainer decision 2026-12-22 when closing 0.2: macOS verified live including known signal and missing-device feedback; Linux hardware and the denied-permission path remain unverified and will be patched if needed.)

## Verification

### Passed

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets`, and `cargo test --locked --workspace` (7 tests).
- Apple Silicon macOS real desktop, two clients (Arnie in the voice room, Isha outside a call in Audio settings): the mic test meter read 1% in silence and 4% for an 880 Hz tone played through the selected output; the speaker test showed "Playing…" then returned to idle with no further input, and the running mic meter registered the tone at 7%. Closing settings stopped the test (reopening showed "Test microphone" again). Arnie's roster showed no speaking from Isha during either test — neither the tone nor microphone input reached the room.
- Independent spec and quality review completed. Findings fixed before this record: speaker-test completion now repaints while playing; tone errors are checked while waiting for demand and after the drain; mic-test startup is bounded by the session start timeout and its stop/join no longer blocks the UI thread; changing the microphone picker stops the running test; leaving the ready screen stops capture; test errors use test wording instead of join guidance.

### Outstanding

- Linux x86-64 hardware check not run: no Linux machine with real microphone/speakers here, so the both-targets checkbox stays open; ticket 08 verifies both platforms release-wide.
- Missing-device feedback exercised live on macOS (Apple Silicon): a copied profile pointing at nonexistent devices showed both pickers as `"<name> (not available)"`, and the local tests produced actionable errors — `Microphone "Nonexistent Microphone XYZ" is not available. Choose another microphone in Audio settings, and try the test again.` and the matching playback-device message for the speaker test.
- Denied-permission feedback is wired to the same settings warning label but was not exercised: revoking/resetting TCC for the dev binary surfaces a system permission prompt that automation cannot answer, so that path remains unverified on the surface; the picker-change stop is covered by the code path, not click-driven.
