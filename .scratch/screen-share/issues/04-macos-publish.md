# 04 — Share a display or window on macOS

Status: resolved
Blocked by: 03
Spec: [Screen sharing](../spec.md)

Use ScreenCaptureKit through the current GPUI capture interface where it fits. Add client VP8 encoding, pacing, keyframe feedback, and the persistent sharing controls. Keep OS capture behind the sender interface that Windows and Linux will also use.

- [x] Explicitly choose one display/window; cancel and denied permission send no frames and tell users how to recover.
- [x] Share/stop keeps chat and voice usable across navigation. Native source close, system stop, membership removal, and disconnect stop capture and do not resume automatically.
- [x] Verify two native clients through a GPU-less localhost server, including readable text at the target resolution, keyboard operation, and audio during share.

## Answer

macOS publishing uses ScreenCaptureKit behind `screen_capture` and a libvpx VP8 encoder behind `voice/screen/encode.rs` (a small C shim compiled and linked by `build.rs`). macOS builds now require `libvpx`; the local development guide and macOS release workflow install it. The publisher starts only after the server confirms the share, packetizes VP8 into RTP with the share-id extension, forces keyframes on start and PLI/FIR, and re-encodes the last frame every two seconds as a keepalive. Capture, encoder, and RTCP tasks stop and drop on Stop, window closure, stream stop, membership loss, disconnect, or session teardown, and a failed or stopped share never resumes on its own. Window sources are rechecked every two seconds, and shareable-content queries include off-screen windows so an occluded window is not mistaken for a closed one.

The call strip's screen icon opens a display/window picker. Cancel and Escape close it and restore focus; permission and declined errors map to recovery instructions, and publisher failures stay visible even after the server confirms the share stopped. Picker rows, Share, Stop sharing, Watch, Stop watching, and Cancel are tab stops and handle Enter/Space explicitly. Sharing lives on the active call, so switching channels or servers leaves capture and viewing running.

Verification:
- `cargo fmt --all -- --check` — passed.
- `cargo check --workspace --all-targets --offline` — passed with no warnings.
- `cargo test -p voice-client --offline` — 289 passed, 3 ignored (manual fixtures).
- Clean Debian bookworm container: `cargo check -p voice-client --all-targets --locked` — passed with no warnings (non-macOS capture/encoder stubs).
- Real end-to-end fixture (`client_publishes_screen_to_a_viewer`, ignored): fresh PostgreSQL, stock `voice-server`, TLS proxy, and two real client voice sessions with audio initialized. The display run produced a decoded 1662×1080 viewer frame; the window run produced 1742×1080 and survived 2.4 seconds across the source check and keepalive (viewer kept watching with a frame). Saved PNGs showed readable text and correct colors, stopping cleared share/watch state, and both sessions stayed connected.
- Rendered GPUI tests cover picker loading/denied/empty states, compact layout, Escape/cancel/focus restore, keyboard share + Tab/Enter source selection, share start/stop, remote end/errors, and persistence across server navigation.

Not verified interactively: a manually clicked GUI window (event injection into the shipped app is unavailable in this environment), the macOS menu-bar Stop Sharing action, physically closing a shared window mid-stream, and a live System Settings permission denial; those paths are covered by the stream delegate, source polling, and unit/rendered tests. The end-to-end run used two client voice sessions in the fixture process rather than two separately launched GUI processes, and it did not measure audio levels while sharing (voice remained connected). Windows and Linux publishing remain tickets 05 and 06.
