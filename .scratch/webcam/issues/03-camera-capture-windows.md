# 03: Windows camera capture

Status: ready-for-human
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

## Comments

- **2027-01-01 — implemented, cross-checked, native runtime pending.** Same `camera_capture.rs` seam uses nokhwa Media Foundation on Windows. Cross-checked with `cargo check -p voice-client --all-targets --target x86_64-pc-windows-gnu` in a Debian `rust:bookworm` container using `gcc-mingw-w64-x86-64`, `g++-mingw-w64-x86-64`, `cmake`, and the public libvpx headers copied out of `/usr/include/vpx` into a neutral include dir (`VPX_INCLUDE_DIR=/opt/vpx-cross/include`, `VPX_LIB_DIR=/usr/lib/x86_64-linux-gnu`); the Windows cfg path compiled cleanly (3 pre-existing warnings in unrelated files). This validates Rust/type/build-script compilation only, not an MSVC link; native Windows camera permission (`E_ACCESSDENIED` mapping to Settings), Media Foundation format negotiation/hot-plug, and runtime capture remain unverified. `Cargo.toml` uses nokhwa's own Windows dependency features; the direct `windows` crate features were not changed.

## Notes

- Media Foundation APIs and privacy handling:
  `../streaming-research/webcam.md` section 2.1.
- Existing reference seam: `crates/client/src/screen_capture/windows.rs`.
