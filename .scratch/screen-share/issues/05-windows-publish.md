# 05 — Share a display or window on Windows

Status: ready-for-agent
Blocked by: 04
Spec: [Screen sharing](../spec.md)

Integrate Windows Graphics Capture and its native picker behind the existing client sender interface; reuse the VP8 encode and session flow. Build and test the shipped Windows x64 package, not just a cross-target check.

- [ ] Native picker cancellation, permission/capability failure, window closure, and OS stop are safe and understandable.
- [ ] No display fallback without consent; stop releases capture promptly.
- [ ] Verify Windows-to-macOS and macOS-to-Windows over voice, including the packaged codec dependencies.
