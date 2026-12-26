# 12: Improve echo cancellation residual quality

See the [spec](../spec.md).

**What to build:** The local `EchoCanceller` is a short scalar NLMS filter with a full 0.5 s delay search on every 20 ms frame and no residual echo suppression. Make it usable for speakerphone/room playback paths: cache/reacquire delay instead of searching the whole range every frame, track delay drift, cover a realistic room impulse tail or add residual echo suppression, keep double-talk from erasing near speech, and stay within the real-time frame budget alongside denoise. Keep using the actual playback reference; coordinate with ticket 02's limited output and ticket 07's thread split.

**Blocked by:** 07. Needs a hardware/headphone check on macOS and Linux.

**Status:** needs-triage

- [ ] During playback, echo is attenuated below an agreed residual threshold on simulated and real device loopback without noticeably damaging near speech or adding glitches.
- [ ] Delay acquisition/tracking and filter CPU fit the real-time frame budget with suppression on; no per-frame full-range search.
- [ ] Double-talk, speaker changes, volume changes, and deafen boundaries do not erase speech or destabilize the filter.
- [ ] Tests use realistic delayed/room-filtered echo and double-talk; document hardware/OS checks and limits.
