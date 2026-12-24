# 05 — Share a display or window on Windows

Status: ready-for-agent
Blocked by: 04
Spec: [Screen sharing](../spec.md)

Integrate Windows Graphics Capture and its native picker behind the existing client sender interface; reuse the VP8 encode and session flow. Build and test the shipped Windows x64 package, not just a cross-target check.

- [ ] Native picker cancellation, permission/capability failure, window closure, and OS stop are safe and understandable.
- [ ] No display fallback without consent; stop releases capture promptly.
- [ ] Verify Windows-to-macOS and macOS-to-Windows over voice, including the packaged codec dependencies.

## Implementation notes — native Windows verification blocked

Implemented the Windows sender behind the existing capture seam:

- `screen_capture/windows.rs` opens the native `GraphicsCapturePicker` on a dedicated WinRT MTA thread with a hidden owner window, maps cancellation to no frames/no share, and maps capability/permission failures to actionable messages. In-app Cancel/Escape and call teardown request picker cancellation.
- Capture runs through Windows Graphics Capture (`windows-capture` 1.5, already in the workspace lock) with D3D11 BGRA readback, a latest-frame mailbox, a 15 fps scaler/pump (WGC `MinUpdateInterval` requested when supported), and bounded event delivery. Window/stream close and handler failures stop the share without ending voice. Stopping posts `WM_QUIT` without blocking the single-threaded worker runtime.
- `native_screen_picker` UI mode treats the picker result as final: a selected source starts sharing immediately, cancellation closes silently and restores Share focus, and errors remain in the picker panel with Cancel/Escape.
- Windows builds compile the libvpx C wrapper and statically link vcpkg `libvpx:x64-windows-static-md`; `scripts/get-windows-libvpx.ps1` and the Windows CI/release jobs install it. README still advertises macOS sharing only until native Windows verification passes.

Verification completed on this macOS host (2026-12-24):

- `cargo fmt --all -- --check` — passed.
- `cargo check --workspace --all-targets --offline` — passed with no warnings.
- `cargo test -p voice-client --offline` — 292 passed, 3 ignored (including shared BGRA scaling tests and rendered native-picker success/cancel/error flow).
- Clean Debian bookworm container: `cargo check -p voice-client --all-targets --target x86_64-pc-windows-gnu --locked` — passed (Windows code type-checked; not the MSVC package).
- Clean Debian bookworm container: `cargo check -p voice-client --all-targets --locked` — passed (Linux host path).
- `sh scripts/tests/package-windows` — passed.
- Independent review completed; findings on picker cancellation, frame-rate/latest-frame loss, vcpkg guidance, and teardown race were fixed.

Blocked acceptance checks (ticket left unresolved):

- The shipped Windows x64 MSVC package was not built or linked here (no Windows host/VM, no MSVC/Windows SDK/libmpv MSVC import environment), and `scripts/get-windows-libvpx.ps1` was not executed (no PowerShell).
- No native Windows runtime is available, so Windows↔macOS voice share/watch, the Graphics Capture picker, window closure/OS stop, packaged codec dependencies, and Windows CPU behavior remain unverified. The checklist stays open.
