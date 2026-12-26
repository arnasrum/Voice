# 06: Make the jitter buffer adaptive with drift compensation

See the [spec](../spec.md).

**What to build:** Replace the fixed jitter-buffer constants in `crates/client/src/audio/playback.rs` with a per-source adaptive target delay based on observed arrival jitter (bounded low and high), keeping a short start-up delay for fresh streams. Use Opus FEC before PLC on gaps, preserve sequence ordering, and absorb sender/receiver clock drift by adjusting playout rate with bounded resampling/time-stretching instead of dropping to rebuffer on backlog. Keep resets for real discontinuities and long pauses. All emitted frames must remain 960 samples at 48 kHz; buffer state stays per stream and per member.

**Blocked by:** 01, 05.

**Status:** done

- [x] Steady low-jitter streams play at the low-latency target; increasing jitter raises the target without audible gaps; decreasing jitter lowers it gradually.
- [x] One-frame gaps use FEC when available; longer gaps use PLC then resync; late/duplicate/out-of-order packets never duplicate or reorder playout.
- [x] Slow sender/receiver clock drift produces neither unbounded queue growth nor periodic decoder resets/rebuffer clicks.
- [x] Tests simulate jitter, reorder, duplication, packet loss, and clock drift deterministically and assert frame count/continuity and reset behavior; `cargo fmt --all -- --check`, focused client audio tests, and workspace checks pass.

## Implementation notes

- `crates/client/src/audio/playback.rs`: per-source arrival-jitter EWMA drives a bounded target delay (40-200 ms, 2 ms per-frame decay); startup still waits for 2 packets or 40 ms.
- Playback decodes packet order/fec/plc into a small PCM carry and emits exactly 960-sample frames. A queue-occupancy drift controller adjusts playback speed within ±2% (with warmup/deadband/smoothing) via linear interpolation, absorbing clock drift/resampling carry without packet drops. Empty-queue concealment tracks the first concealed sequence so a late real packet can resync; a high-water watermark survives rebuffers and rejects late duplicates even after pause/discontinuity resets, while forward sequence jumps advance the watermark to reject pre-jump stragglers.
- Pause/stale resets drop packets older than the 240 ms freshness window (retaining fresh packets received while output was paused), clear arrival/idle state so a silent source does not reset every pause interval, and long pauses after resampling now reset and resume correctly.
- Tests cover adaptive target rise/slow decay, reordered/duplicated packets, single-frame FEC recovery, multi-frame PLC/resync, long pauses after warmup, late duplicates after empty-queue concealment/pause/discontinuity reset, stale packets during pause, idle silence, and both slower/faster sender clocks over 900 frames asserting zero resets/PLC, bounded peak queue, engaged speed adjustment, and continuous non-silent output.

## Verification

- `cargo fmt --all -- --check` clean.
- `cargo test --locked -p voice-client --bin voice-client audio::playback` -> 27 passed (22 playback + 5 ticket-10 harness tests in the combined worktree).
- `cargo check --workspace --all-targets --locked` clean.
