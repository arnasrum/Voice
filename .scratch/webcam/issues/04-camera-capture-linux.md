# 04: Linux camera capture

Status: ready-for-agent
Blocked by: 01, 05
Spec: [Webcam video](../spec.md)

**What to build:** Linux camera capture through the XDG desktop camera portal
and PipeWire where available, with V4L2 as the direct-device path when the
portal is unavailable or the desktop has no portal. Permission and device
selection must remain explicit; no silent fallback between methods.

- [ ] Portal path requests camera access, opens the PipeWire remote, enumerates
  and streams frames with capture timestamps, and handles portal-side stop or
  device removal.
- [ ] Direct V4L2 path enumerates devices/formats, negotiates the encode target,
  and reports busy/permission failures clearly.
- [ ] Cancel, denial, and unavailable portal/device paths send no frames and
  keep voice usable; stop releases resources promptly.
- [ ] Verify natively on Wayland and X11 distributions (at least wlroots and
  GNOME/KDE portal if available), documenting supported desktops and packages.

## Notes

- Portal/capture details: `../streaming-research/webcam.md` section 2.1.
- Existing reference seam: `crates/client/src/screen_capture/linux.rs`.
