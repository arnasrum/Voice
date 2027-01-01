# Voice objective quality and delay baseline

Generated 2027-01-01T18:01:01+00:00 by `scripts/audio-quality/run.sh`.

## Environment and sample counts

- Host: macOS-27.3.1-arm64-arm-64bit / Apple M5 / 27.3.1
- Python 3.9.6, numpy 2.0.2, scipy 1.13.1, onnxruntime 1.19.2, librosa 0.11.0, speechmos 0.0.1.1, pesq 0.0.4
- Rust toolchain: rustc 1.101.0 (4fe83d837 2026-12-22) (Homebrew)
- Fixtures: 3 TTS WAVs (1.25 MB) + 6 deterministic noise conditions and 2 AEC scenarios generated at run time (seed 20270101)
- Denoiser sample counts: 6 conditions x 4 variants (input/DFN3/DPDFNet2/GigaEdge) = 24 scored outputs (192000 samples each); CPU timing 5 passes x 480 10 ms frames on 4.8 s fan audio
- Opus loss sample counts: 24 runs x 200 packets = 4800 packet slots, 764 lost packets, 1 fixture
- AEC sample counts: 2 scenarios x 5 variants = 10 AECMOS scores (192000 samples each)
- Delay profiles: 8 profiles x 500 frames (500 frames / 10 s each)

## Denoiser quality on deterministic fixtures

Columns: DNSMOS P.808 | DNSMOS P.835 (OVRL / SIG / BAK) | PESQ-WB | SI-SDR dB.
Intrusive metrics are computed against the unscaled clean reference after compensating each model's measured algorithmic delay; warm-up prefix is 0.48 s.

| Condition | Model | P.808 | OVRL / SIG / BAK | PESQ-WB | SI-SDR dB |
|---|---|---:|---|---:|---:|
| clean | none | 3.769 | 3.101 / 3.497 / 3.848 | 4.644 | 60.00 |
| clean | dfn3 | 3.828 | 3.071 / 3.480 / 3.818 | 3.870 | 32.70 |
| clean | dpdfnet2 | 3.791 | 3.071 / 3.484 / 3.825 | 4.565 | 33.42 |
| clean | gigaedge | 3.457 | 2.069 / 2.391 / 3.613 | 2.078 | 12.51 |
| fan | none | 2.280 | 1.909 / 3.256 / 1.819 | 1.078 | 4.94 |
| fan | dfn3 | 3.531 | 2.737 / 3.139 / 3.736 | 2.237 | 11.38 |
| fan | dpdfnet2 | 3.483 | 2.917 / 3.420 / 3.668 | 2.258 | 11.81 |
| fan | gigaedge | 3.071 | 2.038 / 2.615 / 3.109 | 1.761 | 9.19 |
| keyboard | none | 2.747 | 2.214 / 3.324 / 2.186 | 1.128 | 12.01 |
| keyboard | dfn3 | 3.251 | 1.553 / 2.929 / 1.689 | 1.550 | 3.67 |
| keyboard | dpdfnet2 | 3.509 | 2.990 / 3.502 / 3.669 | 3.886 | 24.35 |
| keyboard | gigaedge | 3.039 | 1.745 / 2.533 / 2.445 | 1.574 | 12.09 |
| babble | none | 3.009 | 1.691 / 2.590 / 2.178 | 1.076 | 5.09 |
| babble | dfn3 | 3.608 | 2.400 / 2.896 / 3.400 | 1.647 | 5.15 |
| babble | dpdfnet2 | 3.668 | 3.018 / 3.469 / 3.757 | 1.966 | 11.32 |
| babble | gigaedge | 3.292 | 1.690 / 2.479 / 2.557 | 1.378 | 8.74 |
| quiet_speech | none | 2.278 | 1.927 / 2.472 / 2.339 | 1.079 | 4.97 |
| quiet_speech | dfn3 | 3.334 | 2.381 / 2.754 / 3.890 | 1.444 | 4.50 |
| quiet_speech | dpdfnet2 | 3.386 | 2.757 / 3.144 / 3.925 | 2.361 | 11.57 |
| quiet_speech | gigaedge | 3.001 | 2.197 / 2.647 / 3.786 | 1.738 | 8.85 |
| double_talk | none | 2.517 | 1.635 / 3.080 / 1.554 | 1.044 | 4.14 |
| double_talk | dfn3 | 3.508 | 2.669 / 3.030 / 3.695 | 1.324 | 10.00 |
| double_talk | dpdfnet2 | 3.492 | 2.859 / 3.404 / 3.602 | 1.351 | 9.33 |
| double_talk | gigaedge | 2.974 | 1.780 / 2.235 / 3.101 | 1.278 | 8.56 |

### Denoiser delay, CPU and packaging

RTF = wall time / audio duration on one thread; p99 over per-frame and per-pass samples.

| Model | Delay (measured / structural) | Frame ms p50/p99 | Pass RTF p50/p99 | Weights / runtime size |
|---|---|---|---|---|
| dfn3 | 30.00 ms measured (1440 samples); window 960 / hop 480 samples | 0.346 / 0.374 | 0.0318 / 0.0320 | 2.8 MB weights; tract embedded in deep-filter-rt 0.2.1; tool binary 40.8 MB (includes Rust runtime) |
| dpdfnet2 | 40.00 ms measured (1920 samples); window 960 / hop 480 samples | 1.812 / 1.998 | 0.1818 / 0.1829 | 10.5 MB weights; onnxruntime 1.19.2 CPU wheel (capi 58.5 MB) |
| gigaedge | 16.00 ms measured (768 samples); window 1536 / hop 768 samples | 1.012 / 1.099 | 0.0634 / 0.0636 | 9.1 MB weights; onnxruntime 1.19.2 CPU wheel (capi 58.5 MB) |

Delay gate (30 ms lookahead spec): DeepFilterNet3 30 ms; DPDFNet2 48 kHz HR 40.0 ms (exceeds spec); GigaEdge quality48 16.0 ms (within spec).

### NISQA v2 and SIGMOS P.804 denoiser scores

Measured separately with `scripts/audio-quality/nisqa_sigmos.sh` on the same 24 aligned outputs (same 0.48 s warm-up and measured-delay trim as the harness) on the same host: Apple M5 / macOS 27.3.1 / Python 3.9.6 / torch 2.2.1 / nisqa 2.0.post2 / onnxruntime 1.19.2 / numpy 1.26.4 / librosa 0.10.1. Weights are SHA-256 verified: NISQA `nisqa.tar` v2.0 multidimensional (`7ec4cf93...`, code MIT, weights CC BY-NC-SA 4.0 non-commercial, offline reference only) and Microsoft SIG-Challenge SIGMOS ONNX (`f939dcc1...`, MIT, direct port of the 48 kHz reference STFT: 960 window / 480 hop, 1 thread). Full 24-row output is in `nisqa-sigmos-baseline.json`; means over the 6 conditions:

| Model | NISQA MOS | NISQA Noi / Dis / Col / Loud | SIGMOS OVRL | SIGMOS SIG / NOISE / COL / DISC / LOUD / REVERB |
|---|---:|---|---:|---|
| none | 1.775 | 2.09 / 3.19 / 2.32 / 2.39 | 2.041 | 2.72 / 2.48 / 3.11 / 3.69 / 2.49 / 3.71 |
| dfn3 | 3.494 | 3.55 / 3.67 / 3.57 / 3.63 | 2.971 | 3.71 / 3.98 / 3.68 / 3.97 / 3.34 / 4.15 |
| dpdfnet2 | 4.271 | 3.84 / 4.24 / 3.89 / 4.09 | 3.100 | 3.85 / 4.36 / 3.71 / 4.26 / 3.14 / 4.05 |
| gigaedge | 2.427 | 2.78 / 3.32 / 3.20 / 3.25 | 2.054 | 2.45 / 3.27 / 2.97 / 2.97 / 3.31 / 3.62 |

DPDFNet2 beats DFN3 on mean NISQA MOS (+0.777) and SIGMOS OVRL (+0.128, with higher SIG/NOISE/DISC but lower LOUD/REVERB); GigaEdge is worse than DFN3 on both mean NISQA (-1.067) and SIGMOS OVRL (-0.917). These agree with the DNSMOS/PESQ/SI-SDR ranking, so the 30 ms-path gate outcome is unchanged. Notes: NISQA's weights are non-commercial and SIGMOS is MIT; both score TTS/synthetic fixtures (no real calls/blind listening).

Per-condition NISQA MOS and SIGMOS OVRL:

| Condition | none | dfn3 | dpdfnet2 | gigaedge |
|---|---|---|---|---|
| clean | 4.839 / 3.110 | 4.848 / 3.094 | 4.862 / 3.209 | 3.853 / 2.593 |
| fan | 0.651 / 1.564 | 3.491 / 3.046 | 3.516 / 2.763 | 2.123 / 1.663 |
| keyboard | 1.796 / 1.806 | 2.165 / 2.713 | 4.894 / 3.487 | 1.942 / 2.164 |
| babble | 2.038 / 2.107 | 4.056 / 3.193 | 5.005 / 3.014 | 2.955 / 2.522 |
| quiet_speech | 0.621 / 2.495 | 2.758 / 2.772 | 2.829 / 2.999 | 1.515 / 1.718 |
| double_talk | 0.708 / 1.165 | 3.646 / 3.011 | 4.519 / 3.125 | 2.173 / 1.666 |

## Opus packet loss: PLC vs FEC vs DRED

Real libopus 1.6.x roundtrip on `clean_a.wav` (4.0 s, 200 x 20 ms packets) with deterministic seeded loss masks; decoder order is FEC -> DRED -> neural PLC (complexity 7, OSCE BWE), mirroring `playback.rs`. PLCMOS v2 uses a fixed rater seed.

| Pattern | Mode | Bitrate | Lost | FEC rec | DRED rec | PLC | PLCMOS | P.808 | PESQ-WB | SI-SDR dB |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| clean | plc | 32000 | 0 | 0 | 0 | 0 | 4.801 | 3.928 | 4.327 | 10.74 |
| random_10 | plc | 32000 | 20 | 0 | 0 | 20 | 4.766 | 3.913 | 1.818 | 5.93 |
| random_20 | plc | 32000 | 37 | 0 | 0 | 37 | 4.320 | 3.776 | 1.674 | 5.33 |
| random_40 | plc | 32000 | 64 | 0 | 0 | 64 | 3.067 | 3.601 | 1.187 | 1.63 |
| burst3_every20 | plc | 32000 | 30 | 0 | 0 | 30 | 4.569 | 3.831 | 1.365 | 4.53 |
| burst5_every25 | plc | 32000 | 40 | 0 | 0 | 40 | 4.293 | 3.727 | 1.211 | 1.43 |
| clean | fec | 32000 | 0 | 0 | 0 | 0 | 4.802 | 3.899 | 4.305 | 10.63 |
| random_10 | fec | 32000 | 20 | 20 | 0 | 0 | 4.801 | 3.882 | 4.172 | 10.43 |
| random_20 | fec | 32000 | 37 | 29 | 0 | 8 | 4.775 | 3.819 | 2.885 | 8.44 |
| random_40 | fec | 32000 | 64 | 40 | 0 | 24 | 4.672 | 3.808 | 1.660 | 4.57 |
| burst3_every20 | fec | 32000 | 30 | 10 | 0 | 20 | 4.656 | 3.820 | 1.723 | 6.12 |
| burst5_every25 | fec | 32000 | 40 | 7 | 0 | 33 | 4.285 | 3.514 | 1.249 | 1.96 |
| clean | dred10 | 24000 | 0 | 0 | 0 | 0 | 4.793 | 3.932 | 4.049 | 10.60 |
| random_10 | dred10 | 24000 | 20 | 0 | 19 | 1 | 4.781 | 3.885 | 2.573 | 5.81 |
| random_20 | dred10 | 24000 | 37 | 0 | 34 | 3 | 4.455 | 3.799 | 2.189 | 3.64 |
| random_40 | dred10 | 24000 | 64 | 0 | 62 | 2 | 4.550 | 3.715 | 1.939 | 0.86 |
| burst3_every20 | dred10 | 24000 | 30 | 0 | 30 | 0 | 4.745 | 3.897 | 2.730 | 5.20 |
| burst5_every25 | dred10 | 24000 | 40 | 0 | 33 | 7 | 4.672 | 3.836 | 1.800 | 1.32 |
| clean | dred5 | 22000 | 0 | 0 | 0 | 0 | 4.808 | 3.854 | 3.989 | 10.20 |
| random_10 | dred5 | 22000 | 20 | 0 | 18 | 2 | 4.788 | 3.858 | 2.540 | 5.67 |
| random_20 | dred5 | 22000 | 37 | 0 | 34 | 3 | 4.418 | 3.785 | 2.142 | 3.37 |
| random_40 | dred5 | 22000 | 64 | 0 | 53 | 11 | 4.231 | 3.651 | 1.593 | 1.03 |
| burst3_every20 | dred5 | 22000 | 30 | 0 | 20 | 10 | 4.627 | 3.816 | 1.827 | 4.63 |
| burst5_every25 | dred5 | 22000 | 40 | 0 | 15 | 25 | 4.497 | 3.670 | 1.268 | 0.19 |

DRED parse-window fix: before the fix, `playback.rs` passed `max_samples=offset` (960 at gap=1) to `opus_dred_parse`; libopus 1.6.x reported 720 available samples (<960), so isolated gaps fell back to PLC (dred10 random_10: 0/20 DRED recoveries; a max_samples=48000 probe reported 4560 and recovered 3/3 isolated losses). Current `playback.rs` parses the full 104-frame DRED window (104*FRAME_SAMPLES) and has a single-frame DRED regression test added with the fix; the tool mirrors it and the rows above are post-fix.

## AEC residual echo and post-filter interaction

Production NLMS AEC (`crates/client/src/audio/aec.rs`) runs offline on deterministic far-end clean_b echo (48 ms delay, sparse early reflections over 30 ms) with and without near-end clean_a; AECMOS is evaluated on the 48 kHz model with the matching talk type.

| Scenario | Variant | AECMOS echo | AECMOS deg | P.808 | PESQ-WB | SI-SDR dB | Echo reduction dB |
|---|---|---:|---:|---:|---:|---:|---:|
| far_only | no_aec | 1.214 | 5.000 | 3.527 | n/a | n/a | 0.00 |
| far_only | aec | 2.613 | 5.000 | 2.646 | n/a | n/a | 17.01 |
| far_only | aec+dfn3 | 2.106 | 5.000 | 3.358 | n/a | n/a | 24.43 |
| far_only | aec+dpdfnet2 | 2.136 | 5.000 | 2.807 | n/a | n/a | 22.12 |
| far_only | aec+gigaedge | 2.597 | 5.000 | 2.773 | n/a | n/a | 20.07 |
| double_talk | no_aec | 1.463 | 4.379 | 3.272 | 1.129 | 8.83 | 0.00 |
| double_talk | aec | 1.732 | 4.151 | 3.046 | 1.126 | 8.24 | 0.34 |
| double_talk | aec+dfn3 | 4.066 | 4.374 | 3.631 | 1.570 | 6.52 | 3.25 |
| double_talk | aec+dpdfnet2 | 4.403 | 4.402 | 3.708 | 1.907 | 12.40 | 1.21 |
| double_talk | aec+gigaedge | 2.229 | 3.511 | 3.119 | 1.376 | 8.93 | 3.37 |

## Mouth-to-ear delay budget

Assumptions (device buffers cannot be measured statically): capture device buffer 10 ms, capture frame assembly 20 ms, Opus encode lookahead 6.5 ms (measured), output feeder cushion 20 ms + callback period 10 ms + hardware/DAC 10 ms. Suppression lookahead is 0 ms off / 30 ms enabled (DFN3 shared three-frame alignment).

| Profile | Network p50/p95 | Jitter buffer p50/p95 | Total p50/p95 (off) | Total p50/p95 (enabled) | G.114 150 ms | G.114 400 ms |
|---|---:|---:|---:|---:|---|---|
| lan_baseline | 12.0 / 12.0 | 28.0 / 28.0 | 116.5 / 116.5 | 146.5 / 146.5 | ok | ok |
| wan_latency_80 | 80.0 / 80.0 | 20.0 / 20.0 | 176.5 / 176.5 | 206.5 / 206.5 | EXCEEDS | ok |
| jitter_reorder_duplicates | 21.9 / 46.6 | 73.4 / 83.6 | 176.5 / 176.5 | 206.5 / 206.5 | EXCEEDS | ok |
| loss_single | 12.0 / 12.0 | 28.0 / 28.0 | 116.5 / 116.5 | 146.5 / 146.5 | ok | ok |
| loss_burst | 12.0 / 12.0 | 28.0 / 28.0 | 116.5 / 116.5 | 146.5 / 146.5 | ok | ok |
| bandwidth_cap | 28.2 / 28.2 | 31.8 / 31.8 | 136.5 / 136.5 | 166.5 / 166.5 | EXCEEDS | ok |
| stress_jitter_40ms | 38.6 / 58.0 | 90.0 / 117.2 | 216.5 / 216.5 | 246.5 / 246.5 | EXCEEDS | ok |
| stress_latency_250_jitter_40ms | 268.6 / 288.0 | 91.9 / 121.3 | 436.5 / 456.5 | 466.5 / 486.5 | EXCEEDS | EXCEEDS |

Exceedance is reported rather than failed for high-jitter profiles. The LAN baseline p95 is the gated budget; jitter buffer delay is the dominant variable stage as profile latency/jitter rises.

## Gate evaluation and subjective anchor

Thresholds proposed in the baseline JSON: PLCMOS/DNSMOS/AECMOS regression > 0.15, PESQ-WB > 0.10, SI-SDR > 0.5 dB, baseline LAN p95 > 150 ms, p95 regression > 5 ms. `harness.py --compare <baseline.json>` enforces them; high-jitter G.114 exceedance is informational.

| Candidate | Mean DNSMOS P.808 (Δ vs DFN3) | Mean DNSMOS OVRL (Δ) | Mean PESQ-WB (Δ) | Mean SI-SDR (Δ) | Algorithmic delay | Gate |
|---|---:|---:|---:|---:|---:|---|
| dpdfnet2 | 3.555 (+0.045) | 2.935 (+0.467) | 2.731 (+0.719) | 16.97 (+5.73) | 40.0 ms | reject for 30 ms path (delay exceeds spec); optional maximum-quality mode only |
| gigaedge | 3.139 (-0.371) | 1.920 (-0.549) | 1.635 (-0.377) | 9.99 (-1.24) | 16.0 ms | reject (no clear perceptual win over DFN3) |

Subjective anchor for large perceptual changes (not run by this automated harness): ITU-T P.800 DMOS or P.808 crowdsourced MOS for overall conversational quality, P.835 for noise suppression (SIG/BAK/OVRL), and MUSHRA for codec/denoiser comparisons. Run on real recorded calls (keyboard, fan, babble, quiet speech, double-talk) before adopting a replacement denoiser or after a large DSP/encoder change; PESQ/SI-SDR/PLCMOS are fixtures-only proxies for live traffic.

## Limitations

- Fixtures are macOS `say` TTS and deterministic synthetic noise, not real recorded calls; TTS spectral characteristics differ from live microphones.
- x86_64 CPU/RTF and device loopback latency were not measured natively on this Apple Silicon host. Docker `--platform linux/amd64` here runs x86_64 under QEMU TCG (confirmed by `lscpu` Vendor Apple and jemalloc QEMU warnings): the temp Rust `dfn3` runner build hit a 20 min timeout while compiling `tract` crates (no binary produced), and the DPDFNet2/GigaEdge ONNX timing run produced no result after 3m40s and was cancelled; no x86_64 RTF numbers are claimed.
- GigaEdge `quality48` was run through a Python/onnxruntime reproduction of the C++ streaming reference (periodic Hann 32 ms window / 16 ms hop, complex mask decompression, state tensors); it was not linked against the official C++ SDK. ONNX Runtime CPU build overhead is included in wrapper frame timing and reported separately for session.run when available.
- PLCMOS rater embeddings are stochastic in speechmos; this baseline seeds numpy before each call and reports one fixed-seed score. DNSMOS uses 16 kHz downsampled 9.01 s windows.
- NISQA v2 and SIGMOS were run by the separate `nisqa_sigmos.sh` script (NISQA weights are CC BY-NC-SA 4.0 non-commercial; SIGMOS is MIT) on the same TTS/synthetic fixtures, not real calls; AECMOS final judgement still needs real recordings and blind listening where large changes are proposed.

## Files

- `scripts/audio-quality/run.sh` — setup (temp venv + temp Rust tools + pinned ONNX weights) and run
- `scripts/audio-quality/harness.py` — metrics, fixtures, comparison gate
- `scripts/audio-quality/denoisers.py` — ONNX streaming wrappers and pinned weight downloads
- `scripts/audio-quality/nisqa_sigmos.sh` / `nisqa_sigmos.py` — separate temp-venv NISQA v2 + SIGMOS P.804 scoring over the 24 denoiser outputs
- `scripts/audio-quality/delay_budget.py` — impairment/playback model and stage assumptions
- `scripts/audio-quality/tools/` — temp-compiled `dfn3`, `opus_loss`, `aec` runners
- `scripts/audio-quality/fixtures/` — committed TTS speech fixtures
- `.scratch/audio-transmission/baseline/voice-quality-baseline.json` — machine-readable baseline
- `.scratch/audio-transmission/baseline/nisqa-sigmos-baseline.json` — NISQA v2 / SIGMOS scores for all 24 denoiser outputs

