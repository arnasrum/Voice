# 07: Split capture processing from playback feeding

See the [spec](../spec.md).

**What to build:** Stop running microphone capture DSP and playback feeding on the same 4 ms-polled worker in `crates/client/src/audio.rs`. Give playback its own always-ready feeder/mixer loop with a bounded output cushion, and move capture AEC/denoise/encode work so it cannot starve device output. Keep device stream ownership and drop/recreate-on-thread rules correct on all platforms. Widen/parameterize the output ring cushion and count underruns/overflows; under input overflow, drop oldest audio or conceal instead of resetting all processing state silently. Preserve deafen, mute, per-member gain, and speaking-indicator behavior.

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] A slow capture frame (AEC/denoise/encode or a stall) cannot delay playback sample delivery; output keeps feeding from its own loop with a bounded cushion and no unbounded latency growth.
- [ ] Device open/close, mute/unmute, deafen, and session shutdown still happen on the owning thread without use-after-free or blocked shutdown.
- [ ] Input overflow and output underrun are counted and handled without wiping unrelated filters/resampler state where possible.
- [ ] Tests cover ring/demand behavior and overflow/underrun counters; focused client audio tests, manual loopback on macOS/Linux if available, and workspace checks pass.
