# 07: Verify camera streaming in packaged releases

Status: ready-for-human
Blocked by: 02, 03, 04, 06
Spec: [Webcam video](../spec.md)

**What to build:** End-to-end release evidence for camera streaming matching
the screen-share verification discipline.

- [ ] Native publish and watch on macOS, Windows, and Linux (Wayland and X11),
  including packaged codec dependencies and app permissions/entitlements.
- [ ] Permission deny/cancel, no camera, device hot-unplug, camera busy, and
  source/portal stop all send/stop cleanly without affecting audio or screen
  share.
- [ ] Old client/new server and new client/old server compatibility; mixed
  camera/screen/audio calls; revoked membership and channel archive.
- [ ] Measure client CPU/GPU, server CPU/egress, and audio health for 1:1 and
  group calls (1, 2, 4, 8 cameras) alongside bitrate, resolution, and fps.
- [ ] Measure lip-sync offset under clean, jittery, and lossy links; publish
  supported platforms, bandwidth/egress expectations, and user instructions
  only after native checks pass.
- [x] Document that there is no in-app background blur/effects in v0 and what
  the OS provides (macOS system video effects, Windows Studio Effects; Linux
  none by default). Documented in `docs/local-development.md` and the webcam
  spec; no in-app effects are implemented.

## Comments

- **2027-01-01 — code landed, verification not complete.** Full client/server suites pass (464/122), but native packaged camera permission/device/hot-plug testing, Windows/Linux builds and runtime capture, multi-party camera load, and glass-to-glass lip-sync measurements have not been run.

## Notes

- Egress budget: `../streaming-research/webcam.md` section 7.
