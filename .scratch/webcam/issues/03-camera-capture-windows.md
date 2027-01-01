# 03: Windows camera capture

Status: ready-for-agent
Blocked by: 01, 05
Spec: [Webcam video](../spec.md)

**What to build:** A native Media Foundation camera backend behind the camera
capture seam: device enumeration, Source Reader format selection, frame
delivery with capture timestamps, hot-plug, and privacy-setting errors.

- [ ] Enable the required `windows` crate Media Foundation features; build and
  test the shipped Windows x64 package.
- [ ] Map `E_ACCESSDENIED` / privacy denials to a clear message pointing to
  Settings → Privacy → Camera; cancelled or unavailable capture sends no frames.
- [ ] Support format negotiation, device removal/replug, and prompt release on
  stop; no silent fallback to another device or capture API.
- [ ] Verify natively on Windows x64: permission denied, no device, hot-plug,
  camera-in-use error, and phone-link/Continuity-style non-USB devices.

## Notes

- Media Foundation APIs and privacy handling:
  `../streaming-research/webcam.md` section 2.1.
- Existing reference seam: `crates/client/src/screen_capture/windows.rs`.
