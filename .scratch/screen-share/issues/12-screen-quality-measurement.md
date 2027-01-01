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
- [ ] UI fixture benchmark (small dark/light text, code editor, terminal, PDF,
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
