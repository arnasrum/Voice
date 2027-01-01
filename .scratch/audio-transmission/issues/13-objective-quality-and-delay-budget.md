# 13: Add objective voice quality and mouth-to-ear delay gates

Status: ready-for-human
Blocked by: none
Spec: [Voice audio transmission quality](../spec.md)

**What to build:** Current audio tests assert bit-exactness, FEC/PLC counts,
mixing, and RMS, but not perceptual quality or total mouth-to-ear delay. Add an
offline benchmark (not in the audio thread or normal unit tests) scoring PLC,
AEC, and noise suppression, and a delay-budget report that sums capture lookahead,
encode, network, jitter buffer, decode, and device output.

- [x] Score existing recorded/synthetic fixtures with PLCMOS v2 (FEC vs DRED vs
  PLC at 0/10/20/40% loss and bursts), AECMOS (residual echo), DNSMOS
  (P.835/P.808), and NISQA/SIGMOS where applicable; commit baseline numbers.
  (Done on the committed TTS/synthetic fixtures + 24 denoiser outputs; real
  recorded calls remain the human-only gap.)
- [x] Test/benchmark a per-stage mouth-to-ear delay breakdown (p50/p95) against
  ITU-T G.114 (150 ms transparent target, 400 ms planning limit) under the
  existing impairment profiles; report exceedance rather than failing high
  jitter fixtures outright.
- [ ] Gate future DSP/encoder/jitter-buffer changes on no perceptual regression
  beyond an agreed threshold and on the selected delay budget. (Harness
  `--compare` implements the proposed thresholds and was checked against the
  baseline; CI wiring and human agreement of thresholds are still pending.)
- [x] Document the subjective anchor (P.800 DMOS / P.808 / P.835 MUSHRA) to run
  for large perceptual changes.

## Notes

- Rationale, model availability, and primary sources:
  `../streaming-research/voice.md` gap 2.
- Uses `speechmos`/existing Python tooling or an equivalent permissively
  licensed scorer; do not ship model inference in the realtime client.

## Baseline results (2027-01-01)

Harness: `scripts/audio-quality/run.sh` (temp venv + temp Rust tools + pinned
ONNX weights outside the repo; fixtures in `scripts/audio-quality/fixtures/`).
Baseline committed to `.scratch/audio-transmission/baseline/voice-quality-baseline.json`
and `report.md`. Scored 3 committed TTS fixtures + 6 deterministic noise
conditions, 24 Opus loss runs (200 packets each, 764 lost), 10 AECMOS runs, and
8 delay profiles x 500 frames on Apple M5 / macOS 27.3.1 / Python 3.9 /
onnxruntime 1.19.2 / libopus 1.6.x.

- **PLCMOS v2 / loss (post-fix, 4.0 s `clean_a.wav`):** PLC drops to 3.07 at
  random 40% loss; production-default FEC keeps PLCMOS 4.80/4.78/4.67 at
  10/20/40% random loss and 4.66/4.29 on 3/5-frame bursts; DRED10 (24 kbps)
  scores 4.78/4.46/4.55 on random 10/20/40% and 4.75/4.67 on bursts; DRED5
  (22 kbps) 4.79/4.42/4.23 and 4.63/4.50. Full tables in the report.
- **DRED parse-window finding before/after:** before the production fix,
  `playback.rs` passed `max_samples=offset` (960 at gap=1) to
  `opus_dred_parse`; libopus 1.6.x returned 720 available samples (<960), so
  isolated single-frame losses fell back to PLC (`dred10` random_10 had 0/20
  DRED recoveries, 20 PLC; probe with `max_samples=48000` returned 4560 and
  recovered 3/3 isolated losses). `playback.rs` now parses
  `104*FRAME_SAMPLES` and has a single-frame DRED regression test added with the fix; the committed post-fix baseline mirrors that and shows
  DRED10 recovering 19/20 isolated random_10 losses (34/37 at 20%, 62/64 at
  40%, 30/30 burst3, 33/40 burst5).
- **AECMOS (synthetic 48 ms echo + sparse reflections over 30 ms):**
  far-only no-AEC echo 1.21 -> AEC 2.61 (17.0 dB echo reduction); double-talk
  no-AEC echo/deg 1.46/4.38 -> AEC 1.73/4.15; AEC+DFN3 4.07/4.37;
  AEC+DPDFNet2 4.40/4.40; AEC+GigaEdge quality48 2.23/3.51. DNSMOS/PESQ/SI-SDR
  rows are in the report.
- **NISQA v2 / SIGMOS P.804 (24 denoiser outputs, same alignment/warm-up as
  the harness; separate temp venv):** NISQA v2 (`nisqa==2.0.post2`, torch
  2.2.1, Python 3.9.6 arm64) means over the 6 conditions: none 1.775, DFN3
  3.494, DPDFNet2 4.271, GigaEdge 2.427 (NISQA overall MOS). SIGMOS (MIT
  Microsoft SIG-Challenge ONNX) mean OVRL: none 2.041, DFN3 2.971, DPDFNet2
  3.100, GigaEdge 2.054. Full 24 per-condition rows and all NISQA/SIGMOS
  dimensions are in `nisqa-sigmos-baseline.json`; means agree with the
  DNSMOS/PESQ/SI-SDR ranking (DPDFNet2 > DFN3 > GigaEdge). Reproduce with
  `scripts/audio-quality/run.sh` then `scripts/audio-quality/nisqa_sigmos.sh`
  (weights pinned + SHA-256 verified outside the repo). NISQA model weights are
  CC BY-NC-SA 4.0 (non-commercial), so offline reference only; SIGMOS is MIT.
- **Mouth-to-ear delay budget (p50/p95, suppression enabled = +30 ms DFN3
  lookahead):** LAN baseline 146.5 ms p95 (116.5 ms suppression off) — within
  G.114's 150 ms transparent target; WAN 80 ms 206.5 ms; jitter/reorder/dup
  206.5 ms (network p95 46.6, jitter buffer p95 83.6); bandwidth cap 166.5 ms;
  stress 40 ms jitter 246.5 ms; stress 250 ms latency + 40 ms jitter 486.5 ms
  (exceeds the 400 ms planning limit). Exceedance is reported, not failed.
  Assumptions stated in JSON/report: capture device buffer 10 ms, resampler
  0 ms at 48 kHz, capture frame assembly 20 ms, Opus lookahead 6.5 ms
  (measured), output feeder cushion 20 ms + callback 10 ms + hardware/DAC
  10 ms. Device/hardware latency is not measured statically.
- **Regression gate:** `harness.py --compare <baseline.json>` enforces proposed
  thresholds (PLCMOS/DNSMOS/AECMOS drop > 0.15, PESQ-WB > 0.10, SI-SDR > 0.5 dB,
  baseline LAN p95 > 150 ms, p95 regression > 5 ms) and leaves high-jitter
  G.114 exceedance informational. Compare logic was checked against the
  baseline (0 violations) and a mutated metric (captured 3 violations);
  CI wiring and human agreement of thresholds are still pending.
- **Unverified / not done:** fixtures are TTS/synthetic, not real recorded
  calls; hardware loopback latency and real-call blind listening/subjective
  anchor remain human-only; no native x86_64 host was available (Docker
  `--platform linux/amd64` runs under QEMU TCG here: Rust `dfn3` build timed
  out at 20 min compiling `tract`, ONNX timing run produced no result after
  3m40s and was cancelled, so no x86_64 numbers are claimed); CI wiring/agreed
  gate thresholds remain pending.
- **Subjective anchor documentation:** README and baseline report specify
  ITU-T P.800 DMOS / P.808 / P.835 (SIG/BAK/OVRL) / MUSHRA on real recorded
  calls for large perceptual changes.
- **Verification run:** `scripts/audio-quality/run.sh --repeats 5` end-to-end
  (also checked via clean temp venv/target/model download with `--repeats 1`);
  baseline written by that run. Harness does not modify production audio code.
