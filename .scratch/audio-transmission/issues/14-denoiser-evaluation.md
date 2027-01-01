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
- [ ] Otherwise keep RNNoise Standard and DFN3 Enhanced unchanged.

## Notes

- Candidate sources, benchmark caveats, and latency/CPU tradeoffs:
  `../streaming-research/voice.md` gap 3.
- No code was changed for this finding; it requires listening tests and real
  recordings.
