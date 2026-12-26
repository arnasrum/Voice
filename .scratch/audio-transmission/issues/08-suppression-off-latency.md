# 08: Remove fixed lookahead when noise suppression is off

See the [spec](../spec.md).

**What to build:** `LiveSuppression` currently delays every microphone path by 3 frames (30 ms) so toggling models never skips or repeats samples. Make the Off path zero-lookahead. When suppression is enabled (or switches between models) from Off, use the existing warm-up/crossfade machinery plus a bounded time adjustment so the output stays intelligible and does not skip content; document the latency change on toggle. This supersedes the "switching modes or toggling suppression does not change outgoing latency" wording in the noise-suppression spec; confirm the tradeoff before implementation.

**Blocked by:** none.

**Status:** needs-triage

- [ ] Suppression Off has zero algorithmic lookahead from capture to encoder.
- [ ] Enabling/switching suppression keeps audio intelligible, without repeated samples, hard clicks, or a silent gap; maximum added latency is documented.
- [ ] Existing suppression quality, warm-up, comparison alignment, and profile migration behavior stay intact; tests cover Off latency and Off↔On/Standard↔Enhanced transitions.
- [ ] Update the [noise-suppression spec](../../noise-suppression/spec.md) acceptance wording to match the new toggle-latency behavior.
- [ ] `cargo fmt --all -- --check`, focused client audio tests, and workspace checks pass.
