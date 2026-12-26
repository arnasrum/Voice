# 12: Improve echo cancellation residual quality

See the [spec](../spec.md).

**What to build:** The local `EchoCanceller` is a short scalar NLMS filter with a full 0.5 s delay search on every 20 ms frame and no residual echo suppression. Make it usable for speakerphone/room playback paths: cache/reacquire delay instead of searching the whole range every frame, track delay drift, cover a realistic room impulse tail or add residual echo suppression, keep double-talk from erasing near speech, and stay within the real-time frame budget alongside denoise. Keep using the actual playback reference; coordinate with ticket 02's limited output and ticket 07's thread split.

**Blocked by:** 07. Needs a hardware/headphone check on macOS and Linux.

**Status:** ready-for-human

- [ ] During playback, echo is attenuated below an agreed residual threshold on simulated and real device loopback without noticeably damaging near speech or adding glitches. (Simulated room-filtered echo tests pass; real speaker-to-microphone macOS/Linux loopback check remains.)
- [ ] Delay acquisition/tracking and filter CPU fit the real-time frame budget with suppression on; no per-frame full-range search. (Cached/periodic search is verified by tests; release CPU benchmarking remains.)
- [x] Double-talk, speaker changes, volume changes, and deafen boundaries do not erase speech or destabilize the filter.
- [x] Tests use realistic delayed/room-filtered echo and double-talk; document hardware/OS checks and limits.

## Implementation notes

- `crates/client/src/audio/aec.rs`: cached delay acquisition (full coarse+fine search only on first lock, periodic every 25 frames, or suspect/edge with bounded cooldown; fixed duplicate first-frame search), local ±12-sample tracking, 2048-tap scalar NLMS (~43 ms early room tail after delay), double-talk detection from prediction coherence plus residual-reference correlation (slowing adaptation and backing off single-band suppression up to 12 dB), and conservative slow-close/fast-reopen residual suppression. Non-finite inputs/taps/windows are sanitized or reset.
- `crates/client/src/audio.rs`: playback thread sends the pre-device mixed frame, including silence, as AEC reference over a bounded non-blocking channel; drops trigger AEC resync; capture thread pushes references and runs AEC before denoise/encode. Deafen/muted states suspend AEC and discard stale references.
- Deterministic tests cover multi-tap room echo including a late ~40 ms reflection (<10%/<15% residual), loud-speech and echo-dominant double-talk preservation, 2-sample/frame delay drift, abrupt volume/gain and delay changes, same-delay speaker change, silence/suspend/reuse, and NaN/Inf. Full searches are bounded and counted.
- Hardware/speaker-to-mic loopback verification on macOS and Linux was not performed here (no hardware session); delays >0.5 s and room tail beyond ~40 ms are not modeled by the filter. Release CPU profiling was not run.
