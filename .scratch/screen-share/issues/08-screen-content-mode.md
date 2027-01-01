# 08: Enable VP8 screen-content mode

Status: resolved
Blocked by: none
Spec: [Screen sharing](../spec.md)

**What to build:** The VP8 encoder wrapper intended to enable libvpx's
screen-content tuning but guarded the call with `#ifdef VP8E_SET_SCREEN_CONTENT_MODE`.
In libvpx that name is an enum constant, not a macro, so the preprocessor always
removed the call. Guard with `VPX_CTRL_VP8E_SET_SCREEN_CONTENT_MODE` and fail
encoder creation if the control is rejected.

- [x] The control is compiled when libvpx exposes it and returns `VPX_CODEC_OK`.
- [x] Encoder construction fails with a clear error if the control fails.
- [x] `cargo test -p voice-client --offline voice::screen` passes.

## Implementation notes

- `crates/client/src/voice/screen/encode/vpx_wrapper.c:77-84` now checks
  `VPX_CTRL_VP8E_SET_SCREEN_CONTENT_MODE`; the enum value itself is
  `VP8E_SET_SCREEN_CONTENT_MODE` (libvpx `vpx/vp8cx.h:330`, macro at `:1030`).
- Verified statically against the installed Homebrew libvpx header and by
  rebuilding and running the client screen encoder tests.
- Camera encoding (webcam ticket 05) must not reuse this screen encoder mode.
