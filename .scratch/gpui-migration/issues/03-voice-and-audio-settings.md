# 03: Voice UI and audio settings in GPUI

**What to build:** Voice roster and bar plus the Settings audio tab
(devices, mute/deafen equivalents today, noise suppression, mic test) in
GPUI. See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [x] Voice channel roster shows participants with speaking highlight and muted icons (state never by color alone), and join/leave works via the bar.
- [x] Voice bar shows connection/channel state, mute toggle, and leave, at parity with the egui bar.
- [x] Settings → Audio: device pickers, noise suppression toggle, and microphone test (record/playback/levels) behave as today; settings persist via the existing profile store.
- [x] Voice-level updates repaint at a bounded rate without starving the GPUI event loop.

## Implementation notes

- Reuses egui `VoiceBar` state machine via new `pub(crate)` accessors (`active`, `notice`, `leave`, `toggle_mute`) in `call.rs` — join/leave/mute command construction is shared, not duplicated; 3 new unit tests cover join/leave round-trip, mute-requires-connection, and ended-notice clearing.
- Roster from `VoicePresence` text events (stored per server, cleared on Connected/Disconnected): speaking = green dot + bold name, muted = text label (never color alone); presence-unavailable and empty states mirror egui; wide sidebar rows and narrow voice chips both join (active channel marked “In call”, click no-ops).
- Voice bar ported from `call.rs` UI: JOINING/CONNECTED status, strong server/channel, address + mic state + other-server suffix, mute (disabled until connected) and red Leave; idle/notice states (unavailable/ended with reason) match egui. Fill/text use the call server’s palette.
- Settings replaces the main pane (rail/sidebar stay, egui parity): Audio tab with device row-selectors (System default + named + not-available), noise-suppression toggle, mic test (start/stop, level bar + %, 3s sample record + play with/without suppression), speaker tone test, in-use device readout; changes send `Command::SetAudioDevices` (worker persists + applies). Account tab is a stub until ticket 04. Tests auto-stop on tab switch/close/input change/in-call, egui parity.
- One 100 ms periodic task folds pending expiry (500 ms cadence), mic level/error, recording-state transitions, and playback polling; notifies only on change.
- Reviews caught and fixed pre-commit: narrow layout had no voice join path (chips + roster added), recording completion never repainted on silent input (state-transition detection), play buttons lacked playing guard, settings fixed 560px clipped narrow windows (now `w_full` + `max_w`), tick scanned all messages 10×/s (expiry split to 500 ms), dead Loading-devices branch removed.
- Verified: fmt/check clean (0 warnings), 38 client + 16 server tests. Screenshots vs dev server: Settings → Audio with real device lists; narrow layout with VOICE CHANNELS section and idle voice bar. Active-call bar/roster/speaking states not screenshot-verified (join requires a click; no input injection available, and rebuilds re-trigger the macOS keychain prompt) — logic is unit-tested and code-identical to the egui state machine.
