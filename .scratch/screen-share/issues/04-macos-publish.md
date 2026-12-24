# 04 — Share a display or window on macOS

Status: ready-for-agent
Blocked by: 03
Spec: [Screen sharing](../spec.md)

Use ScreenCaptureKit through the current GPUI capture interface where it fits. Add client VP8 encoding, pacing, keyframe feedback, and the persistent sharing controls. Keep OS capture behind the sender interface that Windows and Linux will also use.

- [ ] Explicitly choose one display/window; cancel and denied permission send no frames and tell users how to recover.
- [ ] Share/stop keeps chat and voice usable across navigation. Native source close, system stop, membership removal, and disconnect stop capture and do not resume automatically.
- [ ] Verify two native clients through a GPU-less localhost server, including readable text at the target resolution, keyboard operation, and audio during share.
