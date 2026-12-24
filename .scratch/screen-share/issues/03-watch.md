# 03 — Decode and watch a share in the desktop client

Status: ready-for-agent
Blocked by: 02
Spec: [Screen sharing](../spec.md)

Add a maintained VP8 decoder to the client. Present the active sharer's name, opt-in Watch, a video pane, and Stop watching. Select the decoder and verify package/license implications for macOS, Windows, and Linux before changing release builds.

- [ ] No decoding or download before watch; unsupported connections stay audio-only.
- [ ] Display the current frame at its aspect ratio; preserve controls at compact widths and restore keyboard focus when closing.
- [ ] End/unwatch/leave drops the last frame and releases decode work. Packet loss and corrupt inputs do not stop voice or accumulate queued frames.
- [ ] Fixture-to-frame test and rendered watch/error/stop coverage; verify a native viewer against the test publisher.
