# 07: Split capture processing from playback feeding

See the [spec](../spec.md).

**What to build:** Stop running microphone capture DSP and playback feeding on the same 4 ms-polled worker in `crates/client/src/audio.rs`. Give playback its own always-ready feeder/mixer loop with a bounded output cushion, and move capture AEC/denoise/encode work so it cannot starve device output. Keep device stream ownership and drop/recreate-on-thread rules correct on all platforms. Widen/parameterize the output ring cushion and count underruns/overflows; under input overflow, drop oldest audio or conceal instead of resetting all processing state silently. Preserve deafen, mute, per-member gain, and speaking-indicator behavior.

**Blocked by:** none.

**Status:** done

- [x] A slow capture frame (AEC/denoise/encode or a stall) cannot delay playback sample delivery; output keeps feeding from its own loop with a bounded cushion and no unbounded latency growth.
- [x] Device open/close, mute/unmute, deafen, and session shutdown still happen on the owning thread without use-after-free or blocked shutdown.
- [x] Input overflow and output underrun are counted and handled without wiping unrelated filters/resampler state where possible.
- [x] Tests cover ring/demand behavior and overflow/underrun counters; focused client audio tests, manual loopback on macOS/Linux if available, and workspace checks pass.

## Implementation notes

- `crates/client/src/audio.rs`: the CPAL owner thread keeps stream creation/drop and capture open/close; a separate `voice-playback` thread owns `Mixer`, playback `Resampler`, and the `OutputFeeder`. The feeder polls every 2 ms, sends non-blocking mixed/silence reference frames to capture AEC over a bounded 16-frame channel (drops resync AEC), and writes silence when no member is audible. Playback and capture errors propagate through shared result/error state and both threads join on shutdown.
- `crates/client/src/audio/device.rs`: `Output::open` returns an owner-only `Output` plus `OutputFeeder`; the ring is 400 ms and the feeder targets one callback period plus a 20 ms cushion. Ring overflow/underrun counters remain on the output callback atomics and are published by the feeder.
- `crates/client/src/audio/pcm.rs`: the ring writer rejects new samples when full and counts overflow events without racing a live consumer. On input overflow, `Capture::send` discards the stale queued oldest backlog and keeps resampler/suppression/encoder state continuous instead of resetting DSP state silently. Output overflow/underrun counters remain on device callback atomics.
- Manual macOS/Linux loopback and device hotplug checks were not available in this environment; unit tests cover bounded cushion/demand, output underruns, ring overflow counters, and playback feeding without capture processing.
- Deafen now writes an explicit zero frame (not a stale mixed frame) and sends zero reference frames so AEC's timeline continues through silence; reference channel drops trigger AEC resync instead of ring drift.
