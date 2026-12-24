# 06 — Share a display or window on Linux

Status: ready-for-agent
Blocked by: 04
Spec: [Screen sharing](../spec.md)

Integrate the ScreenCast desktop portal and PipeWire for Wayland; verify the portal path on X11. If the test matrix requires a separate X11 adapter, keep the same picker/consent and stop semantics. Reuse the VP8 encode and session flow.

- [ ] Supported desktops can pick and share through the intended adapter; canceled, denied, and unavailable portal paths send nothing and keep voice available.
- [ ] Source loss and portal stop release capture promptly; no silent fallback to full-display capture.
- [ ] Verify both Wayland and X11 behavior with a native viewer and document required packages and any unsupported desktop environment.
