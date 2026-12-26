# 09: Use a band-limited resampler for device rates

See the [spec](../spec.md).

**What to build:** Replace the linear-interpolation `Resampler` in `crates/client/src/audio/pcm.rs` with a band-limited polyphase/windowed-sinc resampler for capture and playback rate conversion (for example 44.1 kHz, 48 kHz, 96 kHz devices). Keep the existing streaming callback API and phase continuity; pass 48 kHz through untouched. Bound latency and CPU and handle stream reset on device/session restart. Screen-share audio capture also uses this resampler, so preserve its behavior.

**Blocked by:** none.

**Status:** done

- [x] Resampling 44.1 kHz and 96 kHz to/from 48 kHz passes signals in the voice band and rejects frequencies that would alias (measured stopband attenuation in tests), with output continuous across chunk boundaries and no phase drift.
- [x] 48 kHz input is a zero-cost pass-through; reset is click-free enough for stream reopens.
- [x] Tests cover standard device rates, sine frequency/amplitude, stopband alias rejection, chunk-boundary continuity, and reset.
- [x] `cargo fmt --all -- --check`, focused client audio tests, and workspace checks pass.

## Implementation notes

- `crates/client/src/audio/pcm.rs`: streaming windowed-sinc resampler (Blackman-Harris prototype, 32 half-taps, 512 subphases with linear table interpolation, per-output normalization, exact rational output phase, circular history, 64-output fade after reset). 48 kHz→48 kHz is a bit-exact immediate pass-through.
- Measured test attenuations for aliases/images: 15 kHz→18.9 kHz at 44.1→48 (~123 dB), 15 kHz→33 kHz at 48→96 (~133 dB), 40 kHz→8 kHz at 96→48 (~119 dB), 23.5 kHz→20.6 kHz at 48→44.1 (~110 dB); cutoff is 0.9× lower Nyquist. Tests cover standard/generic rates, amplitude/frequency, stopband rejection (>60 dB assertion), chunk boundaries, no drift, reset, and 48 kHz passthrough.
- Fixed filter lookahead is ~0.4–0.8 ms (no flush API); screen-audio framing tests still pass. `cargo fmt --all -- --check` clean.
