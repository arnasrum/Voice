# 12: Measure screen-share quality, loss recovery, and A/V sync

Status: ready-for-agent
Blocked by: none
Spec: [Screen sharing](../spec.md)

**What to build:** Replace the single-host manual capture-verification numbers
with a repeatable harness that gates screen changes. Cover network impairment,
multi-viewer scale, readable-text quality, CPU/egress, and audio/video offset.

- [ ] Lossy-network matrix (1/3/5/10% loss, bursts, 50/100/150 ms RTT, jitter,
  and bandwidth caps) measuring time-to-first-frame, freeze duration, PLI and
  keyframe rate, bitrate/fps reaction time, recovery fraction, and audio health.
- [x] UI fixture benchmark (small dark/light text, code editor, terminal, PDF,
  syntax colours, video, cursor motion) at 1080p/720p and 15/30 fps with
  VMAF v1, SSIM/PSNR, OCR character error rate, and screenshot diff; compare VP8
  screen mode off/on and later codecs; record BT.601/BT.709 colour handling.
- [ ] Multi-viewer and heterogeneous-link runs (separate processes/hosts; one
  capped viewer beside a 1080p viewer) recording median/worst fps, CPU, and
  server egress.
- [ ] Per-platform CPU/power and pipeline latency breakdown (capture→convert→
  encode→packetize→network→depacketize→decode→present), including macOS arm64,
  Windows x64, Linux Wayland/X11.
- [ ] A/V offset and drift measurement over 10–30 minutes (visual flash/clap
  through OS capture), including [11](11-audio-video-sync.md) once implemented.
- [ ] Capture/platform matrix: native Windows/X11, portals, permission denial,
  source closure, 4K/60, HDR/wide-gamut, cursor, DPI, packaged updates.

## Notes

- Starting evidence and exact instrumentation suggestions are in
  `../streaming-research/video.md` section 7 and issue 07 verification notes.
- Gate for codec tickets [13](13-codec-evaluation.md), simulcast/SVC, and further
  loss-recovery tuning.

## Comments

- **2027-01-01 — harness + measured baseline (screen-quality agent).** Added `scripts/screen-quality/` (`fixtures.py`, `bench.py`, `metrics.py`, `report.py`, `netem_proxy.py`, `recovery_model.py`, `avsync.py`) and `.scratch/screen-share/baseline/` (`screen-baseline.md`, `screen-baseline.json`, `screen-baseline-lowrate.json`, `recovery-model.json`, `netem-selftest.json`, `avsync-selftest.json`, `avsync-fixture-check.json`). Measured on macOS-arm64 (Apple M5), ffmpeg 9.1, libvpx 1.17.0, SVT-AV1 4.3.0, VMAF v1 (`vmaf_v1.0.16_5d0h`), tesseract 5.5.6: 7 deterministic fixtures × 1080p/720p × 15/30 fps × VP8 screen off/on/aggressive + VP9 default/screen + AV1 M8-screen/M12-RTC at production preset bitrates and at 0.25× targets (392 rows, 0 errors). VP8 screen mode changed OCR CER by 0 at production presets; VP9/AV1 removed the 720p small-text failures. Details, tables and the ticket 13 recommendation are in `baseline/screen-baseline.md`.
-- **Still open / needs live hardware or separate runs:** the live lossy-network matrix (proxy and offline recovery model exist; live client/loopback run not executed), live multi-viewer/heterogeneous-link runs (only derived CPU/egress model), per-platform CPU/power/pipeline latency (only ffmpeg encode/decode on macOS arm64), live 10–30 min A/V offset/drift through OS capture (fixture/analyzer/synthetic self-test plus a MediaSync 10-minute simulation now exist: mean 79.45 ms vs 80 ms expected, worst 79.53 ms under 100 ppm skew and late audio spikes; live OS capture/playback still not run), and the capture/platform matrix (Windows/X11/portals/permission/4K/HDR/packaged updates).
- **2027-01-01 — codec/hardware harness extension: equal-bitrate VP9 sweep + macOS arm64 VideoToolbox platform evidence (codec/hardware agent).** Extended `scripts/screen-quality/bench.py` with opt-in `HARDWARE_VARIANTS` (`h264_videotoolbox`, `hevc_videotoolbox`; default 7-variant software baseline unchanged), `encode_probe_kbps`, and optional per-row `decode_hw` (`-hwaccel videotoolbox`); added `scripts/screen-quality/codec_sweep.py` and `scripts/screen-quality/hardware_encoders.py`. New artifacts: `.scratch/screen-share/baseline/codec-sweep.json`/`.md` (84 rows, 0 errors) and `hardware-encoders.json`/`.md` (56 rows, 0 errors, plus steady-state cost and rate-control probes). Reproduce:
  - `python3 scripts/screen-quality/codec_sweep.py --out .scratch/screen-share/baseline/codec-sweep.json --md .scratch/screen-share/baseline/codec-sweep.md`
  - `python3 scripts/screen-quality/hardware_encoders.py --out .scratch/screen-share/baseline/hardware-encoders.json --md .scratch/screen-share/baseline/hardware-encoders.md`
  - Results for the platform/power/latency item: macOS arm64 only, ffmpeg CLI encode/decode stages (capture→convert→encode→packetize→network→depacketize→decode→present is still not end-to-end measured). 1080p30 VideoToolbox encode wall 7.5 ms/f (H.264, CPU 2.7 ms/f) / 6.1 ms/f (HEVC, CPU 2.6) vs steady-state VP8 10.3 / VP9 6.7 ms/f on the 1080p30 video probe; software decode 1.9/2.1 ms/f vs `-hwaccel videotoolbox` 5.1/5.1 ms/f on 2 s clips; hardware decode CPU lower (0.83–0.86 vs 2.0–2.6 CPU ms/f) but wall slower. Power is unmeasured (`sudo -n powermetrics -n 1 -i 500 --samplers cpu_power` requires a password on this host). Packaged size: no rebuilt bundle; measured current `dist/Voice-0.21.0.zip` 34.28 MiB, `target/release/voice-client` 79.52 MiB, libvpx 1.67 MiB, libmpv 4.54 MiB, libavcodec 9.43 MiB (already links VideoToolbox); VideoToolbox is a system framework (no added dylib). Windows x64 / Linux Wayland/X11 hardware encoders and pipeline/capture stages remain unmeasured, so the per-platform CPU/power/pipeline checkbox stays open.
