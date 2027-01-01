# Screen-share quality, loss-recovery, and A/V-sync baseline

Generated from measured runs on this machine by `scripts/screen-quality/report.py`. Raw per-clip rows live in `screen-baseline.json` (production preset bitrates) and `screen-baseline-lowrate.json` (0.25× preset targets, tighter equal-bitrate condition); model outputs live in `recovery-model.json`, `avsync-selftest.json`, and `netem-selftest.json`.

No production Rust/C code was changed by this harness. Live-client and multi-platform items are explicitly listed under **Unresolved / needs live hardware**.

## Environment and captured tools

- Date: 2027-01-01T17:53:37.782456+00:00
- Host: Apple M5 / arm64 / macOS-27.3.1-arm64-arm-64bit
- ffmpeg: ffmpeg version 9.1 Copyright (c) 2000-2026 the FFmpeg developers
- libvpx: libvpx 1.17.0; SVT-AV1: svt-av1 4.3.0
- VMAF: model `/opt/homebrew/Cellar/libvmaf/3.2.1/share/libvmaf/model/vmaf_v1.0.16/vmaf_v1.0.16_5d0h.json` via ffmpeg `libvmaf`
- OCR: tesseract 5.5.6 (installed with `brew install tesseract`)
- Python: 3.9.6, numpy 2.0.2, Pillow 11.3.0
- Fixture fonts: Menlo (monospace), Arial (sans), Times New Roman (serif) from macOS system fonts; fallback paths are in fixtures.py

Setup from a clean checkout (macOS example; Linux equivalents are the distro packages):

```sh
brew install ffmpeg libvmaf libvpx svt-av1 tesseract
python3 -c 'import numpy, PIL'  # numpy + Pillow required
```

Reproduce the measured outputs:

```sh
python3 scripts/screen-quality/bench.py \
  --out .scratch/screen-share/baseline/screen-baseline.json
python3 scripts/screen-quality/bench.py \
  --out .scratch/screen-share/baseline/screen-baseline-lowrate.json --rate-multiplier 0.25
python3 scripts/screen-quality/recovery_model.py \
  --out .scratch/screen-share/baseline/recovery-model.json
python3 scripts/screen-quality/netem_proxy.py --self-test > \
  .scratch/screen-share/baseline/netem-selftest.json
python3 scripts/screen-quality/avsync.py self-test --out \
  .scratch/screen-share/baseline/avsync-selftest.json
python3 scripts/screen-quality/report.py
```

`bench.py` is serial so encode CPU/wall measurements are not contaminated by other encodes; it resumes with `--resume` and writes after every clip.

## Method

- **Fixtures** (`scripts/screen-quality/fixtures.py`): deterministic 1920×1080 and 1280×720 frames at 15 and 30 fps, 2 s each (one keyframe plus 29/59 inter frames): `text-dark` (small dark text on light), `text-light` (light text on dark), `editor` (code editor, gutter, file tree, colored syntax, blinking caret), `terminal` (colored output, updating progress, cursor), `pdf` (page, heading, abstract, bullets, figure), `cursor` (light UI, moving cursor, click ripples), `video` (windowed synthetic motion with caption bar).
- **Colors:** fixtures are converted to I420 with the same BT.601 studio-range integer coefficients as `crates/client/src/voice/screen/encode.rs` and written as Y4M `C420jpeg`; encoded WebM has no color tags. BT.709 UI input and 4:4:4/10-bit handling were not tested; chroma fringing on colored text is therefore only partially exercised.
- **Bitrates:** production client presets (`ScreenQuality::bitrate_kbps`): 720p15 900, 720p30 1400, 1080p15 1600, 1080p30 2400 kbit/s. The `lowrate` run multiplies every target by 0.25 to stress readability and bring achieved bitrates of the encoders closer together.
- **Codec variants:**
  - `vp8_off` — production VP8 settings, screen-content-mode=0 (off) (VP8 (libvpx))
  - `vp8_screen1` — production VP8 settings, screen-content-mode=1 (on) (VP8 (libvpx))
  - `vp8_screen2` — production VP8 settings, screen-content-mode=2 (on, aggressive RC) (VP8 (libvpx))
  - `vp9_default` — VP9 realtime cpu-used 8, tune-content=default (VP9 (libvpx-vp9))
  - `vp9_screen` — VP9 realtime cpu-used 8, tune-content=screen (VP9 (libvpx-vp9))
  - `av1_m8_screen` — SVT-AV1 preset 8, RTC low-delay CBR, scm=3, IntraBC on, lp=1 (AV1 (SVT-AV1 4.3))
  - `av1_m12_rtc` — SVT-AV1 preset 12 (mapped to M11), RTC low-delay CBR, lp=1 (screen tools off at M>=9) (AV1 (SVT-AV1 4.3))
- **VP8 screen option verified:** `ffmpeg -h encoder=libvpx` (ffmpeg 9.1) exposes `-screen-content-mode <int>` (default -1), which maps to libvpx `VP8E_SET_SCREEN_CONTENT_MODE`; `/opt/homebrew/include/vpx/vp8cx.h` documents 0 = off, 1 = on, 2 = on with more aggressive rate control. `-vpxflags` has only `error_resilient`/`altref` and is not the screen-content control.
- **Metrics:** VMAF v1 (`vmaf_v1.0.16_5d0h.json`, harmonic/mean/min from ffmpeg `libvmaf`), SSIM and PSNR on decoded vs reference I420, OCR character error rate (tesseract `--psm 6 -l eng` after 2× LANCZOS crop upscale on the fixture OCR frame — final frame for animated fixtures to avoid startup transients, frame 0 for static ones; CER = edit distance / reference chars, normalized whitespace), and deterministic text-region luma difference (MAE, bias, p95, fraction >12) at each fixture's reference frame.
- **Reference OCR check:** every reference fixture OCRed at CER 0.0; CER values below are codec-induced.
- **CPU/wall:** encode and decode are ffmpeg child processes; wall includes process startup and CPU is `RUSAGE_CHILDREN` user+sys. Encoders run single-threaded (`-threads 1` / SVT `lp=1`); decode is ffmpeg software decode writing Y4M (includes Y4M write overhead). Capture, conversion, packetization, jitter buffer, libmpv presentation, power, and GUI cost are not included.
- **Equal-bitrate caveat:** CBR encoders undershoot their targets on compressible screen content, so the production-target rows have different achieved bitrates per codec. Actual achieved kbps is reported in every table and JSON row. The low-rate run reduces but does not eliminate the spread; strict equal-actual-bitrate RD interpolation was not swept, so comparisons below are at equal *configured* bitrate plus reported achieved bitrate (and VP9/AV1 remaining ahead while using fewer bits is conservative for them).

## Results: production preset bitrates (1.0×)

### 1080p15 (target 1600 kbit/s)

| Variant | Target kbps | Achieved kbps | VMAF mean / min | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode fps | Decode ms/f |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| VP8 off | 1600 | 837 | 90.7 / 84.1 | 0.010 / 0.032 | 2.87 | 16.9 / 22.3 | 60.3 | 2.7 |
| VP8 screen1 | 1600 | 818 | 90.6 / 84.5 | 0.010 / 0.032 | 2.88 | 16.2 / 19.1 | 62.5 | 2.4 |
| VP8 screen2 | 1600 | 808 | 90.6 / 84.5 | 0.010 / 0.032 | 2.87 | 16.3 / 19.6 | 61.9 | 2.5 |
| VP9 default | 1600 | 791 | 95.5 / 92.6 | 0.000 / 0.000 | 1.19 | 8.6 / 10.9 | 119.1 | 2.8 |
| VP9 screen | 1600 | 444 | 91.8 / 86.0 | 0.000 / 0.000 | 1.44 | 7.7 / 9.9 | 133.4 | 2.7 |
| AV1 M8 screen | 1600 | 304 | 98.1 / 97.1 | 0.000 / 0.000 | 0.48 | 22.8 / 27.4 | 44.3 | 2.3 |
| AV1 M12 RTC | 1600 | 448 | 97.1 / 94.4 | 0.000 / 0.000 | 0.75 | 7.2 / 9.5 | 140.2 | 2.4 |

### 1080p30 (target 2400 kbit/s)

| Variant | Target kbps | Achieved kbps | VMAF mean / min | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode fps | Decode ms/f |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| VP8 off | 2400 | 1166 | 93.9 / 89.5 | 0.010 / 0.032 | 2.88 | 12.4 / 14.2 | 81.0 | 1.5 |
| VP8 screen1 | 2400 | 1146 | 94.0 / 89.9 | 0.010 / 0.032 | 2.88 | 12.2 / 14.2 | 82.3 | 1.5 |
| VP8 screen2 | 2400 | 1143 | 94.2 / 90.5 | 0.010 / 0.032 | 2.87 | 12.4 / 13.8 | 81.0 | 1.6 |
| VP9 default | 2400 | 1467 | 97.9 / 95.6 | 0.000 / 0.000 | 0.74 | 6.4 / 7.7 | 158.0 | 1.8 |
| VP9 screen | 2400 | 1115 | 97.2 / 94.6 | 0.000 / 0.000 | 0.75 | 6.2 / 7.7 | 164.3 | 1.6 |
| AV1 M8 screen | 2400 | 484 | 98.6 / 97.3 | 0.000 / 0.000 | 0.62 | 21.4 / 25.6 | 47.2 | 1.5 |
| AV1 M12 RTC | 2400 | 821 | 97.8 / 95.9 | 0.000 / 0.000 | 0.94 | 6.0 / 7.9 | 170.6 | 1.6 |

### 720p15 (target 900 kbit/s)

| Variant | Target kbps | Achieved kbps | VMAF mean / min | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode fps | Decode ms/f |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| VP8 off | 900 | 482 | 89.4 / 84.9 | 0.099 / 0.266 | 3.66 | 11.0 / 18.7 | 98.6 | 2.1 |
| VP8 screen1 | 900 | 477 | 88.0 / 81.4 | 0.099 / 0.266 | 3.67 | 13.9 / 23.4 | 82.7 | 2.2 |
| VP8 screen2 | 900 | 476 | 87.5 / 76.7 | 0.099 / 0.266 | 3.67 | 12.2 / 18.0 | 87.6 | 3.2 |
| VP9 default | 900 | 459 | 94.2 / 89.3 | 0.002 / 0.007 | 1.14 | 6.4 / 8.8 | 165.5 | 2.9 |
| VP9 screen | 900 | 254 | 90.6 / 82.6 | 0.002 / 0.007 | 1.44 | 6.4 / 10.5 | 173.1 | 2.6 |
| AV1 M8 screen | 900 | 169 | 97.4 / 96.3 | 0.000 / 0.002 | 0.37 | 23.8 / 36.5 | 48.6 | 2.5 |
| AV1 M12 RTC | 900 | 271 | 95.5 / 90.5 | 0.000 / 0.002 | 0.76 | 5.4 / 7.1 | 192.1 | 2.3 |

### 720p30 (target 1400 kbit/s)

| Variant | Target kbps | Achieved kbps | VMAF mean / min | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode fps | Decode ms/f |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| VP8 off | 1400 | 660 | 92.6 / 87.6 | 0.099 / 0.266 | 3.66 | 7.3 / 8.5 | 140.3 | 1.4 |
| VP8 screen1 | 1400 | 648 | 92.1 / 84.7 | 0.099 / 0.266 | 3.67 | 7.5 / 9.5 | 136.8 | 1.2 |
| VP8 screen2 | 1400 | 649 | 92.7 / 89.6 | 0.099 / 0.266 | 3.67 | 7.7 / 9.5 | 134.9 | 1.3 |
| VP9 default | 1400 | 884 | 97.6 / 95.3 | 0.000 / 0.002 | 0.70 | 4.4 / 5.7 | 232.4 | 1.6 |
| VP9 screen | 1400 | 683 | 96.4 / 93.9 | 0.000 / 0.002 | 0.72 | 4.4 / 6.0 | 236.3 | 1.4 |
| AV1 M8 screen | 1400 | 275 | 98.2 / 97.4 | 0.000 / 0.002 | 0.42 | 14.5 / 18.5 | 71.8 | 1.2 |
| AV1 M12 RTC | 1400 | 511 | 96.9 / 94.3 | 0.000 / 0.002 | 0.88 | 3.9 / 4.7 | 261.5 | 1.5 |

### Per-fixture quality at 1080p15 (VMAF / OCR CER)

| Fixture | VP8 off VMAF / CER | VP8 screen1 VMAF / CER | VP8 screen2 VMAF / CER | VP9 default VMAF / CER | VP9 screen VMAF / CER | AV1 M8 screen VMAF / CER | AV1 M12 RTC VMAF / CER |
|---|---|---|---|---|---|---|---|
| text-dark | 90.4 / 0.008 | 90.7 / 0.008 | 90.3 / 0.008 | 95.3 / 0.000 | 91.0 / 0.000 | 97.2 / 0.000 | 96.1 / 0.000 |
| text-light | 89.5 / 0.032 | 88.2 / 0.032 | 87.9 / 0.032 | 93.9 / 0.000 | 89.4 / 0.000 | 97.2 / 0.000 | 95.9 / 0.000 |
| editor | 84.1 / 0.000 | 84.5 / 0.000 | 84.5 / 0.000 | 92.6 / 0.000 | 86.0 / 0.000 | 97.1 / 0.000 | 94.4 / 0.000 |
| terminal | 90.7 / 0.000 | 90.0 / 0.000 | 90.1 / 0.000 | 95.6 / 0.000 | 90.9 / 0.000 | 97.8 / 0.000 | 97.7 / 0.000 |
| pdf | 90.0 / 0.031 | 90.4 / 0.031 | 90.5 / 0.031 | 95.5 / 0.000 | 93.2 / 0.000 | 98.9 / 0.000 | 97.5 / 0.000 |
| cursor | 94.6 / 0.000 | 94.9 / 0.000 | 94.9 / 0.000 | 96.3 / 0.000 | 93.3 / 0.000 | 98.5 / 0.000 | 97.9 / 0.000 |
| video | 95.5 / 0.000 | 95.9 / 0.000 | 95.8 / 0.000 | 99.4 / 0.000 | 98.4 / 0.000 | 100.0 / 0.000 | 99.9 / 0.000 |

### Per-fixture quality at 720p30 (VMAF / OCR CER)

| Fixture | VP8 off VMAF / CER | VP8 screen1 VMAF / CER | VP8 screen2 VMAF / CER | VP9 default VMAF / CER | VP9 screen VMAF / CER | AV1 M8 screen VMAF / CER | AV1 M12 RTC VMAF / CER |
|---|---|---|---|---|---|---|---|
| text-dark | 93.2 / 0.173 | 93.8 / 0.173 | 93.2 / 0.173 | 97.2 / 0.000 | 95.4 / 0.000 | 98.0 / 0.000 | 97.2 / 0.000 |
| text-light | 91.8 / 0.254 | 90.9 / 0.254 | 91.6 / 0.254 | 97.6 / 0.000 | 96.2 / 0.000 | 97.4 / 0.000 | 96.7 / 0.000 |
| editor | 90.0 / 0.000 | 89.5 / 0.000 | 89.6 / 0.000 | 96.5 / 0.000 | 94.8 / 0.000 | 97.4 / 0.000 | 95.3 / 0.000 |
| terminal | 92.6 / 0.000 | 92.8 / 0.000 | 91.5 / 0.000 | 97.9 / 0.000 | 96.8 / 0.000 | 97.5 / 0.000 | 96.9 / 0.000 |
| pdf | 87.6 / 0.266 | 84.7 / 0.266 | 89.6 / 0.266 | 95.3 / 0.002 | 93.9 / 0.002 | 98.0 / 0.002 | 94.3 / 0.002 |
| cursor | 96.2 / 0.000 | 96.4 / 0.000 | 96.5 / 0.000 | 98.8 / 0.000 | 98.3 / 0.000 | 99.0 / 0.000 | 98.6 / 0.000 |
| video | 96.9 / 0.000 | 97.0 / 0.000 | 97.0 / 0.000 | 99.7 / 0.000 | 99.8 / 0.000 | 100.0 / 0.000 | 99.2 / 0.000 |

### Per-fixture achieved bitrate at 1080p15 (kbit/s)

| Fixture | VP8 off | VP8 screen1 | VP8 screen2 | VP9 default | VP9 screen | AV1 M8 screen | AV1 M12 RTC |
|---|---|---|---|---|---|---|---|
| text-dark | 917 | 898 | 864 | 759 | 418 | 231 | 336 |
| text-light | 912 | 837 | 822 | 734 | 412 | 225 | 330 |
| editor | 872 | 854 | 859 | 744 | 373 | 272 | 356 |
| terminal | 534 | 555 | 549 | 487 | 229 | 179 | 343 |
| pdf | 1049 | 1016 | 991 | 1078 | 818 | 464 | 534 |
| cursor | 705 | 684 | 693 | 644 | 342 | 313 | 461 |
| video | 869 | 879 | 875 | 1091 | 516 | 444 | 775 |

### VP8 screen-content mode off/on/aggressive

VP8 mode values follow libvpx `VP8E_SET_SCREEN_CONTENT_MODE`: 0 off, 1 on, 2 on with more aggressive rate control; ffmpeg exposes this as `-screen-content-mode`.

**Production preset, 1080p15:**

| Fixture | 1.0×: VP8 off VMAF/CER | VP8 screen1 VMAF/CER | VP8 screen2 VMAF/CER | off→screen1 ΔVMAF / ΔCER | off→screen1 Δkbps |
|---|---:|---:|---:|---:|---:|
| text-dark | 90.4 / 0.008 | 90.7 / 0.008 | 90.3 / 0.008 | +0.21 / +0.000 | -19 |
| text-light | 89.5 / 0.032 | 88.2 / 0.032 | 87.9 / 0.032 | -1.33 / +0.000 | -75 |
| editor | 84.1 / 0.000 | 84.5 / 0.000 | 84.5 / 0.000 | +0.46 / +0.000 | -18 |
| terminal | 90.7 / 0.000 | 90.0 / 0.000 | 90.1 / 0.000 | -0.67 / +0.000 | +21 |
| pdf | 90.0 / 0.031 | 90.4 / 0.031 | 90.5 / 0.031 | +0.40 / +0.000 | -33 |
| cursor | 94.6 / 0.000 | 94.9 / 0.000 | 94.9 / 0.000 | +0.32 / +0.000 | -21 |
| video | 95.5 / 0.000 | 95.9 / 0.000 | 95.8 / 0.000 | +0.40 / +0.000 | +9 |

**Production preset, 720p30:**

| Fixture | 1.0×: VP8 off VMAF/CER | VP8 screen1 VMAF/CER | VP8 screen2 VMAF/CER | off→screen1 ΔVMAF / ΔCER | off→screen1 Δkbps |
|---|---:|---:|---:|---:|---:|
| text-dark | 93.2 / 0.173 | 93.8 / 0.173 | 93.2 / 0.173 | +0.50 / +0.000 | +2 |
| text-light | 91.8 / 0.254 | 90.9 / 0.254 | 91.6 / 0.254 | -0.90 / +0.000 | -5 |
| editor | 90.0 / 0.000 | 89.5 / 0.000 | 89.6 / 0.000 | -0.48 / +0.000 | -33 |
| terminal | 92.6 / 0.000 | 92.8 / 0.000 | 91.5 / 0.000 | +0.16 / +0.000 | +10 |
| pdf | 87.6 / 0.266 | 84.7 / 0.266 | 89.6 / 0.266 | -2.97 / +0.000 | -46 |
| cursor | 96.2 / 0.000 | 96.4 / 0.000 | 96.5 / 0.000 | +0.24 / +0.000 | +4 |
| video | 96.9 / 0.000 | 97.0 / 0.000 | 97.0 / 0.000 | +0.04 / +0.000 | -16 |

**Low-rate stress (0.25× target), 1080p15:**

| Fixture | 0.25×: VP8 off VMAF/CER | VP8 screen1 VMAF/CER | VP8 screen2 VMAF/CER | off→screen1 ΔVMAF / ΔCER | off→screen1 Δkbps |
|---|---:|---:|---:|---:|---:|
| text-dark | 85.9 / 0.008 | 88.6 / 0.008 | 88.7 / 0.008 | +2.69 / +0.000 | +6 |
| text-light | 82.1 / 0.032 | 81.2 / 0.032 | 81.2 / 0.032 | -0.85 / +0.000 | +4 |
| editor | 70.1 / 0.006 | 74.4 / 0.000 | 75.8 / 0.006 | +4.33 / -0.006 | +3 |
| terminal | 81.6 / 0.000 | 82.1 / 0.000 | 82.1 / 0.000 | +0.50 / +0.000 | +24 |
| pdf | 85.5 / 0.031 | 87.3 / 0.031 | 87.3 / 0.031 | +1.84 / +0.000 | +30 |
| cursor | 90.6 / 0.000 | 90.8 / 0.000 | 90.9 / 0.000 | +0.24 / +0.000 | +10 |
| video | 86.3 / 0.000 | 87.4 / 0.000 | 87.4 / 0.000 | +1.17 / +0.000 | +13 |

**Low-rate stress (0.25× target), 720p30:**

| Fixture | 0.25×: VP8 off VMAF/CER | VP8 screen1 VMAF/CER | VP8 screen2 VMAF/CER | off→screen1 ΔVMAF / ΔCER | off→screen1 Δkbps |
|---|---:|---:|---:|---:|---:|
| text-dark | 90.2 / 0.173 | 89.4 / 0.173 | 90.4 / 0.173 | -0.81 / +0.000 | +8 |
| text-light | 80.3 / 0.254 | 80.9 / 0.254 | 79.8 / 0.254 | +0.61 / +0.000 | +8 |
| editor | 79.5 / 0.000 | 78.9 / 0.000 | 78.5 / 0.000 | -0.61 / +0.000 | +9 |
| terminal | 84.7 / 0.000 | 82.7 / 0.000 | 83.3 / 0.000 | -2.01 / +0.000 | -6 |
| pdf | 87.1 / 0.266 | 88.8 / 0.266 | 88.8 / 0.266 | +1.72 / +0.000 | +15 |
| cursor | 92.2 / 0.000 | 92.7 / 0.000 | 92.7 / 0.000 | +0.50 / +0.000 | +8 |
| video | 90.4 / 0.000 | 90.1 / 0.000 | 90.3 / 0.000 | -0.31 / +0.000 | +6 |

### Encode/decode CPU and real-time headroom (production presets, all fixtures)

| Variant | 1080p15 ms/f mean / max | 1080p15 × realtime @15 | 1080p30 ms/f mean / max | 1080p30 × realtime @30 | 720p30 ms/f mean / max | Decode ms/f @1080p30 |
|---|---:|---:|---:|---:|---:|---:|
| VP8 off | 16.9 / 22.3 | 2.99× | 12.4 / 14.2 | 2.36× | 7.3 / 8.5 | 1.5 |
| VP8 screen1 | 16.2 / 19.1 | 3.50× | 12.2 / 14.2 | 2.35× | 7.5 / 9.5 | 1.5 |
| VP8 screen2 | 16.3 / 19.6 | 3.40× | 12.4 / 13.8 | 2.42× | 7.7 / 9.5 | 1.6 |
| VP9 default | 8.6 / 10.9 | 6.12× | 6.4 / 7.7 | 4.31× | 4.4 / 5.7 | 1.8 |
| VP9 screen | 7.7 / 9.9 | 6.74× | 6.2 / 7.7 | 4.35× | 4.4 / 6.0 | 1.6 |
| AV1 M8 screen | 22.8 / 27.4 | 2.43× | 21.4 / 25.6 | 1.30× | 14.5 / 18.5 | 1.5 |
| AV1 M12 RTC | 7.2 / 9.5 | 7.01× | 6.0 / 7.9 | 4.22× | 3.9 / 4.7 | 1.6 |

`× realtime` is `(1000 / worst encode ms per frame) / preset fps`; below 1.00× means at least one fixture cannot be encoded at the preset frame rate in one thread on this host. Decode is single-stream ffmpeg software decode; per-viewer CPU is shown in the model below.

## Results: low-rate stress (0.25× preset targets)

### 1080p15 (target 400 kbit/s)

| Variant | Target kbps | Achieved kbps | VMAF mean / min | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode fps | Decode ms/f |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| VP8 off | 400 | 321 | 83.1 / 70.1 | 0.011 / 0.032 | 3.32 | 15.1 / 18.6 | 67.1 | 2.3 |
| VP8 screen1 | 400 | 334 | 84.6 / 74.4 | 0.010 / 0.032 | 3.34 | 14.9 / 16.6 | 67.5 | 2.3 |
| VP8 screen2 | 400 | 339 | 84.8 / 75.8 | 0.011 / 0.032 | 3.37 | 15.3 / 20.5 | 66.3 | 2.4 |
| VP9 default | 400 | 386 | 84.5 / 79.3 | 0.033 / 0.131 | 3.94 | 8.4 / 10.5 | 121.8 | 2.6 |
| VP9 screen | 400 | 327 | 81.5 / 72.7 | 0.035 / 0.131 | 4.12 | 9.0 / 12.3 | 113.5 | 2.9 |
| AV1 M8 screen | 400 | 259 | 93.5 / 90.3 | 0.001 / 0.004 | 1.80 | 25.3 / 30.6 | 40.0 | 2.3 |
| AV1 M12 RTC | 400 | 371 | 90.2 / 84.1 | 0.012 / 0.050 | 2.83 | 7.7 / 8.8 | 130.7 | 2.5 |

### 1080p30 (target 600 kbit/s)

| Variant | Target kbps | Achieved kbps | VMAF mean / min | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode fps | Decode ms/f |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| VP8 off | 600 | 517 | 87.2 / 79.4 | 0.010 / 0.032 | 3.13 | 14.2 / 16.7 | 71.4 | 1.6 |
| VP8 screen1 | 600 | 540 | 87.7 / 81.1 | 0.010 / 0.032 | 3.07 | 15.2 / 17.7 | 66.6 | 1.6 |
| VP8 screen2 | 600 | 540 | 87.7 / 81.5 | 0.010 / 0.032 | 3.13 | 14.9 / 17.3 | 68.1 | 1.7 |
| VP9 default | 600 | 642 | 88.9 / 82.9 | 0.003 / 0.014 | 2.89 | 7.2 / 9.3 | 148.2 | 1.6 |
| VP9 screen | 600 | 622 | 89.4 / 83.3 | 0.003 / 0.014 | 2.84 | 7.3 / 9.4 | 143.5 | 1.6 |
| AV1 M8 screen | 600 | 381 | 94.9 / 91.7 | 0.013 / 0.048 | 2.59 | 26.1 / 37.3 | 40.3 | 1.6 |
| AV1 M12 RTC | 600 | 549 | 90.7 / 84.0 | 0.064 / 0.287 | 4.18 | 6.1 / 7.3 | 170.8 | 1.5 |

### 720p15 (target 225 kbit/s)

| Variant | Target kbps | Achieved kbps | VMAF mean / min | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode fps | Decode ms/f |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| VP8 off | 225 | 178 | 81.7 / 70.5 | 0.099 / 0.266 | 4.21 | 7.3 / 7.9 | 136.4 | 1.8 |
| VP8 screen1 | 225 | 184 | 83.0 / 70.3 | 0.099 / 0.266 | 4.22 | 7.4 / 8.0 | 136.2 | 1.8 |
| VP8 screen2 | 225 | 187 | 83.0 / 70.3 | 0.099 / 0.266 | 4.17 | 7.4 / 8.1 | 134.8 | 1.9 |
| VP9 default | 225 | 220 | 80.8 / 69.5 | 0.112 / 0.468 | 4.29 | 4.6 / 5.8 | 222.4 | 1.9 |
| VP9 screen | 225 | 197 | 79.2 / 70.9 | 0.112 / 0.468 | 4.37 | 4.9 / 6.5 | 208.8 | 1.9 |
| AV1 M8 screen | 225 | 157 | 93.1 / 89.5 | 0.002 / 0.007 | 1.39 | 14.1 / 19.3 | 73.7 | 1.9 |
| AV1 M12 RTC | 225 | 218 | 89.9 / 84.8 | 0.021 / 0.062 | 3.10 | 4.3 / 5.4 | 238.7 | 1.9 |

### 720p30 (target 350 kbit/s)

| Variant | Target kbps | Achieved kbps | VMAF mean / min | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode fps | Decode ms/f |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| VP8 off | 350 | 302 | 86.3 / 79.5 | 0.099 / 0.266 | 3.90 | 6.1 / 6.6 | 163.8 | 1.0 |
| VP8 screen1 | 350 | 309 | 86.2 / 78.9 | 0.099 / 0.266 | 3.93 | 6.2 / 6.6 | 162.0 | 1.3 |
| VP8 screen2 | 350 | 311 | 86.3 / 78.5 | 0.099 / 0.266 | 3.86 | 6.1 / 6.7 | 164.4 | 1.0 |
| VP9 default | 350 | 371 | 87.3 / 79.5 | 0.013 / 0.040 | 3.05 | 3.2 / 4.3 | 314.8 | 1.1 |
| VP9 screen | 350 | 360 | 87.8 / 78.5 | 0.013 / 0.040 | 2.95 | 3.3 / 4.7 | 315.4 | 1.1 |
| AV1 M8 screen | 350 | 228 | 94.8 / 91.6 | 0.001 / 0.007 | 1.61 | 11.4 / 15.5 | 91.5 | 1.1 |
| AV1 M12 RTC | 350 | 302 | 91.0 / 87.4 | 0.075 / 0.226 | 4.03 | 2.9 / 4.1 | 355.6 | 1.0 |

### Low-rate per-fixture quality at 1080p15 (VMAF / OCR CER)

| Fixture | VP8 off VMAF / CER | VP8 screen1 VMAF / CER | VP8 screen2 VMAF / CER | VP9 default VMAF / CER | VP9 screen VMAF / CER | AV1 M8 screen VMAF / CER | AV1 M12 RTC VMAF / CER |
|---|---|---|---|---|---|---|---|
| text-dark | 85.9 / 0.008 | 88.6 / 0.008 | 88.7 / 0.008 | 83.7 / 0.040 | 80.9 / 0.040 | 90.3 / 0.000 | 89.6 / 0.020 |
| text-light | 82.1 / 0.032 | 81.2 / 0.032 | 81.2 / 0.032 | 79.8 / 0.060 | 76.1 / 0.060 | 91.1 / 0.004 | 88.2 / 0.012 |
| editor | 70.1 / 0.006 | 74.4 / 0.000 | 75.8 / 0.006 | 79.3 / 0.000 | 72.7 / 0.017 | 90.5 / 0.000 | 84.1 / 0.000 |
| terminal | 81.6 / 0.000 | 82.1 / 0.000 | 82.1 / 0.000 | 86.0 / 0.000 | 80.9 / 0.000 | 92.9 / 0.000 | 89.9 / 0.000 |
| pdf | 85.5 / 0.031 | 87.3 / 0.031 | 87.3 / 0.031 | 82.4 / 0.131 | 83.1 / 0.131 | 95.2 / 0.000 | 89.8 / 0.050 |
| cursor | 90.6 / 0.000 | 90.8 / 0.000 | 90.9 / 0.000 | 90.2 / 0.000 | 86.4 / 0.000 | 95.3 / 0.000 | 92.6 / 0.000 |
| video | 86.3 / 0.000 | 87.4 / 0.000 | 87.4 / 0.000 | 89.8 / 0.000 | 90.6 / 0.000 | 98.9 / 0.000 | 97.1 / 0.000 |

### Low-rate per-fixture quality at 720p30 (VMAF / OCR CER)

| Fixture | VP8 off VMAF / CER | VP8 screen1 VMAF / CER | VP8 screen2 VMAF / CER | VP9 default VMAF / CER | VP9 screen VMAF / CER | AV1 M8 screen VMAF / CER | AV1 M12 RTC VMAF / CER |
|---|---|---|---|---|---|---|---|
| text-dark | 90.2 / 0.173 | 89.4 / 0.173 | 90.4 / 0.173 | 89.4 / 0.020 | 89.3 / 0.020 | 95.6 / 0.000 | 90.6 / 0.137 |
| text-light | 80.3 / 0.254 | 80.9 / 0.254 | 79.8 / 0.254 | 83.9 / 0.032 | 86.2 / 0.032 | 94.4 / 0.000 | 90.8 / 0.226 |
| editor | 79.5 / 0.000 | 78.9 / 0.000 | 78.5 / 0.000 | 83.8 / 0.000 | 83.2 / 0.000 | 93.0 / 0.000 | 87.4 / 0.000 |
| terminal | 84.7 / 0.000 | 82.7 / 0.000 | 83.3 / 0.000 | 90.8 / 0.000 | 89.5 / 0.000 | 92.9 / 0.000 | 89.8 / 0.000 |
| pdf | 87.1 / 0.266 | 88.8 / 0.266 | 88.8 / 0.266 | 79.5 / 0.040 | 78.5 / 0.040 | 91.6 / 0.007 | 88.6 / 0.159 |
| cursor | 92.2 / 0.000 | 92.7 / 0.000 | 92.7 / 0.000 | 92.8 / 0.000 | 93.1 / 0.000 | 96.5 / 0.000 | 93.8 / 0.000 |
| video | 90.4 / 0.000 | 90.1 / 0.000 | 90.3 / 0.000 | 90.8 / 0.000 | 95.0 / 0.000 | 99.6 / 0.000 | 95.6 / 0.000 |

## Multi-viewer / egress model (derived from measured VP8 screen1 rows)

| Preset (VP8 screen1) | Achieved kbps | Egress 1 viewer | 2 viewers | 5 viewers | 10 viewers | Publisher encode % of 1 core | Viewer decode % of 1 core per viewer |
|---|---:|---:|---:|---:|---:|---:|---:|
| 1080p15 (target 1600k) | 818 | 0.82 Mbit/s | 1.64 Mbit/s | 4.09 Mbit/s | 8.18 Mbit/s | 24.3% | 3.5% |
| 1080p30 (target 2400k) | 1146 | 1.15 Mbit/s | 2.29 Mbit/s | 5.73 Mbit/s | 11.46 Mbit/s | 36.7% | 4.4% |
| 720p15 (target 900k) | 477 | 0.48 Mbit/s | 0.95 Mbit/s | 2.38 Mbit/s | 4.77 Mbit/s | 20.9% | 3.3% |
| 720p30 (target 1400k) | 648 | 0.65 Mbit/s | 1.30 Mbit/s | 3.24 Mbit/s | 6.48 Mbit/s | 22.5% | 3.7% |

Model assumptions: one VP8 stream per channel, server relay forwards payload packets to each viewer (egress = measured encoded kbps × viewers, ignoring RTP/packet overhead), publisher encode CPU is the measured single-thread ffmpeg encode time at the preset fps as % of one core, viewer decode CPU is the measured ffmpeg software decode at the preset fps per viewer. Not included: capture, BGRA→I420 conversion, packetization, network, jitter/reorder window, libmpv presentation, power, multi-viewer server relay CPU, and per-viewer adaptation. Prior release verification on an older host measured server relay CPU 5.3% (1 viewer) and 11.1% (2 viewers) (`issues/07-release-verification.md`); that was not re-run here. Heterogeneous-link and mixed downlink runs need separate live processes/hosts.

## Lossy-network measurement procedure and offline model

### Runnable tools provided
- `scripts/screen-quality/netem_proxy.py` — deterministic UDP proxy mirroring `crates/protocol/src/impairment.rs` semantics (splitmix64 jitter, periodic/burst/percentage loss, duplicate, reorder, bandwidth serialization). Profiles: `burst3of30`, `burst5of100`, `cap1m`, `cap3m`, `cap500k`, `clean`, `jitter30`, `loss1`, `loss10`, `loss3`, `loss5`, `mixed`, `rtt100`, `rtt150`, `rtt50`. Use `--listen 127.0.0.1:18444 --server 127.0.0.1:8444 --profile mixed --stats-out stats.json` and route the client's voice UDP traffic through it, or apply the same impairment at the OS level (below).
- `scripts/screen-quality/recovery_model.py` — models frame loss, PLI coalescing, forced keyframes, and the ticket-09 NACK + 120 ms / 128-packet reorder window from real encoded frame sizes.
- `scripts/screen-quality/fixtures.py` / `bench.py` / `metrics.py` — deterministic content and objective metrics.

**Live procedure once a loopback/live client is available:**
1. Start the dev stack and a publisher/viewer pair (two clients, or one client + server relayed viewer).
2. Apply one profile at a time. macOS dummynet/pf rules on the voice UDP port (e.g. `dnctl pipe` + `pfctl` rules for UDP 8444) or the proxy above; Linux uses `tc qdisc replace dev lo root netem loss 3% delay 50ms 50ms distribution normal` (or the proxy).
3. Capture client/server logs/metrics (`VOICE_AUDIO_STATS=1`, screen stats/debug counters) and record wall-clock time-to-first-frame, freeze duration (no new decoded frame above ~1 frame interval), viewer PLI attempts/s, server coalesced keyframe requests and forced keyframes/min, bitrate/fps before and after the loss interval, recovery fraction (frames recovered before next decode deadline), and audio health.
4. Run each profile for at least 30 s so rate-controller and 15 s share timeout behavior are visible; report median/p95/worst per viewer and per codec.

### Offline modeled results (NOT live client measurements)
Model stream: `vp8_screen1` on fixture `video` at 1280×720@30 fps, 6.0 s, target 1400 kbit/s, achieved 699.7 kbit/s, 180 frames, 2 observed keyframe(s), modeled keyframe size 6124 B.

| Profile | Strategy | Freeze total ms | Freeze ms/s | Max freeze ms | Stall events | PLI attempts/s | Keyframe req/min | Forced keyframes | Keyframe bytes/min extra | Recovered frames | Extra keyframe egress |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| burst3of30 | keyframe only | 4166.7 | 694.4 | 866.7 | 10 | 23.67 | 130.2 | 11 | 673640 | 0.00 | 0.128 |
| burst3of30 | NACK+120ms reorder | 121.6 | 20.3 | 87.1 | 3 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |
| clean | keyframe only | 121.6 | 20.3 | 87.1 | 3 | 0.00 | 0.0 | 0 | 0 | 0.00 | 0.000 |
| clean | NACK+120ms reorder | 121.6 | 20.3 | 87.1 | 3 | 0.00 | 0.0 | 0 | 0 | 0.00 | 0.000 |
| loss1 | keyframe only | 988.3 | 164.7 | 533.3 | 10 | 5.50 | 79.8 | 7 | 428680 | 0.00 | 0.082 |
| loss1 | NACK+120ms reorder | 121.6 | 20.3 | 87.1 | 3 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |
| loss10 | keyframe only | 4570.7 | 761.8 | 1037.4 | 7 | 25.00 | 130.2 | 12 | 734880 | 0.00 | 0.140 |
| loss10 | NACK+120ms reorder | 121.6 | 20.3 | 87.1 | 3 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |
| loss3 | keyframe only | 3304.1 | 550.7 | 1039.4 | 9 | 20.00 | 120.0 | 11 | 673640 | 0.00 | 0.128 |
| loss3 | NACK+120ms reorder | 121.6 | 20.3 | 87.1 | 3 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |
| loss3_jitter30 | keyframe only | 3309.9 | 551.7 | 1042.5 | 9 | 20.00 | 120.0 | 11 | 673640 | 0.00 | 0.128 |
| loss3_jitter30 | NACK+120ms reorder | 119.5 | 19.9 | 99.0 | 4 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |
| loss3_rtt100 | keyframe only | 2904.1 | 484.0 | 733.3 | 9 | 16.00 | 100.2 | 10 | 612400 | 0.00 | 0.117 |
| loss3_rtt100 | NACK+120ms reorder | 200.1 | 33.4 | 81.9 | 4 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |
| loss3_rtt150 | keyframe only | 3604.1 | 600.7 | 804.1 | 9 | 19.50 | 100.2 | 10 | 612400 | 0.00 | 0.117 |
| loss3_rtt150 | NACK+120ms reorder | 3510.1 | 585.0 | 1600.0 | 6 | 23.33 | 100.2 | 9 | 551160 | 0.00 | 0.105 |
| loss3_rtt50 | keyframe only | 3304.1 | 550.7 | 866.7 | 7 | 17.67 | 109.8 | 11 | 673640 | 0.00 | 0.128 |
| loss3_rtt50 | NACK+120ms reorder | 150.1 | 25.0 | 79.0 | 4 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |
| loss5 | keyframe only | 4137.4 | 689.6 | 504.0 | 12 | 23.50 | 130.2 | 12 | 734880 | 0.00 | 0.140 |
| loss5 | NACK+120ms reorder | 121.6 | 20.3 | 87.1 | 3 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |
| loss5_rtt100 | keyframe only | 4537.4 | 756.2 | 1000.0 | 7 | 24.50 | 120.0 | 11 | 673640 | 0.00 | 0.128 |
| loss5_rtt100 | NACK+120ms reorder | 200.1 | 33.4 | 79.0 | 6 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |
| loss5_rtt50 | keyframe only | 4870.7 | 811.8 | 866.7 | 10 | 26.67 | 130.2 | 12 | 734880 | 0.00 | 0.140 |
| loss5_rtt50 | NACK+120ms reorder | 150.1 | 25.0 | 79.0 | 6 | 0.00 | 0.0 | 0 | 0 | 1.00 | 0.000 |

Clean-path model baseline: 121.6 ms total freeze over 6.0 s (pacing/frame-size jitter in the strict leaky-bucket model; subtract this baseline when reading small values).

Model limitations: strict pacer without production's 2-MTU burst credit; no encoder bitrate/fps reaction (`rate.rs`), no audio, no multi-viewer, no bandwidth-only caps; forced keyframes reuse the observed keyframe size; control-path delay is one one-way delay per leg. Live numbers must replace this table before gating NACK, congestion feedback, or SVC.

Proxy self-test (`netem-selftest.json`): **PASS** across 5 loopback scenarios (clean, periodic loss, burst loss, RTT, bandwidth cap). This validates the impairment tool, not a live client.

### OS-native impairment notes (live step 2)
```sh
# Linux (loopback or interface): 3% random loss, 100 ms RTT, 20 ms jitter
sudo tc qdisc add dev lo root netem loss 3% delay 50ms 20ms distribution normal
sudo tc qdisc del dev lo root
# macOS (dummynet): configure a pipe with loss/delay and a pf rule for UDP 8444
sudo dnctl pipe 1 config bw 1Mbit/s delay 50 plr 0.03
echo 'dummynet out proto udp from any to any port 8444 pipe 1' | sudo pfctl -f -
```
(macOS/Linux commands require admin and were not run here; the proxy self-test was run.)

## A/V sync measurement procedure (fixture + analyzer; live measurement pending)

**Equation (sign convention: positive = audio later than video):**

```text
offset_ms_i = 1000 * (t_audio_i - t_video_i)
drift_ms_per_min = 60 * slope(offset_ms_i, t_video_i)   [t in seconds, least-squares fit]
```

- `t_video_i` is the presentation PTS of the first captured frame in event `i` whose mean luma rises through the flash threshold (5th-percentile baseline, max flash, 40% crossing detector); `t_audio_i` is the first audio sample in event `i` whose envelope rises through the click threshold, relative to the recording start. Both are on the recording's single clock (one file or two tracks muxed/recorded together).
- Fixture (`avsync.py generate`): full-screen white flash frames (100 ms) and aligned 1 kHz 30 ms audio clicks every 5 s from t=2 s for 30 s (`flash.mov` with PCM audio, `flash.wav`, `flash-events.json`). Nominal offset is zero. Generated 30 s 1080p30 `flash.mov`/`flash.wav` and analyzed it back: 6 pairs, median offset 0.02 ms, max 0.02 ms, drift 0.0 ms/min (`avsync-fixture-check.json`). 
- Records the *capture pipeline* offset, including the OS recorder's own A/V skew; to isolate the app offset, subtract a baseline recording of the fixture played directly on the same recorder/hardware.
- **App hooks (ticket 11 / measurement instrumentation):** capture wall time (`Instant`/monotonic at capture callback), video RTP timestamp at 90 kHz, audio RTP timestamp at 48 kHz / 20 ms Opus frames, and viewer presentation timestamps (decoded video frame present time vs audio playback device clock). The current pipeline feeds libmpv an untimed IVF stream and audio to a separate playback inbox, so live measurement requires hooking these instants; the analyzer's equations then apply to recorder-captured glass/mic signals or to logged app timestamps.
- **Live procedure (not run here; requires OS capture hardware):**
  1. `python3 scripts/screen-quality/avsync.py generate --out /tmp/avsync`
  2. Play `flash.mov` full-screen with system audio on the shared display; record display + system audio with one recorder (macOS ScreenCaptureKit/QuickTime or external camera; Windows/X11/Wayland equivalents).
  3. Share that display through the app to a viewer; record the viewer's display + speaker with the same camera/recorder (or log app timestamps).
  4. `python3 scripts/screen-quality/avsync.py analyze --recording rec.mov` for clean, and repeat under loss/jitter and for 10–30 minutes for drift; report median offset, per-event offsets, and drift ms/min.

**Analyzer self-test (`avsync-selftest.json`, synthetic): PASS.** Separate tracks recovered median 150.02 ms (expected 150.0 ms) and drift 600.0 ms/min (expected 600.0 ms/min); single MOV path recovered median 150.02 ms and drift 600.0 ms/min. This validates the analyzer math on generated signals; it is **not** a live screen-capture/app measurement.

## Ticket 13 gate: recommendations

Measured aggregates (production preset targets, all 28 fixture/preset cells):

| Variant | Mean achieved kbps | Mean VMAF | Mean OCR CER | Encode ms/frame mean (worst) |
|---|---:|---:|---:|---:|
| VP8 off | 786 | 91.7 | 0.055 | 11.9 (22.3) |
| VP8 screen1 | 772 | 91.2 | 0.055 | 12.5 (23.4) |
| VP8 screen2 | 769 | 91.3 | 0.055 | 12.1 (19.6) |
| VP9 default | 900 | 96.3 | 0.000 | 6.4 (10.9) |
| VP9 screen | 624 | 94.0 | 0.000 | 6.1 (10.5) |
| AV1 M8 screen | 308 | 98.1 | 0.000 | 20.6 (36.5) |
| AV1 M12 RTC | 513 | 96.8 | 0.000 | 5.6 (9.5) |

**Recommendations against the ticket 13 gate:**

1. **Keep VP8 default for now; VP8 screen-content mode is now actually applied but is not a readability win.** Keeping the guard fix is right (the control is now applied and measured), but mode 1/2 did not change OCR CER at production presets (mean 0.055 off -> 0.055 mode 1, max 0.266); mean VMAF 91.7 -> 91.2 and achieved bitrate 786 -> 772 kbit/s. At 0.25x stress, mode 1 moved mean VMAF 84.6 -> 85.3 (text-dark +2.69) with mean CER 0.055 -> 0.055. 720p30 mean CER stayed 0.099 vs 0.099; OCR CER on the editor fixture was unchanged. Keep mode 1 as a neutral libvpx screen setting if desired, but the readability win comes from VP9/AV1, not from VP8 screen mode.
2. **VP9 with screen tuning: adopt as the next codec candidate after live/platform validation; it passes the production-preset readability gate on this host.** VP9 screen gave mean VMAF 94.0 and CER 0.000 at 624 kbit/s vs VP8 screen1 91.2 / 0.055 at 772 kbit/s; VP9 default was 96.3 VMAF / 0.000 CER at 900 kbit/s. At 720p30, where VP8 small text is least readable, mean CER dropped from 0.099 (VP8 screen1) to 0.000 (VP9 screen). Single-thread VP9 encode on this host was 6.1 ms/frame mean (3.16x realtime worst-case) and decode 1.6 ms/frame at 1080p30 vs VP8 1.5. At 0.25x stress VP9's keyframe at 720p15 (~200 kbit/s) starved static PDF/text (max CER 0.468, mean 0.041) while AV1 M8 stayed at max CER 0.048 with even lower bitrate; VP9 production preset max CER was 0.007. Gate before shipping: SDP/keyframe parsing for VP9 in client/server, Windows/Linux and older-CPU encode budgets, and a choice between `tune-content=screen` (lower bitrate) and default (higher VMAF); both keep OCR readability at preset bitrates here.
3. **AV1 (SVT-AV1 4.3 RTC screen): reject as default now; strong future candidate.** AV1 M8 screen (`scm=3`, IntraBC, lp=1) gave the best quality at by far the lowest bitrate: VMAF 98.1, CER 0.000 at 308 kbit/s mean. Single-thread encode headroom was 2.43x at 1080p15 (mean/max 22.8/27.4 ms/f) and only 1.30x at 1080p30 (mean/max 21.4/25.6 ms/f; overall worst across presets 36.5 ms/f, at 720p15), leaving little margin on slower laptops. SVT-AV1 preset 12/M11 RTC (`av1_m12_rtc`) is fast (5.6 ms/f mean, 9.5 max) with VMAF 96.8 and CER 0.000 at 513 kbit/s, but screen tools are disabled at M≥9. Still missing: AV1 RTP/SDP negotiation (AOM payload, not an IETF RFC), server keyframe detection, packaging SVT-AV1/dav1d on all platforms, and no Apple hardware AV1 encode. Revisit after VP9 or when hardware AV1 is available.
4. **Hardware H.264/HEVC: not measured here; reject for now.** This harness did not benchmark VideoToolbox/Media Foundation/VAAPI/NVENC H.264/HEVC (no production path, and the ticket needs a human licensing decision for AVC/HEVC patent pools). H.264/HEVC also lack VP9/AV1 screen tools and 4:4:4 hardware support; revisit only if software VP9/AV1 CPU is unacceptable on target hardware and licensing is approved.
5. **Simulcast/SVC: reject now; needs live mixed-link evidence and a multi-layer CPU budget.** No live heterogeneous-link run (one capped viewer beside 1080p) or two-layer encode benchmark was possible without a live client; the single-stream egress/CPU model above does not justify encoding multiple layers on current single-thread budgets. Prefer VP9 SVC over VP8 simulcast if later justified.
6. **Loss recovery / congestion feedback:** use the recovery model as a pre-live baseline (clean-path model freeze 121.6 ms): loss1: keyframe-only 988.3 ms vs NACK+120ms 121.6 ms, recovered 1.00; loss3: keyframe-only 3304.1 ms vs NACK+120ms 121.6 ms, recovered 1.00; loss5: keyframe-only 4137.4 ms vs NACK+120ms 121.6 ms, recovered 1.00; loss10: keyframe-only 4570.7 ms vs NACK+120ms 121.6 ms, recovered 1.00; burst3of30: keyframe-only 4166.7 ms vs NACK+120ms 121.6 ms, recovered 1.00; loss3_rtt50: keyframe-only 3304.1 ms vs NACK+120ms 150.1 ms, recovered 1.00; loss3_rtt100: keyframe-only 2904.1 ms vs NACK+120ms 200.1 ms, recovered 1.00; loss3_rtt150: keyframe-only 3604.1 ms vs NACK+120ms 3510.1 ms, recovered 0.00. This supports NACK/reorder at 0-100 ms RTT and the 120 ms reorder ceiling; live lossy-network matrix (including bandwidth caps, audio health, and bitrate/fps reaction) is still required before final adoption. At 150 ms RTT, NACK falls back: 3510.1 ms vs keyframe-only 3604.1 ms.

## Unresolved / needs live hardware or human decision

- **Lossy-network live matrix** (1/3/5/10% loss, bursts, 50/100/150 ms RTT, jitter, 1/3/5/10 Mbit/s caps; time-to-first-frame, freeze duration, PLI/keyframe rate, bitrate/fps reaction time, recovery fraction, audio health): proxy and model are runnable, but no live client/loopback run was executed here. Requires a live client + server relay (or two clients) and OS-level netem/proxy routing of UDP 8444.
- **Multi-viewer / heterogeneous-link runs** (separate processes/hosts, one capped viewer beside 1080p, 1/2/5/10 viewers; median/worst fps, publisher/server CPU, egress): only the derived single-stream model is reported.
- **Per-platform CPU/power and pipeline latency breakdown** (capture→convert→encode→packetize→network→depacketize→decode→present): only ffmpeg software encode/decode stages measured on macOS arm64 (Apple M5); Windows x64 and Linux Wayland/X11, GUI/capture, client role mixing, and power are unmeasured.
- **A/V offset and drift over 10–30 minutes through OS capture** and through the app (ticket 11 hooks): fixture and analyzer are provided and self-tested on synthetic signals only; no live capture was recorded.
- **Capture/platform matrix** (native Windows/X11, portals, permission denial, source closure, 4K/60, HDR/wide-gamut, cursor overlay, DPI, packaged updates): untouched by this harness and still open in ticket 12.
- **Hardware encoders** (VideoToolbox/Media Foundation/VAAPI/NVENC H.264/HEVC/AV1), packaged size, and licensing decision (AVC/HEVC patent pools): not measured; requires human/licensing decision.
- **Longer/live content and color:** 2 s static-ish fixtures, one OCR crop per fixture, BT.601 8-bit 4:2:0 only; scrolling, 4:4:4, 10-bit/HDR, BT.709 input mismatch, and audio/video coupling under loss remain unmeasured.

## Result files
- `screen-baseline.json` — 196 measured rows (production targets), environment, reference OCR, full per-clip metrics.
- `screen-baseline-lowrate.json` — 196 measured rows at 0.25× preset targets.
- `recovery-model.json` — offline loss/PLI/keyframe/NACK model on a real VP8 stream.
- `netem-selftest.json` — UDP impairment proxy loopback self-test.
- `avsync-selftest.json` — synthetic A/V sync analyzer self-test.
- `avsync-fixture-check.json` — self-check of generated 30 s flash.mov analyzed back.

