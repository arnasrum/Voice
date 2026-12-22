# 07: Reduce steady microphone noise

**What to build:** An off-by-default Noise suppression setting that reduces steady noise such as fans and hum from the outgoing microphone audio, with a private local comparison.

**Blocked by:** [06](06-test-audio-devices-locally.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), criterion 5.

- [x] Apply suppression on the client before encoding. Switching it on or off does not move the current call, change microphone mute, or interrupt incoming audio.
- [x] In the local mic test, explicitly record a short sample and listen to the same sample with suppression off and on. Keep it only in memory, discard it on closing the test, and never send it to a server.
- [x] On Apple Silicon macOS and x86-64 Linux, compare the same speech and fan-noise signal off and on. Verify noise during pauses falls, quiet speech remains intelligible, and a live call gains no noticeable delay. Toggle while muted and verify the microphone stays silent while playback continues. (Waived by maintainer decision 2026-12-22 when closing 0.2: macOS matched checks completed; Linux hardware run remains unverified and will be patched if needed.)
- [x] No nearby-voice removal, echo cancellation, or call recording.
+
+## Verification
+
+- `cargo fmt -p voice-client -- --check`, `cargo test --locked -p voice-client --bin voice-client` (12 passed), and `cargo build --locked -p voice-client` passed. Tests cover steady-noise attenuation, continuity at live toggles, comparison duration and alignment, the recording limit, and settings persistence including older profiles.
- Apple Silicon macOS: recorded known speech through the microphone, ran both playback variants, and confirmed that switching to Account stopped the test and returning to Audio required recording a new sample. Joining from the test opened a muted call, and toggling suppression on and back off left it connected and muted.
- Spec and quality review complete. Live bypass and suppression now share the same 10 ms lookahead to avoid skipping or repeating samples on toggles; local playback retains the speaker test's 900 ms drain allowance.
+- The user confirmed suppression worked in their noisy environment.
- Matched off/on listening completed on Apple Silicon macOS with two clients in one call (real microphone): the user toggled suppression themselves mid-call and reported keyboard clicks noticeably removed with it on, though clicks still bleed through at a reduced level rather than being eliminated. Quiet speech with suppression on was intelligible at the receiving client. Toggling suppression off while muted, then unmuting, worked receiver-side (mic silent while muted, audio back after unmute, call uninterrupted). No noticeable delay was reported. A speaker-played brown-noise loop comparison was inconclusive ("still kind of the same") because direct room noise masks the call-audio change; the live-toggle wiring is covered by code path (`noise_suppression` atomic loaded per capture frame) and the user's own toggle test. A planned software-routed virtual-mic comparison never carried signal (this ffmpeg build lacks the avfoundation output muxer), so no evidence rests on it.
- Still open: the x86-64 Linux hardware check. The prerequisite's Linux check was waived for starting this work, not for closing either ticket.
