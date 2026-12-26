# 06: Make the jitter buffer adaptive with drift compensation

See the [spec](../spec.md).

**What to build:** Replace the fixed jitter-buffer constants in `crates/client/src/audio/playback.rs` with a per-source adaptive target delay based on observed arrival jitter (bounded low and high), keeping a short start-up delay for fresh streams. Use Opus FEC before PLC on gaps, preserve sequence ordering, and absorb sender/receiver clock drift by adjusting playout rate with bounded resampling/time-stretching instead of dropping to rebuffer on backlog. Keep resets for real discontinuities and long pauses. All emitted frames must remain 960 samples at 48 kHz; buffer state stays per stream and per member.

**Blocked by:** 01, 05.

**Status:** ready-for-agent

- [ ] Steady low-jitter streams play at the low-latency target; increasing jitter raises the target without audible gaps; decreasing jitter lowers it gradually.
- [ ] One-frame gaps use FEC when available; longer gaps use PLC then resync; late/duplicate/out-of-order packets never duplicate or reorder playout.
- [ ] Slow sender/receiver clock drift produces neither unbounded queue growth nor periodic decoder resets/rebuffer clicks.
- [ ] Tests simulate jitter, reorder, duplication, packet loss, and clock drift deterministically and assert frame count/continuity and reset behavior; `cargo fmt --all -- --check`, focused client audio tests, and workspace checks pass.
