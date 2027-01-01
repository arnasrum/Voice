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
- [x] A/V offset and drift measurement over 10–30 minutes (visual flash/clap
  through OS capture), including [11](11-audio-video-sync.md) once implemented.
  (Completed 600 s local OS playback/capture run: 60/60 pulses, mean 45.99 ms,
  p50 44.91 ms, p95 52.28 ms, drift 0.15 ms/min, first→last 10.64 ms; scope is
  ffplay/CoreAudio → ScreenCaptureKit PTS, not app relay/network.)
- [ ] Capture/platform matrix: native Windows/X11, portals, permission denial,
  source closure, 4K/60, HDR/wide-gamut, cursor, DPI, packaged updates.

## Notes

- Starting evidence and exact instrumentation suggestions are in
  `../streaming-research/video.md` section 7 and issue 07 verification notes.
- Gate for codec tickets [13](13-codec-evaluation.md), simulcast/SVC, and further
  loss-recovery tuning.

## Comments

- **2027-01-01 — live 10-minute macOS OS-capture A/V baseline measured.** Ran
  `caffeinate -dimsu python3 scripts/screen-quality/live_avsync.py --duration 600 --first 5 --interval 10 --fps 30 --capture-fps 60 --out .scratch/screen-share/baseline/avsync-live-macos.json --md .scratch/screen-share/baseline/avsync-live-macos.md`
  with system output temporarily unmuted (restored to muted/volume 0 after).
  Host: Apple M5, macOS 27.3.1, main display 3024×1964 Retina, capture 1512×982
  at 60 fps (18,329 complete frames over 604.16 s). Stimulus: fullscreen ffplay
  756×490@30 H.264/AAC, 60 flash/click pulses every 10 s (100 ms white flash +
  30 ms 1 kHz click). Result: 60/60 pulses matched, both visual and audio
  detectors verified (luma 0.04→238.333; audio peak −1.3 dBFS); offset
  (audio − video) mean **45.99 ms**, p50 **44.91 ms**, p95 **52.28 ms**,
  min 34.56 ms, max 52.39 ms, std 5.57 ms; drift **0.15 ms/min**, residual std
  5.55 ms, first→last 34.56→45.21 ms (**10.64 ms** over 590 s). Scope/limits:
  local OS playback/capture path only (ffplay/CoreAudio/ScreenCaptureKit PTS);
  excludes app relay/network, display scanout, speaker→mic, and glass-to-glass
  hardware. The per-pulse trace shows step changes of ~9–17 ms (player/display
  timing), not a monotonic drift. Baseline committed as
  `baseline/avsync-live-macos.{json,md}`.

- **2027-01-01 — live macOS ScreenCaptureKit tests verified.** With ScreenRecording permission granted on this host, ignored live tests passed:
  - `screen_capture::macos::tests::screen_capture_kit_enumerates_and_streams_a_frame` — real display capture, 1280×720 BGRA frame.
  - `screen_capture::macos::tests::screen_capture_kit_streams_screen_and_system_audio` — display + system audio from ScreenCaptureKit; `afplay /System/Library/Sounds/Ping.aiff` produced non-silent captured PCM (48 kHz stereo) alongside the display frame.
  - `voice::screen::encode::tests::live_macos_screen_capture_encodes_and_decodes` — 10 live captured 720p30 frames encoded with `Vp8Encoder` and decoded through libmpv. Debug-build encode timing was p50 60.5 ms / worst 71.0 ms (not release performance).
  These verify the macOS capture/audio/encode/decode stages live; network/multi-viewer loss and Windows/Linux/portal runtime remain open.

- **2027-01-01 — harness + measured baseline (screen-quality agent).** Added `scripts/screen-quality/` (`fixtures.py`, `bench.py`, `metrics.py`, `report.py`, `netem_proxy.py`, `recovery_model.py`, `avsync.py`) and `.scratch/screen-share/baseline/` (`screen-baseline.md`, `screen-baseline.json`, `screen-baseline-lowrate.json`, `recovery-model.json`, `netem-selftest.json`, `avsync-selftest.json`, `avsync-fixture-check.json`). Measured on macOS-arm64 (Apple M5), ffmpeg 9.1, libvpx 1.17.0, SVT-AV1 4.3.0, VMAF v1 (`vmaf_v1.0.16_5d0h`), tesseract 5.5.6: 7 deterministic fixtures × 1080p/720p × 15/30 fps × VP8 screen off/on/aggressive + VP9 default/screen + AV1 M8-screen/M12-RTC at production preset bitrates and at 0.25× targets (392 rows, 0 errors). VP8 screen mode changed OCR CER by 0 at production presets; VP9/AV1 removed the 720p small-text failures. Details, tables and the ticket 13 recommendation are in `baseline/screen-baseline.md`.
- **Still open / needs live hardware or separate runs:** the live lossy-network matrix (proxy and offline recovery model exist; live client/loopback run not executed), live multi-viewer/heterogeneous-link runs (only derived CPU/egress model), per-platform CPU/power/pipeline latency (only ffmpeg encode/decode on macOS arm64), live 10–30 min A/V offset/drift through OS capture (fixture/analyzer/synthetic self-test plus a MediaSync 10-minute simulation now exist: mean 79.45 ms vs 80 ms expected, worst 79.53 ms under 100 ppm skew and late audio spikes; live OS capture/playback still not run), and the capture/platform matrix (Windows/X11/portals/permission/4K/HDR/packaged updates).
- **2027-01-01 — live macOS OS-capture A/V sync harness; 10-min baseline blocked (screen-quality agent).** Added `scripts/screen-quality/avsync_macos.swift` and `scripts/screen-quality/live_avsync.py` (reusing `avsync.py`, extended with p50/p95 and first-vs-last offset stats). The harness generates a frame-aligned H.264/AAC (or PCM) flash/click clip, plays it fullscreen via `ffplay -fs` on the main display, captures display + system audio with ScreenCaptureKit using CMSampleBuffer PTS, verifies visual luma flash + non-silent audio, and reports per-pulse offsets/drift. Reproduce with `caffeinate -dimsu python3 scripts/screen-quality/live_avsync.py --duration 600 --first 5 --interval 10 --fps 30 --capture-fps 60 --out .scratch/screen-share/baseline/avsync-live-macos.json --md .scratch/screen-share/baseline/avsync-live-macos.md`. Short live runs (15–30 s, 5 pulses, 60 fps capture) produced ~46–58 ms audio-minus-video offset with <0.1 ms within-run spread, luma 0.04→238.33 and audio peak −1.3 dBFS; these were prototype runs only and their temporary raw/output files were not saved. The 10-minute live run was attempted and failed at 108 s (`Clamshell Sleep` turned the display off; SCK error “Failed to find any displays or windows to capture”); no raw artifact survived, so no live baseline JSON/Markdown was added. The 10–30 min live A/V checkbox remains open pending an awake main display; scope is local OS playback/capture only (no app relay/network/glass-to-glass).
- **2027-01-01 — codec/hardware harness extension: equal-bitrate VP9 sweep + macOS arm64 VideoToolbox platform evidence (codec/hardware agent).** Extended `scripts/screen-quality/bench.py` with opt-in `HARDWARE_VARIANTS` (`h264_videotoolbox`, `hevc_videotoolbox`; default 7-variant software baseline unchanged), `encode_probe_kbps`, and optional per-row `decode_hw` (`-hwaccel videotoolbox`); added `scripts/screen-quality/codec_sweep.py` and `scripts/screen-quality/hardware_encoders.py`. New artifacts: `.scratch/screen-share/baseline/codec-sweep.json`/`.md` (84 rows, 0 errors) and `hardware-encoders.json`/`.md` (56 rows, 0 errors, plus steady-state cost and rate-control probes). Reproduce:
  - `python3 scripts/screen-quality/codec_sweep.py --out .scratch/screen-share/baseline/codec-sweep.json --md .scratch/screen-share/baseline/codec-sweep.md`
  - `python3 scripts/screen-quality/hardware_encoders.py --out .scratch/screen-share/baseline/hardware-encoders.json --md .scratch/screen-share/baseline/hardware-encoders.md`
  - Results for the platform/power/latency item: macOS arm64 only, ffmpeg CLI encode/decode stages (capture→convert→encode→packetize→network→depacketize→decode→present is still not end-to-end measured). 1080p30 VideoToolbox encode wall 7.5 ms/f (H.264, CPU 2.7 ms/f) / 6.1 ms/f (HEVC, CPU 2.6) vs steady-state VP8 10.3 / VP9 6.7 ms/f on the 1080p30 video probe; software decode 1.9/2.1 ms/f vs `-hwaccel videotoolbox` 5.1/5.1 ms/f on 2 s clips; hardware decode CPU lower (0.83–0.86 vs 2.0–2.6 CPU ms/f) but wall slower. Power is unmeasured (`sudo -n powermetrics -n 1 -i 500 --samplers cpu_power` requires a password on this host). Packaged size: no rebuilt bundle; measured current `dist/Voice-0.21.0.zip` 34.28 MiB, `target/release/voice-client` 79.52 MiB, libvpx 1.67 MiB, libmpv 4.54 MiB, libavcodec 9.43 MiB (already links VideoToolbox); VideoToolbox is a system framework (no added dylib). Windows x64 / Linux Wayland/X11 hardware encoders and pipeline/capture stages remain unmeasured, so the per-platform CPU/power/pipeline checkbox stays open.
