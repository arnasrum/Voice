# 09: Use a band-limited resampler for device rates

See the [spec](../spec.md).

**What to build:** Replace the linear-interpolation `Resampler` in `crates/client/src/audio/pcm.rs` with a band-limited polyphase/windowed-sinc resampler for capture and playback rate conversion (for example 44.1 kHz, 48 kHz, 96 kHz devices). Keep the existing streaming callback API and phase continuity; pass 48 kHz through untouched. Bound latency and CPU and handle stream reset on device/session restart. Screen-share audio capture also uses this resampler, so preserve its behavior.

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Resampling 44.1 kHz and 96 kHz to/from 48 kHz passes signals in the voice band and rejects frequencies that would alias (measured stopband attenuation in tests), with output continuous across chunk boundaries and no phase drift.
- [ ] 48 kHz input is a zero-cost pass-through; reset is click-free enough for stream reopens.
- [ ] Tests cover standard device rates, sine frequency/amplitude, stopband alias rejection, chunk-boundary continuity, and reset.
- [ ] `cargo fmt --all -- --check`, focused client audio tests, and workspace checks pass.
