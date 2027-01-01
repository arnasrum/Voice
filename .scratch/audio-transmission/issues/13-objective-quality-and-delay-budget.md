# 13: Add objective voice quality and mouth-to-ear delay gates

Status: ready-for-agent
Blocked by: none
Spec: [Voice audio transmission quality](../spec.md)

**What to build:** Current audio tests assert bit-exactness, FEC/PLC counts,
mixing, and RMS, but not perceptual quality or total mouth-to-ear delay. Add an
offline benchmark (not in the audio thread or normal unit tests) scoring PLC,
AEC, and noise suppression, and a delay-budget report that sums capture lookahead,
encode, network, jitter buffer, decode, and device output.

- [ ] Score existing recorded/synthetic fixtures with PLCMOS v2 (FEC vs DRED vs
  PLC at 0/10/20/40% loss and bursts), AECMOS (residual echo), DNSMOS
  (P.835/P.808), and NISQA/SIGMOS where applicable; commit baseline numbers.
- [ ] Test/benchmark a per-stage mouth-to-ear delay breakdown (p50/p95) against
  ITU-T G.114 (150 ms transparent target, 400 ms planning limit) under the
  existing impairment profiles; report exceedance rather than failing high
  jitter fixtures outright.
- [ ] Gate future DSP/encoder/jitter-buffer changes on no perceptual regression
  beyond an agreed threshold and on the selected delay budget.
- [ ] Document the subjective anchor (P.800 DMOS / P.808 / P.835 MUSHRA) to run
  for large perceptual changes.

## Notes

- Rationale, model availability, and primary sources:
  `../streaming-research/voice.md` gap 2.
- Uses `speechmos`/existing Python tooling or an equivalent permissively
  licensed scorer; do not ship model inference in the realtime client.
