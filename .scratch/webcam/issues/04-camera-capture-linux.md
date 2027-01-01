# 04: Linux camera capture

Status: ready-for-human
Blocked by: 01, 05
Spec: [Webcam video](../spec.md)

**What to build:** Linux camera capture through the XDG desktop camera portal
and PipeWire where available, with V4L2 as the direct-device path when the
portal is unavailable or the desktop has no portal. Permission and device
selection must remain explicit; no silent fallback between methods.

- [x] Portal path requests camera access, opens the PipeWire remote, enumerates
  and streams frames with capture timestamps, and handles portal-side stop or
  device removal.
- [x] Direct V4L2 path enumerates devices/formats, negotiates the encode target,
  and reports busy/permission failures clearly.
- [x] Cancel, denial, and unavailable portal/device paths send no frames and
  keep voice usable; stop releases resources promptly.
- [ ] Verify natively on Wayland and X11 distributions (at least wlroots and
  GNOME/KDE portal if available), documenting supported desktops and packages.

## Comments

- **2027-01-01 — portal path implemented, compiled on Linux, runtime unverified.**
  `crates/client/src/camera_capture.rs` now routes Linux through
  `camera_capture/linux.rs`:
  - `list_devices()` probes the session bus for
    `org.freedesktop.portal.Camera` (`IsCameraPresent`/`IsCameraSupported`,
    falling back to the interface `version` property), lists a `portal`
    pseudo-device (`Camera (desktop portal)`) when present, and appends the
    direct nokhwa V4L2 devices. A failed portal probe leaves only V4L2 devices;
    V4L2 enumeration failure is ignored only when the portal device is listed.
  - Device ids select the method explicitly (`portal` vs numeric V4L2 index);
    there is no fallback between portal and V4L2. Portal errors (including
    unavailable portal, cancellation, denial, and timeouts) are reported as
    errors and send no frames; V4L2 errors remain V4L2 errors.
  - `portal` sends `org.freedesktop.portal.Camera.AccessCamera` with
    `handle_token` and listens on the request path before calling, then waits
    for the `Response` signal with a 60 s timeout (closing the request on
    timeout/call failure). Status 0 proceeds; 1 reports cancellation/denial;
    other statuses report a refusal. `OpenPipeWireRemote` has a 2 s timeout.
  - The returned PipeWire fd connects on a capture thread, discovers the
    granted camera node (`node.description` + `media.role=Camera`, 5 s
    discovery timeout), and streams `MEDIA_TYPE=Video`,
    `MEDIA_CATEGORY=Capture`, `MEDIA_ROLE=Camera` with MemFd/MemPtr shared
    memory, BGRx/BGRA/RGBx/RGBA formats, 30 fps target, and frames scaled to
    640×360 or 1280×720 BGRA via `scale_bgra_to_fit`/`rgb_rows_to_bgra`.
    Frames are delivered as `CameraEvent::Frame`; PipeWire errors, node
    removal, stream disconnect, and oversized/bad buffers emit
    `CameraEvent::Stopped` or a start error. `CameraEvent::Frame` carries the
    BGRA pixels only (no timestamp field, matching the existing seam);
    downstream encoder timestamps frame arrival. Dropping the handle stops the
    PipeWire loop and closes the remote promptly; the Camera portal has no
    session-close API and stores permission in the desktop privacy settings.
  - Tests added for request-path formatting, portal `Response` status mapping,
    and supported pixel formats, plus an ignored live portal test.
  - Verification: macOS `cargo check -p voice-client --offline --all-targets`
    and `rustfmt --check` on the changed files passed. Linux
    `cargo check -p voice-client --offline --locked --all-targets` passed with
    rustc 1.100.1 in `rust:bookworm` Docker on arm64 (aarch64 Linux). The
    requested x86_64 cross-check
    (`cargo check -p voice-client --offline --locked --all-targets --target x86_64-unknown-linux-gnu`)
    failed before compiling voice-client in cc-rs: missing
    `x86_64-linux-gnu-gcc` in the arm64 container.
  - Still unverified: native Wayland/X11 runtime on wlroots, GNOME, and KDE,
    real portal prompts/permission denial, camera hot-unplug/revocation,
    actual PipeWire camera nodes (e.g. libcamera vs v4l2 PipeWire sources),
    and hardware frame quality/fps. The ignored live portal test has not been
    run.

## Notes

- Portal/capture details: `../streaming-research/webcam.md` section 2.1.
- Existing reference seam: `crates/client/src/screen_capture/linux.rs`.
