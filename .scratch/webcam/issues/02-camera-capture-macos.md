# 02: macOS camera capture

Status: ready-for-human
Blocked by: 01, 05
Spec: [Webcam video](../spec.md)

**What to build:** A native AVFoundation camera backend behind a camera capture
seam parallel to `crates/client/src/screen_capture.rs`: device enumeration,
permission request, format selection, frame delivery, rotation/mirroring
metadata, hot-plug, and clean stop.

- [ ] `Info.plist` includes `NSCameraUsageDescription` and the shipped app
  carries the camera entitlement; denied/restricted/unknown permission is
  explained and sends no frames.
- [x] Enumerate and select camera devices; choose a format matching the encode
  target; deliver BGRA/I420 frames with capture timestamps; handle device
  removal, app backgrounding, and another app owning the camera.
- [x] Never silently switch devices or auto-start capture; stop releases the
  device and camera indicator promptly.
- [ ] Native verification on Apple Silicon covering grant/deny, no camera,
  hot-plug, format negotiation, and rotation with an external/Continuity camera.

## Comments

- **2027-01-01 — implemented, hardware verification pending.** `crates/client/src/camera_capture.rs` uses nokhwa AVFoundation, requests `AVCaptureDevice` camera authorization, adds `NSCameraUsageDescription`, scales frames to 640×360/1280×720, and reports permission/device errors without silent fallback. Enumeration was exercised on this Apple Silicon machine: nokhwa returned `MacBook Pro Camera` (index 0) and `Arnas’s iPhone Camera` (index 1). Process camera authorization was still `NotDetermined` in the non-interactive test environment, so capture frames/permission grant/deny/hot-plug remain untested here; `scripts/package-macos` now adds `com.apple.security.device.camera` to signed hardened-runtime entitlements.

## Notes

- AVFoundation APIs and permission requirements:
  `../streaming-research/webcam.md` section 2.1.
- Existing reference seam: `crates/client/src/screen_capture/macos.rs`.
