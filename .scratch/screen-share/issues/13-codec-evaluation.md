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

- [x] Measure VP9 with screen tuning against the measured VP8 screen-mode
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
- **2027-01-01 — equal-achieved-bitrate VP9 sweep + macOS arm64 VideoToolbox measurements (codec/hardware agent).** Added repeatable scripts `scripts/screen-quality/codec_sweep.py` and `scripts/screen-quality/hardware_encoders.py`; artifacts `.scratch/screen-share/baseline/codec-sweep.json`/`.md` (84 rows, 0 errors) and `hardware-encoders.json`/`.md` (56 rows, 0 errors, plus cost/rate-control probes). Commands:
  `python3 scripts/screen-quality/codec_sweep.py --out .scratch/screen-share/baseline/codec-sweep.json --md .scratch/screen-share/baseline/codec-sweep.md`
  `python3 scripts/screen-quality/hardware_encoders.py --out .scratch/screen-share/baseline/hardware-encoders.json --md .scratch/screen-share/baseline/hardware-encoders.md`
  (both support `--resume` and `--report-only`).
  - **VP8 screen1 vs VP9 at matched achieved bitrate** (7 fixtures, 1080p30 and 720p30, production target and 0.25×; VP8 anchor encoded at the preset target, VP9 target searched by encode-only probe until achieved bitrate is within 3% of the VP8 anchor, then full metrics measured; 3 unmatched rows listed in the report):
    - 1080p30 production: VP8 1152 kbit/s mean, VMAF 94.0, OCR CER 0.010, encode 14.0 ms/f mean vs VP9 screen 1137 kbit/s, VMAF 96.5, CER 0.000, 8.3 ms/f; VP9 default 1163 kbit/s, VMAF 96.3, CER 0.000, 7.7 ms/f. (Unmatched: video VP9 screen capped at 1245 vs 1379 kbit/s, VMAF 100.0 — conservative for VP9.)
    - 1080p30 0.25×: VP8 540 kbit/s mean, VMAF 87.6, CER 0.010, 14.2 ms/f vs VP9 screen 541 kbit/s, 86.8, 0.015, 7.2 ms/f; VP9 default 534 kbit/s, 86.4, 0.010, 7.6 ms/f. At this low rate VP9 screen OCR was slightly worse on text-light/pdf (max CER 0.048 vs 0.032); VP9 default text-dark unmatched (-5.9% achieved).
    - 720p30 production: VP8 648 kbit/s, VMAF 92.1, CER 0.099, 6.4 ms/f vs VP9 screen 647 kbit/s, 95.2, 0.001, 4.0 ms/f; VP9 default 651 kbit/s, 95.0, 0.001, 3.9 ms/f. (Unmatched: text-dark VP9 screen 624.9 vs 652 kbit/s, CER 0.004 vs VP8 0.173 — conservative for VP9.)
    - 720p30 0.25×: VP8 309 kbit/s, VMAF 86.2, CER 0.099, 6.7 ms/f vs VP9 screen 312 kbit/s, 85.6, 0.025, 3.8 ms/f; VP9 default 309 kbit/s, 84.2, 0.029, 3.5 ms/f.
    - Limitations: 2 s deterministic fixtures, software VP8/VP9 only, integer 1 kbit/s target granularity/CBR jumps left up to 2.2% residual; no live capture, SDP/VP9 keyframe parsing, Windows/Linux or older-CPU validation.
  - **macOS arm64 VideoToolbox hardware encoders** (`h264_videotoolbox`, `hevc_videotoolbox`, ffmpeg 9.1, `-realtime true -allow_sw 0 -prio_speed 1 -g 150`, average-bitrate mode):
    - 1080p30: H.264 achieved mean 273 kbit/s (134–504), VMAF 94.5 (min 91.9), CER 0.000, encode wall 7.5 ms/f mean (CPU 2.7 ms/f); HEVC 393 kbit/s (255–680), VMAF 95.5 (min 93.5), CER 0.001, encode 6.1 ms/f (CPU 2.6). 720p30: H.264 191 kbit/s (91–313), VMAF 93.2 (min 89.0), CER 0.006, 5.8 ms/f; HEVC 233 kbit/s (130–376), VMAF 94.1 (min 90.5), CER 0.009, 5.5 ms/f.
    - Decode cost (2 s clips): software 1.9/2.1 ms/f vs `-hwaccel videotoolbox` 5.1/5.1 ms/f at 1080p30. Steady-state 1080p30 `video` probe: encode wall VP8 10.3, VP9 6.7, H.264 VT 3.6, HEVC VT 2.2 ms/f; decode wall software 0.44 (VP8)/0.62 (VP9) vs hardware 1.86 (H.264)/1.84 (HEVC) ms/f; hardware decode CPU lower (0.83–0.86 vs 2.0–2.6 CPU ms/f) but wall slower on these clips.
    - **Rate control:** VideoToolbox average-bitrate mode massively undershot configured targets on these fixtures: 1080p30 targets 2400 / 9600 / 38400 kbit/s achieved 134–504 / 158–538 / 250–681 (H.264) and 255–680 / 250–684 / 376–1068 (HEVC) across fixtures. Manual spot-check: `-constant_bit_rate true` and `-q:v` did not change the result (editor 720p30: 169 kbit/s average-bitrate, 156 constant-bitrate, 256 at `-q:v 100`). Achieved bitrate, not configured target, is the comparable quantity; an equal-achieved-bitrate hardware-vs-software RD sweep was not run.
    - **Packaging/runtime:** VideoToolbox is a system framework (no new bundled dylib); the current app already links `libmpv` (links `libavcodec` 9.43 MiB, which links VideoToolbox) and `libvpx` 1.67 MiB; app binary 79.52 MiB; existing dist `Voice-0.21.0.zip` 34.28 MiB (not rebuilt). App/server media paths are VP8-only (`MIME_TYPE_VP8`, VP8 payloader/SDP), so H.264/HEVC need codec negotiation, RTP packetization/depacketization, keyframe detection, encoder integration, and an AVC/HEVC licensing decision.
    - **Unmeasured:** power (`sudo -n powermetrics -n 1 -i 500 --samplers cpu_power` → password required on this host), Windows Media Foundation / Linux VAAPI/NVENC, packaged size after integration, live capture/lossy/multi-viewer behaviour.
  - **Recommendation unchanged: keep VP8 default and single stream.** VP9 has a clear quality and encode-speed advantage at matched achieved bitrate in 3 of 4 measured conditions (1080p30 production, 720p30 production and 0.25×), but at 1080p30 0.25× its VMAF/OCR was slightly worse on static text and shipping it still requires VP9 SDP/keyframe parsing and Windows/Linux/older-CPU validation. Hardware VideoToolbox is ~2× faster to encode with low CPU and high measured VMAF/CER at its achieved bitrate, but its rate control ignores production targets on screen fixtures, and Windows/Linux evidence, packaging and the AVC/HEVC licensing decision are missing. Checkbox 2 remains open for those reasons (macOS arm64 measurements now exist; power and other platforms do not).
