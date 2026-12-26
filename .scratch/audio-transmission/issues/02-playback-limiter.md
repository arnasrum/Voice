# 02: Limit playback peaks before device output

See the [spec](../spec.md).

**What to build:** Add a small peak limiter on the voice worker's playback path after `Mixer::mix` and before the echo-cancellation reference, resampler, and device output. Mixed PCM is linear and can exceed full scale when several members speak or boosted gains stack; the current hard clamp in `audio/device.rs` clips. Keep `Mixer::mix` linear so per-member mixing and its exact-sum tests stay intact. The limiter should be transparent below a threshold near -1 dBFS, guarantee output stays within full scale, apply gain changes smoothly enough to avoid clicks, and reset to unity when playback is deafened or silent long enough to release. Use the limited output as the AEC reference so it matches what is played.

**Blocked by:** none.

**Status:** done

- [x] Audio below the threshold passes through unchanged; peaks above it stay within full scale (no hard clipping) for a single member or summed/boosted members.
- [x] Gain reduction/recovery does not add latency, NaN/denormals, or discontinuities at frame boundaries; deafened playback and silence return the limiter to unity.
- [x] Unit tests cover transparent low-level audio, stacked/boosted peaks, bounded output, release/reset, and silence.
- [x] Existing playback mixer/gain tests remain unchanged and pass; `cargo fmt --all -- --check`, focused client audio tests, and workspace checks pass.

## Implementation notes

- `crates/client/src/audio/limiter.rs`: zero-latency per-sample limiter with instant attack at the -1 dBFS threshold, exponential release toward 1.0, f32-progress snap to exact unity, and non-finite sample silencing.
- `crates/client/src/audio/playback.rs`: `Mixer::with_limiter()` enables the limiter for the voice worker so mixed playback is limited before the AEC reference, resampler, and device output; `Mixer::mix` resets it when no source is audible and `Mixer::reset_limiter` is called on deafen. Existing `Mixer::default()` remains linear for exact-mix tests.
- `crates/client/src/audio/playback.rs` tests render two boosted members through the limited mixer and verify the result is finite and bounded.

## Verification

- Independent review found release stalling on sustained above-threshold audio, f32 release never reaching exact unity, non-finite sample handling, and missing stacked/silence/non-finite tests; all were fixed.
- `cargo fmt --all -- --check` clean.
- `cargo test --locked -p voice-client --bin voice-client audio::`: 33 passed, 307 filtered out.
- `cargo check --workspace --all-targets --locked` clean.
