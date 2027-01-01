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
- [x] Only adopt simulcast/SVC if ticket 12 shows single-stream adaptation
  cannot serve mixed downlinks within the CPU/egress budget. (Decision:
  reject for now; no mixed-link or two-layer CPU evidence.)

## Notes

- Primary-source survey, codec comparison, and citations are in
  `../streaming-research/video.md` sections 1–3.

## Comments

- **2027-01-01 — measured codec baseline and recommendation.** Harness:
  `scripts/screen-quality/bench.py`; tables/JSON in
  `.scratch/screen-share/baseline/screen-baseline.md`. Measured on macOS arm64
  (Apple M5), single-thread ffmpeg 9.1, libvpx 1.17.0, SVT-AV1 4.3.0, 2 s
  deterministic UI fixtures at 1080p/720p and 15/30 fps, production preset
  bitrates (1600/2400/900/1400 kbit/s) plus a 0.25× stress run; metrics VMAF
  v1, SSIM/PSNR, tesseract OCR CER, text-region luma diff, encode/decode
  wall+CPU, achieved bitrate.
  - VP8 screen mode off/on/aggressive: OCR CER unchanged at production presets
    (mean 0.055), mean VMAF 91.7 → 91.2; at 0.25× mode 1 VMAF 84.6 → 85.3,
    OCR unchanged.
  - VP9 screen: VMAF 94.0 / CER 0.000 at 624 kbit/s versus VP8 screen1
    91.2 / 0.055 at 772 kbit/s; VP9 default 96.3 / 0.000 at 900 kbit/s;
    encode 6.1 ms/frame mean, 10.5 worst (VP8 12.1 mean, 19.6 worst).
  - AV1 SVT M8-screen: VMAF 98.1 / CER 0.000 at 308 kbit/s, 20.6 ms/frame
    mean and 36.5 worst (tight 1.30× at 1080p30); M12-RTC: 96.8 / 0.000 at
    513 kbit/s, 5.6 mean / 9.5 worst.
  - Low-rate stress: 720p15 VP9 starved static text (max CER 0.468) while AV1
    M8 stayed ≤0.048.
  - **Recommendation:** keep VP8 default and the single stream (screen mode
    guard fix remains; measured as no readability win). VP9 is the next codec
    candidate after an equal-achieved-bitrate sweep, SDP/VP9 keyframe parsing,
    and Windows/Linux/older-CPU validation. Reject AV1 as default now (best
    quality but tight single-thread headroom, AV1 RTP/SDP/server parsing,
    packaging, no Apple hardware encode). Reject hardware H.264/HEVC until a
    human licensing decision and platform measurements. Reject simulcast/SVC
    now. Still unmeasured: hardware encoders per platform, packaged size,
    power, live lossy/multi-viewer behaviour, SVC layer switching.
