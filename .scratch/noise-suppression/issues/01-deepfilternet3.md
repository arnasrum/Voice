# 01: Add DeepFilterNet3 suppression mode

See the [spec](../spec.md).

**What to build:** Add an Enhanced suppression mode backed by the embedded
DeepFilterNet3 model (`deep-filter-rt`) while keeping the existing RNNoise mode
as Standard. Add a mode selector to Audio settings, persist it (old profiles
default to Standard), and make the local microphone comparison use the selected
mode.

**Blocked by:** none.

**Status:** ready-for-agent

- [x] Standard and Enhanced modes both run on the 48 kHz, 480-sample mono frame
      path, selected from a persisted `noise_suppression_model` setting.
- [x] Outgoing audio and the comparison path compensate model delay (3 frames)
      so toggles and mode switches stay sample-continuous and clips keep their
      length and alignment.
- [x] Model construction stays off the audio thread; live activation takes a
      background-built spare and warms it over 25 frames while the previous
      output continues.
- [x] Tests cover standard and enhanced steady/transient attenuation,
      quiet-speech preservation, toggle continuity, warmer activation, comparison
      alignment and length, and profile migration.
- [x] `cargo fmt`, the focused client tests, and workspace checks pass.

## Implementation notes

- `crates/client/src/audio/denoise.rs`: `Suppressor` wraps either RNNoise
  (`DenoiseState`) or DeepFilterNet3 (`deep-filter-rt`, built fresh because
  clones share mutable model buffers). Every path aligns to a shared 3-frame
  (`DELAY_FRAMES`) lookahead. A new model warms for 25 frames (`WARMUP_FRAMES`)
  while the previous output continues, then crossfades over one frame, so a
  live toggle neither constructs nor primes a model in one audio callback.
  `Warmer` builds a fresh Enhanced spare on `voice-denoise-warm`; no model is
  constructed on the audio thread.
- `no_denormals` flushes denormals around DeepFilterNet3 inference (required for
  long-session finiteness).
- `crates/client/src/audio.rs`: `NoiseSuppressionModel` (`Standard`/`Enhanced`)
  is persisted in `AudioSettings`; the audio thread reads a single packed
  `SuppressionMode` (`Off`/`Standard`/`Enhanced`) atomic.
- `crates/client/src/audio/local.rs`: `Comparison` takes an optional model,
  feeds through the model delay, and flushes with silence to preserve clip
  length and alignment.
- `crates/client/src/gpui_shell/settings.rs`: Audio settings keep the Noise
  suppression toggle and add a "Suppression model" row with Standard/Enhanced
  buttons; "Play with suppression" uses the selected model.

## Verification

- `cargo fmt --all -- --check` clean.
- `cargo check --workspace --all-targets --locked` clean.
- `cargo test --locked -p voice-client --bin voice-client`: 312 passed, 4
  ignored.
- `cargo test --release --locked -p voice-client --bin voice-client audio::`:
  19 passed. Apple Silicon release measurements of the embedded model:
  construction ~45-60 ms, processing p50 ~137 µs, p99 ~419 µs per 10 ms frame.
- Not verified: a live two-client call with real microphones or a hardware run
  on x86_64/Windows. The toggle and mode selector are covered by rendered UI
  tests; check real-time behavior on x86_64 before release.
