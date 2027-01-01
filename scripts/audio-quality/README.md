# Offline voice quality, denoiser and delay harness

Repeatable, offline measurement for audio-transmission tickets
[13](../../.scratch/audio-transmission/issues/13-objective-quality-and-delay-budget.md)
and [14](../../.scratch/audio-transmission/issues/14-denoiser-evaluation.md).
It never touches the realtime audio thread and never edits production code.

Committed baseline and generated report:
`.scratch/audio-transmission/baseline/voice-quality-baseline.json` and
`.scratch/audio-transmission/baseline/report.md`.

## Run

From a clean checkout with macOS `say`/Python 3 and `cargo` on `PATH`:

```sh
scripts/audio-quality/run.sh
```

`run.sh` sets everything up outside the repo:

- creates a temporary Python venv in `/tmp/voiceq/venv` and installs
  `speechmos`, `onnxruntime`, `librosa`, `soundfile`, `requests`, `pesq`,
  `scipy` (override `VOICEQ_TMP` to move it);
- compiles the throwaway Rust runners in `scripts/audio-quality/tools/` into
  `/tmp/voiceq/target/release` (they link the same `deep-filter-rt 0.2.1`,
  `opusic-sys 0.7.9`/libopus 1.6.x, and production NLMS AEC source used by the
  client, but no client crate is built or edited);
- downloads the two pinned 48 kHz ONNX weights into `/tmp/voiceq/models`
  (SHA-256 verified; URLs/revisions in `denoisers.py`):
  - DPDFNet2 48 kHz HR (`Ceva-IP/DPDFNet` rev `dd6818d0...`, 10.0 MB, Apache-2.0)
  - GigaEdge Enhance `quality48` (`ai-sage/GigaEdge-Enhance` rev `f1553bd1...`,
    8.7 MB, MIT);
- runs `harness.py`, writes the baseline JSON and Markdown report.
- NISQA v2 and SIGMOS need a separate PyTorch venv; run once after the main
  harness (reuses the temp tools/models under `${VOICEQ_TMP:-/tmp/voiceq}`):
  ```sh
  scripts/audio-quality/nisqa_sigmos.sh
  ```
  It scores the same 24 denoiser outputs with NISQA v2 (`nisqa==2.0.post2`,
  torch 2.2.1) and Microsoft SIGMOS (ONNX), downloading pinned SHA-256-verified
  weights into `/tmp/voiceq/nisqa/models` (NISQA `nisqa.tar` is CC BY-NC-SA 4.0
  non-commercial weights, code MIT; SIGMOS is MIT). Writes
  `.scratch/audio-transmission/baseline/nisqa-sigmos-baseline.json` (~30 s
  scoring after the one-time venv/model setup).

Requires network on the first run (pip + Hugging Face weights). Re-runs are
offline once cached. A quick smoke/short timing run:

```sh
scripts/audio-quality/run.sh --repeats 2 --work-dir /tmp/voiceq/work-test
```

To gate a change against the committed baseline:

```sh
scripts/audio-quality/run.sh --compare .scratch/audio-transmission/baseline/voice-quality-baseline.json
```

Compare mode writes `voice-quality-current.json` / `report-current.md` under
`--work-dir` (the committed baseline is not overwritten) and exits non-zero on
a metric regression beyond the thresholds in the baseline JSON. High-jitter
G.114 exceedance is informational; only the LAN p95 budget, p95 regression and
metric regressions fail.

## What it measures

1. **Deterministic speech fixtures + noise conditions** (`fixtures/`)
   - Three committed 48 kHz mono 16-bit macOS `say` clips (`clean_a/b/c.wav`,
     total ~1.2 MB), trimmed to 4.0 s in the harness:
     - `clean_a.wav`: `say -v Samantha -r 190 "The quick brown fox ..."`
     - `clean_b.wav`: `say -v Daniel -r 190 "Please confirm ..."`
     - `clean_c.wav`: `say -v Karen -r 190 "We should check ..."`
   - The WAVs were created with `say -o file.aiff ...` and
     `ffmpeg -ar 48000 -ac 1 -sample_fmt s16`; regenerate with the same commands
     if the fixtures ever need replacing (the committed files are authoritative).
   - Noise conditions are synthesized deterministically with fixed seeds:
     `clean`, `fan` (low-passed noise + 60/120 Hz hum, 5 dB SNR), `keyboard`
     (1.2–5 kHz decaying click bursts + room floor, 12 dB SNR), `babble`
     (shifted/reversed `clean_b`/`clean_c` mix, 5 dB SNR), `quiet_speech`
     (speech at ~-30 dBFS peak with fan at 5 dB SNR), `double_talk` (near
     `clean_a` + 300 ms delayed -4 dB `clean_b` + fan at 8 dB SNR).
   - No real recorded calls are in the repo; add real recordings to this matrix
     before a large denoiser/encoder decision (ticket 14 gate).

2. **Denoisers on all conditions** — input (no denoiser), DeepFilterNet3
   (`deep-filter-rt 0.2.1` `DfTract::default()`, matching the Enhanced path),
   DPDFNet2 48 kHz HR, and GigaEdge Enhance `quality48`.
   - Non-intrusive: DNSMOS P.835 (`ovrl`/`sig`/`bak`) and P.808 from
     `speechmos` at 16 kHz.
   - Intrusive where clean references exist: PESQ-WB (16 kHz) and SI-SDR (48 kHz)
     after compensating the measured algorithmic delay.
   - Warm-up: 0.48 s of the same condition is prepended to each 4 s segment and
     discarded, so models start in steady state. Models' delays are measured
     by cross-correlation on clean speech and cross-checked against structural
     values (`DfTract::delay() == 1440` samples = 30 ms; DPDFNet2 streaming
     offset 40 ms; GigaEdge quality48 16 ms).
    - CPU/RTF: 5 timed passes over 4.8 s of `fan` audio on one thread, reporting
      per-frame p50/p95/p99 ms and per-pass RTF p50/p99 for the full wrapper
      (STFT/ISTFT + model). ONNX session-only time is reported separately.
    - NISQA v2 and SIGMOS P.804 scores on the same 24 outputs are produced by
      the separate `nisqa_sigmos.sh` script and committed in
      `nisqa-sigmos-baseline.json` (see the baseline report for means).

3. **Real Opus roundtrip + loss** — `opus_loss` binary uses libopus 1.6.x
   via `opusic-sys` with the production encoder controls and the exact
   `playback.rs` decode order: LBRR FEC when the next packet carries it, then
   DRED from the following packet, then libopus neural PLC (decoder complexity
   7, OSCE BWE 1). Loss masks are deterministic: clean (0%), seeded random
   10/20/40%, 3-frame bursts every 20 packets (15%), 5-frame bursts every 25
   packets (20%).
   - Modes: `plc` (32 kbps, FEC/DRED off), `fec` (32 kbps, 10% hint, LBRR FEC
     on — production default), `dred10` (24 kbps, 25% hint, DRED 10 frames —
     production protected), `dred5` (22 kbps, 40% hint, DRED 5 frames —
     production emergency).
   - Metrics per run: PLCMOS v2 (seeded fixed rater embedding), DNSMOS P.808,
     PESQ-WB and SI-SDR after a measured codec-lag alignment, plus recovery
     counts from the tool.

4. **AECMOS** — the production NLMS `EchoCanceller` from
   `crates/client/src/audio/aec.rs` is compiled into the throwaway `aec`
   runner and evaluated on two synthetic scenarios: far-end-only echo
   (`clean_b` through a 48 ms delay + sparse early reflections over 30 ms, talk type `st`) and
   double-talk (echo + near `clean_a`, talk type `dt`). Variants are `no_aec`,
   `aec`, and `aec+{dfn3,dpdfnet2,gigaedge}` to measure post-AEC denoiser
   interaction. AECMOS 48 kHz is used with the matching talk type.

5. **Mouth-to-ear delay budget** — `delay_budget.py` replays the exact
   deterministic arrival model from `crates/protocol/src/impairment.rs` and the
   jitter-buffer target/startup/drift-staging logic from
   `crates/client/src/audio/playback.rs` (constants are asserted against the
   source at runtime). Profiles cover the existing harness configurations
   (`lan_baseline`, `wan_latency_80`, `jitter_reorder_duplicates`,
   `loss_single`, `loss_burst`, `bandwidth_cap`) plus two derived stress
   profiles (`stress_jitter_40ms`, `stress_latency_250_jitter_40ms`).
   - Stages: capture device buffer (assumed 10 ms), resampler group delay
     (0 ms at 48 kHz, ~0.5 ms otherwise), capture frame assembly (20 ms), DSP
     lookahead (0 ms off / 30 ms enabled per ticket 08), measured Opus encode
     lookahead (6.5 ms), simulated network + jitter buffer (`p50/p95` per
     packet over 500 frames), output feeder cushion 20 ms + callback period
     10 ms + assumed hardware/DAC 10 ms.
   - Hardware/device output latency cannot be measured statically; those
     assumptions are explicit in the JSON and report. Exceedance of ITU-T
     G.114's 150 ms transparent target / 400 ms planning limit is reported
     per profile and never fails a high-jitter case.

## Gate thresholds and subjective anchor

Proposed regression thresholds live in the baseline JSON `thresholds`:
PLCMOS/DNSMOS/AECMOS drop > 0.15, PESQ-WB drop > 0.10, SI-SDR drop > 0.5 dB,
baseline LAN p95 > 150 ms, p95 regression > 5 ms. A denoiser replacement is
adopted only with a clear perceptual win and ≤ 30 ms algorithmic lookahead
(ticket 14/spec); otherwise RNNoise Standard and DFN3 Enhanced stay unchanged.

For large perceptual changes (codec/denoiser/jitter-buffer rework), run the
subjective anchor before shipping: ITU-T P.800 DMOS or P.808 crowdsourced MOS
for conversational quality, ITU-T P.835 for noise suppression
(SIG/BAK/OVRL), and MUSHRA for codec/denoiser comparisons, on real recorded
calls covering keyboard, fan, babble, quiet speech and double-talk.

## Limits

- Fixtures are macOS TTS + synthetic noise, not real microphones/rooms.
- x86_64 CPU/RTF and real hardware loopback latency are unmeasured natively on
  this Apple Silicon host; the delay budget states its device assumptions. The
  Docker `--platform linux/amd64` image runs under QEMU TCG on this host (no
  native x86_64): the Rust `dfn3` build timed out at 20 min compiling `tract`
  and the ONNX timing run was cancelled with no result after 3m40s.
- NISQA weights are CC BY-NC-SA 4.0 (non-commercial, offline evaluation only);
  SIGMOS is MIT. Both score TTS/synthetic fixtures, not real calls.
- GigaEdge `quality48` runs through a Python/onnxruntime reproduction of the
  C++ streaming reference (periodic Hann 32 ms window / 16 ms hop, complex
  mask decompression, recurrent state tensors), not the official C++ SDK.
- NISQA/SIGMOS are run by the separate `nisqa_sigmos.sh` script, not inside
  `harness.py`.
- PLCMOS is stochastic in `speechmos`; the harness seeds numpy before each call
  and reports one fixed-seed value. DNSMOS evaluates 16 kHz downsampled 9.01 s
  windows (short clips are repeated by `speechmos`).
