# 13: Evaluate VP9, AV1, hardware encoders, and SVC/simulcast for screen video

Status: ready-for-human
Blocked by: 12
Spec: [Screen sharing](../spec.md)

**Decision ticket:** Keep VP8 as the default until the quality/CPU harness from
ticket 12 exists. Then measure whether moving screen video to VP9 (RFC 9628,
screen tuning, optional L1T3/L3T3 SVC), AV1 (SVT-AV1 RTC screen tools, dav1d),
or hardware H.264/HEVC encoding is worth the CPU, packaging, and licensing cost.
Simulcast/SVC per-viewer layer selection is gated on mixed-link measurements and
a measured CPU budget for more than one layer.

- [ ] Measure VP9 with screen tuning against the measured VP8 screen-mode
  baseline at equal readability and bitrate.
- [ ] Measure software and available hardware encoders/decoders on each target
  platform; record encode CPU, power, decode cost, and packaged size.
- [ ] Obtain a licensing decision before shipping H.264/HEVC (AVC/HEVC patent
  pools); AV1 is royalty-free but lacks Apple hardware encode.
- [ ] Only adopt simulcast/SVC if ticket 12 shows single-stream adaptation
  cannot serve mixed downlinks within the CPU/egress budget.

## Notes

- Primary-source survey, codec comparison, and citations are in
  `../streaming-research/video.md` sections 1–3.
