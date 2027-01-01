# 14: Evaluate 2026 open denoisers against DeepFilterNet3

Status: ready-for-human
Blocked by: 13
Spec: [Voice audio transmission quality](../spec.md)

**What to build:** DeepFilterNet3 is no longer the newest open 48 kHz denoiser.
Benchmark DPDFNet2 48 kHz HR (Apache-2.0, causal, ONNX/TFLite) and GigaEdge
Enhance (MIT, 48 kHz FP32, ONNX/TFLite) against the shipped DFN3 path on the
existing fixture set plus real recorded calls (keyboard, fan, babble, quiet
speech, double-talk).

- [ ] Measure DNSMOS/P.808, PESQ/SI-SDR where references exist, AEC post-filter
  interaction, and blind listening preference against DFN3.
- [ ] Measure CPU/RTF p50/p99 on Apple Silicon and x86_64, ONNX/TFLite runtime
  packaging cost, and actual algorithmic delay.
- [ ] Adopt a replacement only if it is a clear perceptual win without violating
  the 30 ms lookahead spec (`.scratch/noise-suppression/spec.md`), or add it as
  a separate explicitly slower "maximum quality" mode decided by the user.
- [x] Otherwise keep RNNoise Standard and DFN3 Enhanced unchanged.

## Notes

- Candidate sources, benchmark caveats, and latency/CPU tradeoffs:
  `../streaming-research/voice.md` gap 3.
- No code was changed for this finding; it requires listening tests and real
  recordings.

## Baseline results (2027-01-01)

Measured with `scripts/audio-quality/run.sh`; committed numbers are in
`.scratch/audio-transmission/baseline/voice-quality-baseline.json` and
`report.md` (Apple M5, single thread, 48 kHz TTS + synthetic noise fixtures,
4.0 s segments, 0.48 s warm-up, 5 timing passes on 4.8 s fan audio).

- **Quality (6 conditions: clean, fan, keyboard, babble, quiet speech,
  double-talk):** DPDFNet2 48 kHz HR beats DFN3 on mean DNSMOS OVRL (+0.47),
  PESQ-WB (+0.72) and SI-SDR (+5.73 dB), but mean DNSMOS P.808 is only +0.045
  (below the proposed +0.05 clear-win rule) and its measured streaming delay
  is **40 ms** (1920 samples), exceeding the 30 ms lookahead spec by 10 ms.
  GigaEdge Enhance `quality48` is within the delay spec at 16 ms (768 samples)
  but is worse than DFN3 on mean DNSMOS P.808 (-0.37), OVRL (-0.55), PESQ-WB
  (-0.38) and SI-SDR (-1.24 dB), including clean-speech over-attenuation
  (clean PESQ 2.08 vs DFN3 3.87).
- **CPU/RTF and packaging (Apple Silicon, 1 thread):** DFN3 0.346 ms/frame
  p50, 0.374 p99, pass RTF 0.032 (existing tract/deep-filter-rt, 2.8 MB
  embedded weights); DPDFNet2 1.81 ms p50, 2.00 p99, RTF 0.182, 10.5 MB ONNX
  weights plus onnxruntime CPU wheel (~58.5 MB capi); GigaEdge quality48
  1.01 ms p50, 1.10 p99, RTF 0.063, 9.1 MB ONNX weights plus the same
  onnxruntime runtime. x86_64 RTF was not measured.
- **AEC post-filter interaction (synthetic echo + near speech, AECMOS 48 kHz):**
  double-talk AEC alone 1.73 echo / 4.15 deg; AEC+DFN3 4.07/4.37;
  AEC+DPDFNet2 4.40/4.40; AEC+GigaEdge 2.23/3.51. On far-only echo,
  AEC+DPDFNet2 2.14 echo_mos vs AEC+DFN3 2.11 (AEC alone 2.61); see report
  for DNSMOS/PESQ/SI-SDR variants.
- **Gate outcome:** Keep RNNoise Standard and DFN3 Enhanced unchanged for the
  30 ms path. DPDFNet2 is not eligible for that path (40 ms measured delay) and
  would need a user-decided explicit maximum-quality mode, blind listening on
  real calls, and x86_64 RTF measurement before adoption; GigaEdge quality48
  is rejected on quality despite meeting the delay budget.
- **Unverified:** blind listening preference was not run; no real recorded
  calls (keyboard/fan/babble/quiet/double-talk) were available; x86_64 and
  TFLite packaging were not measured; GigaEdge was run through a
  Python/onnxruntime reproduction of the C++ streaming reference, not the
  official C++ SDK. These leave the first three checkboxes open; box 4 is
  checked for the recommended unchanged default path.
