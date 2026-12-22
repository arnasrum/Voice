# 03: Voice UI and audio settings in GPUI

**What to build:** Voice roster and bar plus the Settings audio tab
(devices, mute/deafen equivalents today, noise suppression, mic test) in
GPUI. See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [ ] Voice channel roster shows participants with speaking highlight and muted icons (state never by color alone), and join/leave works via the bar.
- [ ] Voice bar shows connection/channel state, mute toggle, and leave, at parity with the egui bar.
- [ ] Settings → Audio: device pickers, noise-suppression toggle, and microphone test (record/playback/levels) behave as today; settings persist via the existing profile store.
- [ ] Voice-level updates repaint at a bounded rate without starving the GPUI event loop.
