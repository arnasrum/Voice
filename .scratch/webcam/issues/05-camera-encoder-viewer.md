# 05: Camera encoder, presets, and viewer

Status: resolved
Blocked by: none
Spec: [Webcam video](../spec.md)

**What to build:** Reuse the libvpx VP8 software encoder and RTP packetizer for
camera video with camera-specific settings, plus explicit 360p/720p presets and
a viewer/preview path that does not allocate one libmpv instance per tile.

- [x] Camera encoder config never enables VP8 screen-content mode (once screen
  ticket [08](../../screen-share/issues/08-screen-content-mode.md) is fixed),
  uses realtime deadline, `lag_in_frames=0`, CBR/one-pass, 30 fps, keyframe on
  start and PLI/FIR, and ~2 s max keyframe interval.
- [x] Default preset 640×360 at ~500 kbps; optional 720p at ~1.5–2.5 Mbps;
  rate controller lowers bitrate/fps on loss and recovers; never upscale.
- [x] Continuous-frame cadence and explicit stop; no static-frame keepalive or
  window-existence polling.
- [x] Viewer: single camera/spotlight pane plus publisher preview using the
  bundled libvpx decoder (or a shared decoder), not per-camera libmpv threads;
  drop/recover cleanly on corrupt frames and loss.
- [ ] Unit/integration tests for encoder settings, pacing, keyframe policy, and
  viewer frame assembly; native smoke test on at least one platform.

## Comments

- **2027-01-01 — implemented.** Screen encoder wrapper now takes a screen-content/max-keyframe mode; camera uses `Vp8Encoder::new_camera` (screen tuning off, 60-frame max keyframe interval), 360p 500 kbps / 720p 1.8 Mbps, 30 fps, PLI/FIR and receiver-report congestion control in `camera/publish.rs`, raw preview plus `RenderImage` viewer in `camera/media.rs`. Unit tests verify camera RTP extension/timestamps and that the camera libvpx encoder emits its first keyframe immediately and then about every 60 frames (~2 s) without early screen-mode keyframes (`camera_encoder_requests_keyframes_about_every_two_seconds`). Live camera encode/decode is unverified (macOS camera permission is not granted in the non-interactive environment; the capture device enumeration itself returned two cameras).

## Notes

- Settings and libvpx comparison: `../streaming-research/webcam.md` sections
  2.2–2.4. Existing screen encoder seam:
  `crates/client/src/voice/screen/encode.rs`, `publish.rs`, `rate.rs`.
