# 05 — Share a display or window on Windows

Status: ready-for-agent
Blocked by: 04
Spec: [Screen sharing](../spec.md)

Integrate Windows Graphics Capture and its native picker behind the existing client sender interface; reuse the VP8 encode and session flow. Build and test the shipped Windows x64 package, not just a cross-target check.

- [ ] Native picker cancellation, permission/capability failure, window closure, and OS stop are safe and understandable.
- [ ] No display fallback without consent; stop releases capture promptly.
- [ ] Verify Windows-to-macOS and macOS-to-Windows over voice, including the packaged codec dependencies.

## Implementation notes — native Windows capture verified; picker/e2e blocked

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

Additional native verification on GitHub `windows-latest` (2026-12-25):

- Added `graphics_capture_delivers_a_scaled_frame_from_a_window` in `screen_capture/windows.rs`. It creates a visible 1280x720 red Win32 test window, builds a Graphics Capture item, uses the same `SelectedItem`/primary-monitor path as the native picker, runs the production `run_capture` D3D11 BGRA capture + mailbox + 15 fps scaler, waits for a 640x360 tightly packed BGRA frame with red pixels, and verifies bounded shutdown with `WM_QUIT`.
- Added `closing_the_shared_window_stops_capture`: after a native captured frame arrives, it destroys the shared test window and asserts a `Stopped` event with a closed/stopped reason and clean capture-thread exit.
- Added the tests to the `windows-check` CI job with a bounded teardown and a 30-minute job timeout, and made `scripts/get-windows-mpv.ps1 -WriteEnvironment` add the libmpv directory to `GITHUB_PATH` so the test executable can load `libmpv-2.dll`.
- Native Windows CI run [51760575614](https://github.com/arnasrum/Voice/actions/runs/51760575614) passed: `Check Windows test targets`, `Run Windows capture test` (`1 passed`), and `Build Windows client` (MSVC, vcpkg libvpx, libmpv).
- Native Windows CI run [51763829247](https://github.com/arnasrum/Voice/actions/runs/51763829247) passed: `Run Windows capture tests` (`2 passed` in 1.18 s: scaled frame and window closure) and `Build Windows client` (MSVC, vcpkg libvpx, libmpv).
- An independent review found the tests use the production monitor item type and exercise real downscaling and bounded teardown; its only remaining caveat is that they do not automate the OS picker UI or full cross-OS publishing.
- Attempting to automate the native `GraphicsCapturePicker` on the hosted runner failed before cancellation with `0x00000000`; the interactive OS picker dialog cannot be reliably driven there, so picker cancellation and permission denial remain manual checks.
- Added `picker_errors_are_actionable` covering `ACCESS_DENIED` permission messaging, cancellation HRESULTs, and zero-HRESULT picker failures. Zero HRESULT now reports that the Windows screen picker is unavailable in the current desktop session instead of showing "The operation completed successfully." Native Windows CI run [51790615635](https://github.com/arnasrum/Voice/actions/runs/51790615635) passed with all screen-capture tests, the error-mapping test, and the Windows client build.

- Fixed the Windows VP8 encoder gate: `voice/screen/encode.rs` had excluded Windows, so sharing would fail at publish time despite the vcpkg libvpx wiring. Windows now uses the same libvpx wrapper as macOS/Linux.
- Added Windows CI codec tests (`voice::screen::encode::tests`: BGRA→I420 conversion and VP8 encode + libmpv decode) and a release packaging smoke test that builds the release exe, packages the Windows zip, removes the development libmpv directory from PATH, extracts the zip, and launches the bundled exe to confirm `libmpv-2.dll` resolves.
- Native Windows CI run [51803628790](https://github.com/arnasrum/Voice/actions/runs/51803628790) passed on branch `ticket-05-windows-verify` (17m51s Windows job): 3 capture tests passed, 2 screen codec tests passed, release Windows client built, and packaged zip smoke test passed; Linux workspace job passed.

Blocked acceptance checks (ticket left unresolved):

- Window closure and packaged client startup/codec loading are now covered by native CI; native picker dialog cancellation, permission/`ACCESS_DENIED`, OS-initiated stop, and interactive packaged sharing remain unverified.
- Full Windows↔macOS voice share/watch through the native picker and Windows CPU/audio measurements remain unverified.
- The checklist stays open; this ticket is not yet closed.
