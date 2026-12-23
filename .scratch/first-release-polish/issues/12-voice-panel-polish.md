# 12: Voice panel polish

**What to build:** Bring the pinned call bar/panel up to Slack/Discord desktop
voice expectations: mute/deafen, optional push-to-talk, quick device pickers,
clearer participant and connection state, and the existing per-user volume.
See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [x] Keep the call bar pinned and visible across server/channel switches and
      add a deafen control that stops all incoming audio while staying in the
      voice session, alongside mute and leave. Deafen and mute preserve each
      other's state and are conveyed by text/labels as well as icons.
- [x] Add optional push-to-talk for the microphone (configurable key, off by
      default) that transmits only while held when not muted; keep local
      device-test audio local and never transmit test audio.
- [x] Add quick input/output device pickers in the call panel using the
      existing device settings and persistence, showing device errors and
      in-use devices clearly.
- [x] Improve the participant area: speaking ring plus text/accessible state,
      muted labels, per-user volume entry point, and readable joining/
      reconnecting/media-lost states; preserve per-server voice presence
      scoping and explicit muted rejoin after a lost session.
- [x] Add state/rendered tests for deafen, push-to-talk, device changes,
      participant states and connection states; verify live audio behavior on
      macOS as far as available hardware allows and record limits (Linux
      deferred).

## Implementation notes

- `VoiceBar`/`Call` now track independent mute and deafen state, keep the
  pinned call bar across server/channel switches, preserve notices with the
  previous channel, and offer an explicit muted rejoin using the matching
  server's current generation. `voice.rs`/`worker.rs` route `SetDeafened` to a
  shared audio playback gate; `audio.rs` writes silence instead of mixed remote
  packets while deafened while keeping microphone capture/session state.
- `AudioSettings` persists `push_to_talk` (off by default) and
  `push_to_talk_key` (default `v`). Settings → Audio exposes a focusable toggle
  and key-capture control; activation/navigation keys are rejected as bindings.
  PTT keys are consumed while in a connected call, skipped while a TextInput is
  focused, transmit only while held and unmuted, and release/latch-clear on
  window deactivation or inactive ticks so focus loss cannot leave a hot mic.
  Local device tests remain local and outside calls.
- The call bar shows joining/connected/deafened state text, in-use input/output
  devices, persisted next-call microphone/speaker pickers with device errors,
  and media/membership error states. Participant rows use a speaking ring plus
  accessible state labels, visible `Muted` badges, and a focusable per-user
  Volume control.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  warning in unrelated `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — 234 tests passed, including call
  state deafen/mute independence and muted rejoin, PTT hold/release/muted/key
  capture/dismissal/latch cleanup, audio deafen gate, rendered call bar and
  device-picker/error/participant states, and voice settings controls.
- Independent review found and fixes resolved P1/P2 issues: PTT hot-mic on
  window deactivation, PTT key activation/typing collisions, capture mode
  surviving Settings close/section switches, stale device lists, stale rejoin
  generation/membership notice state, and muted PTT latch clearing on
  deactivation.
- Limits: no live macOS microphone/speaker hardware verification or Linux
  hardware verification was performed in this environment; audio-device paths
  are covered by state/rendered/unit tests and compilation, with live audio
  behavior left as a manual hardware check.
