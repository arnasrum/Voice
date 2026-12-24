# 06 — Share a display or window on Linux

Status: ready-for-agent
Blocked by: 04
Spec: [Screen sharing](../spec.md)

Integrate the ScreenCast desktop portal and PipeWire for Wayland; verify the portal path on X11. If the test matrix requires a separate X11 adapter, keep the same picker/consent and stop semantics. Reuse the VP8 encode and session flow.

- [ ] Supported desktops can pick and share through the intended adapter; canceled, denied, and unavailable portal paths send nothing and keep voice available.
- [ ] Source loss and portal stop release capture promptly; no silent fallback to full-display capture.
- [ ] Verify both Wayland and X11 behavior with a native viewer and document required packages and any unsupported desktop environment.

## Implementation notes — Wayland verified headlessly; X11 blocked

Implemented:

- `screen_capture/linux.rs` integrates the `org.freedesktop.portal.ScreenCast` desktop portal over zbus: CreateSession, SelectSources (Monitor|Window, one source, portal-default cursor mode), Start, OpenPipeWireRemote, request/response handle tokens, cancellation by closing the active Request, and Session.Close/Closed handling. Errors map portal unavailability, denied permission, cancellation, and unsupported paths to user-readable messages.
- PipeWire capture runs on a dedicated thread with a bounded event channel: EnumFormat offers for BGRx/BGRA/RGBx/RGBA with no modifier and MemFd/MemPtr buffers (no DMA-BUF request), CPU decoding to BGRA, bilinear fit to the 1920x1080/15fps encoder target, 15 fps throttling, format/size/stride validation, stream/error/registry-removal handling, and thread-safe loop shutdown. The portal session watcher closes the session on stop and reports external portal closure as a stopped capture.
- Linux lists selected sources through the native portal flow (`native_screen_picker`), starts immediately after selection, and discards an unstarted selection when the picker result is ignored.
- `encode.rs` now enables the existing libvpx VP8 encoder on Linux; `build.rs` links libvpx via pkg-config there. CI, release workflow, and `docs/local-development.md` now install `libpipewire-0.3-dev`, `libclang-dev`, and `libvpx-dev` and document PipeWire/WirePlumber/xdg-desktop-portal and portal-backend requirements, plus the shared-memory-only limitation.

Verification completed:

- macOS host: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --offline` — pass, no warnings; `cargo test -p voice-client --offline` — 293 passed, 3 ignored.
- Clean Debian bookworm container: `cargo check -p voice-client --all-targets --locked` — pass, no warnings; Linux `encode::tests` (2) and `screen_capture::tests` (4) pass, including libvpx encode + libmpv VP8 decode.
- Real headless Wayland end-to-end in the container: Debian bookworm, Sway 1.7 (headless/Pixman), PipeWire 0.3.65, WirePlumber 0.4.13, xdg-desktop-portal 1.16.0, xdg-desktop-portal-wlr 0.7.0, foot terminal showing readable text. A test-only patch to xdg-desktop-portal-wlr removed its requirement for a DMA-BUF format on Pixman-only headless outputs; the production client code was unchanged.
  - `portal_captures_shared_memory_frames` passed: portal selection, PipeWire MemFd frames, scaled 1280x720 BGRA frame.
  - `client_publishes_screen_to_a_viewer` passed with two real voice sessions and audio against the real server + PostgreSQL + TLS proxy: VP8 RTP publisher→server→viewer, decoded 1280x720 frame (53,070 lit pixels), saved PNG inspected with readable text and correct colors, 2.4 s keepalive/source-check stability, stop cleared share/watch state, portal session closed, and both voice sessions stayed connected.
  - Repeated failure probes exercised SelectSources/Start rejection and error propagation without starting capture; normal stop closed the portal session promptly.

Blocked acceptance checks (ticket left unresolved):

- X11 is not natively verified. The headless container has no X11 compositor; xdg-desktop-portal-gtk does not implement ScreenCast, and running GNOME/KDE X11 backends needs a desktop compositor/session unavailable here. The client uses only the platform-neutral portal + PipeWire APIs, so no separate X11 adapter is expected unless testing finds one necessary.
- Interactive portal cancel/denied permission, compositor stop/source loss mid-share, and a real GNOME/KDE or DMA-BUF-only compositor were not verified natively. Rendered tests cover the native picker loading/cancel/error UI, and the portal/stream callbacks implement cancellation, denied/error, session-closed, stream-state, and registry-removal handling, but those paths still need the native desktop matrix.
- README still advertises macOS screen sharing only until Wayland/X11 desktop verification completes.
