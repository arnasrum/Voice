# Capture-side DSP: current stack vs 2025/2026 best practice

Research date: 2026-12-29. Scope: microphone capture path — device-rate conversion, AEC,
noise suppression, VAD/AGC/HPF, playback limiter. Sources are primary (WebRTC source/docs,
papers, official repos, crate metadata); repo paths are under `crates/client/src/audio/`.

## Implementation status (2027-01-01)

`53104ec` implemented the capture-side P1 additions identified here:

- **High-pass/DC blocker — implemented.** An 80 Hz high-pass filter in `crates/client/src/audio/processing.rs` runs before AEC/denoise.
- **Speech-gated AGC — implemented.** `SpeechAgc` runs after denoise with a conservative target/ceiling/noise gate and is exposed as the default-on `Automatic gain control` setting.
- **Codec runtime — implemented.** libopus 1.6.1 is bundled via `opus 0.4`/`opusic-sys 0.7.9` with `dred`/`osce`; decoders enable neural deep PLC and OSCE BWE, and loss-adaptive voice profiles enable DRED.
- **Playback drift — implemented.** See `transport.md`; ±2% linear interpolation was replaced by band-limited resampling.

Still open from this review: real speaker-to-mic hardware loopback QA on macOS/Linux, release CPU/RTF measurements (including DFN3's 30 vs 40 ms latency question and the added stereo loopback AEC load), and the AEC3 replacement decision if residual echo is audible. VAD remains RMS; upgrade only if it starts driving gain/gating/DTX.

**Follow-up (2027-01-01):** DFN3 is no longer the newest open denoiser — DPDFNet and GigaEdge Enhance are 2025/2026 candidates to benchmark against it, Chrome ships a proprietary neural residual-echo estimator, and LocalVQE is an open 16 kHz option; see [the 2027-01-01 follow-up](../streaming-research/voice.md) for sources and gates. Nothing was replaced here.

Sections 1–3 below are the original 2026-12-29 findings; the "Current recommendations" section is authoritative.

## 1. Executive verdict

**Good enough for normal voice calls, with one real hole.**

- **Noise suppression is at or above the open WebRTC baseline.** RNNoise Standard
  (`nnnoiseless` 0.5.2, BSD-3, 10 ms, 1-frame delay; `denoise.rs:131-136`) and DeepFilterNet3
  Enhanced (`deep-filter-rt` 0.2.1, 30 ms declared; `denoise.rs:12-13, 89-100`). Open
  WebRTC's NS is still classical spectral/Wiener at 6/12/18/21 dB (`ns/ns_config.h`); DFN3
  was the newest official model at review time (v0.5.6, 2023-08-31; open alternatives are
  evaluated in the 2027-01-01 follow-up).
- **AEC is the weak link — a validation problem before an algorithm problem.** Scalar NLMS
  (`aec.rs:6-13, 19-51`) covers ~43 ms after a cached 0–0.5 s delay and passes simulated
  tests, but has no real speaker-to-mic validation or release CPU benchmark (issue 12).
  WebRTC AEC3 is multi-band, forces HPF, has residual-echo suppression, reverb modeling,
  transparent mode, and since 2025 an optional neural residual-echo hook (TFLite model
  supplied by the embedder; **no weights in OSS WebRTC**). Speakerphone is where users hear
  the difference.
- **Missing AGC and HPF are the next material gaps.** RFC 7874 recommends AGC to active
  speech −19 dBm0 ±6 dB; there is no AGC or HPF in `crates/client/src/audio/`. Quiet/loud
  mics sound inconsistent and DC/rumble leaks into AEC, NS, encoder. Both are small additions.
- **VAD is an RMS detector** (threshold 0.02, 15-frame hangover; `audio.rs:780-806`). Fine
  for the speaking dot, not for AGC/gating/DTX. WebRTC VAD (GMM), Silero v6.3 (MIT, ONNX),
  and TEN VAD exist; adding ONNX just for a UI dot would be vanity.
- **Resampler and limiter are not gaps.** The 64-tap Blackman-Harris windowed-sinc resampler
  with 512 subphases and exact rational phase (`pcm.rs:151-173, 274-300`) has 2× the taps and
  16× the phase resolution of WebRTC's `SincResampler` (32 taps, 32 offsets). Playback drift
  linear interpolation (`playback.rs:509-518`) is fine for ppm clock drift.
- **Bleeding edge:** hybrid linear AEC + neural post-filter, plus neural NS and VAD.
  Research systems (DeepVQE, ULCNet, EchoFree 2025) are not drop-in (no permissive production
  weights in Rust); ICASSP 2023 AEC entrants were judged at 20 ms algorithmic+buffering
  latency. Not justified yet.

## 2. Findings per component

### AEC

Current (`aec.rs`): single-band scalar NLMS, 2048 taps at 48 kHz = **42.7 ms** tail
(`:19-20`); coarse+fine cross-correlation delay search 0–0.5 s, cached with ±12-sample
tracking and 25-frame reacquire (`:22-39, 192, 264`); double-talk handling from prediction
coherence + residual-reference correlation (`:42-51, 308, 659-689`); conservative single-band
residual suppressor (slow-close 0.0008 / fast-reopen 0.004, floor 0.25). Limits are documented
in code (`:9-13`): delay >0.5 s, tail >~40 ms handled only by the suppressor, no hardware or
release-CPU validation.

Reference:

- **WebRTC AEC3** (`modules/audio_processing/aec3/`): 10 ms frames, 64-sample blocks, 3 bands
  at 48 kHz (`aec3_common.h`); refined FIR 13 blocks = **52 ms**
  (`api/audio/echo_canceller3_config.h:92-100`); matched-filter delay estimator (default
  assumption 5 blocks = 20 ms; external estimator supported); residual-echo estimator and
  suppressor, reverb model, transparent mode, dominant-nearend detector. Enabling AEC forces
  HPF on (`audio_processing.h`, `enforce_high_pass_filtering = true`). BSD-3, SIMD C++.
- **Neural residual echo (2025):** `EchoCanceller3` accepts an injected
  `NeuralResidualEchoEstimator`; `neural_residual_echo_estimator/` runs a TFLite model that
  predicts R2/R2_unbounded residual echo spectra, injected through
  `BuiltinAudioProcessingBuilder::SetNeuralResidualEchoEstimator`. Loading requires an
  embedder-supplied `FlatBufferModel` (`api/audio/neural_residual_echo_estimator_creator.h`)
  — the hook is open, the model is not.
- **Neural AEC research:** hybrid linear+neural is the accepted direction. ICASSP 2023 AEC
  Challenge (arXiv:2309.12553) added a **20 ms algorithmic+buffering** track, >10,000 real
  devices, full-band AECMOS, and open datasets/eval (`github.com/microsoft/AEC-Challenge`).
  EchoFree (arXiv:2508.06271, ASRU 2025) reports 278K params / 30 MMACs on that blind test
  set; Align-ULCNet (arXiv:2410.13620, Fraunhofer IIS) targets low-complexity AENR; DeepVQE
  (Interspeech 2023) jointly does AEC+NS+dereverberation. No permissively licensed
  production-ready weights/Rust runtime found for any of these.

Verdict: NLMS + correlation delay is dated but defensible at 43 ms; AEC3's advantage is
multi-band adaptation, tracking, residual suppression, and real-device tuning. Fix HPF and
run hardware QA before replacing anything.

### Noise suppression

- **RNNoise** (arXiv:1709.08243): hybrid DSP + small RNN, 48 kHz, 10 ms frames, pitch filter;
  xiph/rnnoise v0.2 (code unchanged since 2022). Rust port `nnnoiseless` 0.5.2 (BSD-3).
  Repo: 1-frame delay (`denoise.rs:131-136`), crossfaded toggles, zero-lookahead Off
  (`denoise.rs:189, 208, 321-349`).
- **DeepFilterNet3** (arXiv:2305.08227): full-band 48 kHz, ERB gains + deep filtering, 20 ms
  windows / 10 ms hop, 2-frame lookahead. Paper states **40 ms** overall latency;
  `deep-filter-rt` reports `delay()` = 1440 samples = **30 ms** (“overlap of STFT windows
  plus lookahead frames”), which the repo asserts (`denoise.rs:12-13, 93`). Papers report RTF
  0.19 (DFN3) and 0.04 (DFN2) on a notebook i5; repo release RTF is unmeasured. Latest
  official release v0.5.6 (2023-08-31); a 2026 follow-up (arXiv:2608.20971) studies RIR
  training, no new model release. Code and weights dual MIT/Apache-2.0. Model warmed off the
  audio thread (`denoise.rs:16-67`).
- **WebRTC NS** (`modules/audio_processing/ns/`): classical noise estimator, speech
  probability, Wiener filter, 6/12/18/21 dB (default 12 dB); light and mature, weaker than
  DFN3 on non-stationary noise. No neural NS in OSS WebRTC.

### VAD, AGC, HPF

- **Current:** RMS threshold 0.02, 15-frame hangover (`audio.rs:780-806`); no AGC, no HPF.
- **VAD options:** WebRTC standalone VAD (two-Gaussian GMM, 10/20/30 ms frames at 8–48 kHz,
  BSD-3, very cheap; `common_audio/vad/vad_core.c`; the small RNN VAD in `agc2/rnn_vad/` is
  internal to AGC2, not the standalone API). Silero VAD v6.3 (2026-11-23, MIT, ONNX,
  30 ms+ chunks, <1 ms/chunk per repo wiki, needs ONNX Runtime). TEN VAD (2025, 16 kHz,
  10/16 ms hop, ~2 MB, faster/claimed better than Silero) is Apache-2.0 **plus non-compete
  conditions** (may not deploy in a way competing with Agora) — legal risk here.
- **AGC2 (WebRTC, `modules/audio_processing/agc2/`):** input volume controller (clipping
  prediction, recommended device volume), adaptive digital gain (defaults 5 dB headroom,
  max 50 dB gain, 6 dB/s, −50 dBFS noise ceiling, ignores background speech), fixed gain,
  speech/noise level estimators, limiter, internal RNN VAD. Config documented in
  `api/audio/audio_processing.h:329-374`. Mature reference for “AGC done properly”.
- **HPF:** WebRTC uses three cascaded biquads per channel at 16/32/48 kHz
  (`high_pass_filter.cc`) and enforces it with AEC. RFC 7874 specifies a 300 Hz Butterworth
  reference for active-speech level and recommends AGC to −19 dBm0 ±6 dB. WebRTC transient
  suppression config exists but is deprecated (`audio_processing.h:215-218`).

### Resampling

- **Current capture:** windowed-sinc, 64 taps (32 half-taps), 512 subphases, 0.9× Nyquist
  cutoff, Blackman-Harris window, exact rational phase, click-free fade (`pcm.rs:151-173,
  274-300`), device→48 kHz at `audio.rs:1392`; group delay ≈32 input samples (~0.7 ms).
- **WebRTC:** `SincResampler` = 32-tap kernel, 32 offsets, SIMD, delay = kernel/2 source
  samples (`common_audio/resampler/sinc_resampler.h`, `push_sinc_resampler.h`).
- **libsamplerate 0.2.2** (BSD-2): sinc family 97 dB worst-case SNR with 97 % (best), 90 %
  (medium), 80 % (fastest) bandwidth (`docs/api_misc.md`); simple API unsuitable for
  streaming, full/callback API required.
- **rubato 5.2.0** (MIT/Apache, pure Rust): synchronous FFT for fixed ratio, async sinc for
  drift, no allocations during processing (README). Best drop-in if replacement needed.
- **libsoxr** (LGPL-2.1, C): fast high-quality sinc/polyphase presets, variable-rate mode.
  LGPL contrasts with the current permissive stack.
- **Playback drift:** linear interpolation for speed 0.98–1.02 (`playback.rs:27-28, 405-435,
  509-518`); adequate for ppm clock drift (existing drift test uses continuous tone), not a
  general SRC at the ±2 % clamp.

### Limiter

- **Current:** zero-latency sample-peak limiter on mixed playback, threshold −1 dBFS,
  instantaneous attack, ~100 ms release, hard clamp, non-finite sanitization (`limiter.rs:1-50`).
- **Reference:** WebRTC AGC2 limiter splits 10 ms frames into 20 × 0.5 ms subframes and
  interpolates gain from a tuned curve (`agc2/limiter.cc`, `agc2_common.h`), plus fixed and
  adaptive digital gain and saturation protection. ITU-R BS.1770 / EBU R128 define true-peak
  and loudness, which a sample-peak limiter does not guarantee after Opus/interpolation.
Verdict: keep; only add sub-frame smoothing if listening tests show clipping distortion.

## 3. Comparison table

| Component / option | Maturity | Latency | CPU / RT fit | Integration & licensing risk | Recommendation |
|---|---|---|---|---|---|
| Current AEC (scalar NLMS, 43 ms, 0.5 s search) | Prototype: simulated tests only | 20 ms frame + 43 ms tail; cached delay | Cheap scalar; full search cached; unmeasured | In-repo | Keep pending **hardware QA**; add HPF |
| WebRTC AEC3 | Very high, real-device tuned | 10 ms frames, ~52 ms tail, matched-filter delay | SIMD C++; heavier but proven | BSD-3 C++; Rust via `webrtc-audio-processing` 2.1.0 (May 2026, PulseAudio APM wrapper) | **Benchmark** if QA shows echo leak |
| AEC3 + neural residual echo (2025) | Hook in WebRTC main; model external | AEC3 + TFLite inference | Needs TFLite + model CPU | API only; **no OSS model weights** | Watch; not turnkey |
| Neural AEC research (DeepVQE, ULCNet, EchoFree) | Research; challenge-evaluated at 20 ms; open data | 20 ms-class reported | EchoFree 278K params/30 MMACs; others heavier | No permissive production weights/Rust runtime found | Don't build now |
| RNNoise (`nnnoiseless` 0.5.2) | Stable, old (2017), widely used | 10 ms (1 frame here) | Very light | BSD-3 crate | Keep as Standard |
| DeepFilterNet3 (`deep-filter-rt` 0.2.1) | SOTA 2023; latest official release | 30 ms declared (paper: 40 ms — measure) | Neural, warmed off-thread; RTF 0.19 cited, unmeasured | Code+weights MIT/Apache; pure Rust tract | Keep as Enhanced; benchmark |
| WebRTC NS (classical) | Very high | 10 ms frames | Light | BSD-3 | Not needed; weaker than current options |
| WebRTC VAD (GMM) | Mature classic | 10/20/30 ms frames | Tiny | BSD-3 | Use if VAD drives logic |
| Silero VAD v6.3 | Very high, active | 30 ms chunks | <1 ms/chunk; ONNX runtime | MIT; runtime size | Best accuracy; overkill for UI dot |
| TEN VAD | New (2025), fast | 10/16 ms hop @16 kHz | ~2 MB, very light | Apache-2.0 **+ Agora non-compete** | Avoid pending legal review |
| Current resampler (64-tap, 512 phases) | Tested, exact phase | ~32 input samples | Table lookup; unmeasured in release | In-repo | Keep; don't rewrite |
| WebRTC Sinc / libsamplerate / rubato | Mature | 16 source samples (WebRTC) | Fine for voice | BSD-3 / BSD-2 / MIT-Apache | Reference bar; rubato if replacing |
| libsoxr | Mature, fast | Configurable | Very fast | **LGPL-2.1** | Not needed |
| Current limiter | Simple, works | Zero | Trivial | In-repo | Keep |
| WebRTC AGC2 (AGC + limiter) | Mature, full-featured | 10 ms frames, 0.5 ms subframes | Light–moderate | BSD-3 C++ / port concepts | Model new AGC on it |

## 4a. Original prioritized next steps (2026-12-29)

**Keep:** capture resampler, limiter, RNNoise Standard, DeepFilterNet3 Enhanced with warm-up
and crossfade, playback drift interpolation.

**P0 — measure before changing AEC:**
1. Hardware loopback QA (macOS + Linux): built-in speakers + mic, external speaker at
   several volumes, headset. Measure echo attenuation in far-end single talk (ERLE, dB),
   residual audibility, near-end loss in double talk (dB; P.808/AECMOS if available), delay
   lock time, behavior at 0.2–0.5 s delay and tails >40 ms, volume steps, toggling. Use the
   real mixed-playback reference (`audio.rs:715-760`).
2. Release CPU per 20 ms frame (p50/p99, separately and combined) for AEC, RNNoise, DFN3,
   capture resampler, limiter on Apple Silicon + x86_64; verify DFN3 true latency
   (impulse/noise test) against the 30 vs 40 ms discrepancy.
3. Add a high-pass/DC blocker (2nd-order ~80 Hz or WebRTC's 3-biquad cascade) before
   AEC/denoise. Cheap, low risk; improves rumble, echo, and NS.

**P1 — material user wins:**
4. Add small speech-gated AGC after denoise: adaptive/fixed digital gain with noise ceiling
   and the existing limiter, targeting ≈ −19 dBm0 active speech ±6 dB (RFC 7874). Keep a
   toggle and mic-test feedback; port the AGC2 concept, not the C++ subsystem.
5. Based on P0, keep custom AEC if speakerphone residual is acceptable, or benchmark
   `webrtc-audio-processing` AEC3/NS/AGC2 as an opt-in echo-cancellation backend. If
   upgrading locally, the gaps are multi-band/partitioned adaptation, longer tail
   (100+ ms), and residual-echo suppression — not a neural model.
6. Only if VAD drives gain/gating/DTX: use WebRTC VAD (tiny, BSD) or Silero v6.3 (MIT, ONNX).
   Avoid TEN VAD due to license conditions.

**P2 — deliberately skip:** rewriting the resampler (already above WebRTC's sinc resolution
and comparable to libsamplerate's 97 dB mode), replacing the limiter, adopting research
neural AEC without weights, adding ONNX for a UI dot, and WebRTC's neural residual-echo hook
until a model is distributable.

## 4. Current recommendations (2026-12-30)

1. **Hardware QA (P0):** run the macOS + Linux speaker-to-mic loopback matrix in section 4, measuring ERLE, double-talk loss, lock time, 0.2–0.5 s delays, long tails, and volume steps.
2. **Release CPU/RTF benchmark (P0):** measure AEC, RNNoise, DFN3, capture resampler, and limiter p50/p99 per 20 ms frame on Apple Silicon and x86_64; verify DFN3's effective latency against the 30 vs 40 ms discrepancy.
3. **AEC decision (P1):** keep the custom AEC if hardware QA shows acceptable residual echo; otherwise benchmark `webrtc-audio-processing` AEC3 as an opt-in backend.
4. **Keep:** 80 Hz HPF, speech-gated AGC with limiter, 64-tap capture resampler, RNNoise Standard, DFN3 Enhanced with warm-up/crossfade, and the current limiter.
5. **VAD (P2):** upgrade to WebRTC VAD or Silero only if VAD begins driving gain/gating/DTX; avoid TEN VAD because of its license conditions.

## 5. Confidence and limitations

- High confidence (primary sources read 2026-12-29): WebRTC constants/structure, DeepFilterNet
  release/licensing, RNNoise/nnnoiseless status, resampler comparisons, RFC 7874.
- Medium: perceptual ranking of DFN3 vs RNNoise vs WebRTC NS on this app's noise (no listening
  tests were run; papers/test sets are not our audio).
- Unknown: real hardware performance of current AEC, release CPU/RTF of DFN3+AEC on target
  machines, and whether `webrtc-audio-processing` 2.1.0 exposes the 2025 neural REE hook.
  DeepFilterNet3 paper says 40 ms overall vs 30 ms in `deep-filter-rt`/repo; tests assert
  frame counts, not measured delay. No code changes, builds, tests, hardware, or release
  measurements were run (per assignment).

## 6. Sources (primary)

- WebRTC: [APM docs](https://webrtc.googlesource.com/src/+/refs/heads/main/modules/audio_processing/g3doc/audio_processing_module.md),
  [audio_processing.h](https://webrtc.googlesource.com/src/+/refs/heads/main/api/audio/audio_processing.h),
  [AEC3 + neural REE](https://webrtc.googlesource.com/src/+/refs/heads/main/modules/audio_processing/aec3/),
  [echo_canceller3_config.h](https://webrtc.googlesource.com/src/+/refs/heads/main/api/audio/echo_canceller3_config.h),
  `modules/audio_processing/{ns,agc2}/`, `high_pass_filter.cc`,
  `common_audio/vad/vad_core.c`, `common_audio/resampler/{sinc_resampler,push_sinc_resampler}.h`.
- [RFC 7874](https://www.rfc-editor.org/rfc/rfc7874.html);
  [RNNoise](https://arxiv.org/abs/1709.08243) ([code](https://github.com/xiph/rnnoise),
  [nnnoiseless](https://github.com/jneem/nnnoiseless)).
- DeepFilterNet: [2110.05588](https://arxiv.org/abs/2110.05588),
  [2205.05474](https://arxiv.org/abs/2205.05474), [2305.08227](https://arxiv.org/abs/2305.08227),
  [2608.20971](https://arxiv.org/abs/2608.20971),
  [releases](https://github.com/Rikorose/DeepFilterNet/releases),
  [deep-filter-rt delay()](https://docs.rs/deep-filter-rt/0.2.1/deep_filter_rt/tract/struct.DfTract.html).
- AEC research: [ICASSP 2023 Challenge](https://arxiv.org/abs/2309.12553),
  [microsoft/AEC-Challenge](https://github.com/microsoft/AEC-Challenge),
  [DeepVQE](https://www.isca-archive.org/interspeech_2023/ristea23_interspeech.pdf),
  [Align-ULCNet](https://arxiv.org/abs/2410.13620), [EchoFree](https://arxiv.org/abs/2508.06271).
- VAD: [Silero VAD](https://github.com/snakers4/silero-vad),
  [TEN VAD](https://github.com/TEN-framework/ten-vad); resamplers:
  [libsamplerate](https://github.com/libsndfile/libsamplerate),
  [rubato](https://github.com/HEnquist/rubato), [soxr](https://github.com/chirlu/soxr).
- [webrtc-audio-processing](https://github.com/tonarino/webrtc-audio-processing);
  repo `crates/client/src/audio/{aec,denoise,pcm,playback,limiter}.rs`, `audio.rs`,
  `.scratch/noise-suppression/spec.md`,
  `.scratch/audio-transmission/issues/12-echo-cancellation-quality.md`, `docs/vision.md`.
