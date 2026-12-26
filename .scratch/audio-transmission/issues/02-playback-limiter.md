# 02: Limit playback peaks before device output

See the [spec](../spec.md).

**What to build:** Add a small peak limiter on the voice worker's playback path after `Mixer::mix` and before the echo-cancellation reference, resampler, and device output. Mixed PCM is linear and can exceed full scale when several members speak or boosted gains stack; the current hard clamp in `audio/device.rs` clips. Keep `Mixer::mix` linear so per-member mixing and its exact-sum tests stay intact. The limiter should be transparent below a threshold near -1 dBFS, guarantee output stays within full scale, apply gain changes smoothly enough to avoid clicks, and reset to unity when playback is deafened or silent long enough to release. Use the limited output as the AEC reference so it matches what is played.

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Audio below the threshold passes through unchanged; peaks above it stay within full scale (no hard clipping) for a single member or summed/boosted members.
- [ ] Gain reduction/recovery does not add latency, NaN/denormals, or discontinuities at frame boundaries; deafened playback and silence return the limiter to unity.
- [ ] Unit tests cover transparent low-level audio, stacked/boosted peaks, bounded output, release/reset, and silence.
- [ ] Existing playback mixer/gain tests remain unchanged and pass; `cargo fmt --all -- --check`, focused client audio tests, and workspace checks pass.
