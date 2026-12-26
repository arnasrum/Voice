# 08: Remove fixed lookahead when noise suppression is off

See the [spec](../spec.md).

**What to build:** `LiveSuppression` currently delays every microphone path by 3 frames (30 ms) so toggling models never skips or repeats samples. Make the Off path zero-lookahead. When suppression is enabled (or switches between models) from Off, use the existing warm-up/crossfade machinery plus a bounded time adjustment so the output stays intelligible and does not skip content; document the latency change on toggle. This supersedes the "switching modes or toggling suppression does not change outgoing latency" wording in the noise-suppression spec; confirm the tradeoff before implementation.

**Blocked by:** none.

**Status:** done

- [x] Suppression Off has zero algorithmic lookahead from capture to encoder (excluding the independent device-rate resampler group delay).
- [x] Enabling/switching suppression keeps audio intelligible, without repeated samples, hard clicks, or a silent gap; maximum added latency is documented.
- [x] Existing suppression quality, warm-up, comparison alignment, and profile migration behavior stay intact; tests cover Off latency and Off↔On/Standard↔Enhanced transitions.
- [x] Update the [noise-suppression spec](../../noise-suppression/spec.md) acceptance wording to match the new toggle-latency behavior.
- [x] `cargo fmt --all -- --check`, focused client audio tests, and workspace checks pass.

## Implementation notes

- `crates/client/src/audio/denoise.rs`: Off passes the current frame straight
  through (zero suppression lookahead; device resampling adds its fixed filter
  group delay independently). Entering suppression from Off fades from the live
  input to the shared three-frame aligned stream over one frame, then uses the
  existing 25-frame warm-up and one-frame crossfade; returning to Off fades from
  the delayed output to the live input over one frame. Maximum added outgoing
  latency while suppressed is 30 ms (three 10 ms frames).
