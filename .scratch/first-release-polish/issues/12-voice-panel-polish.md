# 12: Voice panel polish

**What to build:** Bring the pinned call bar/panel up to Slack/Discord desktop
voice expectations: mute/deafen, optional push-to-talk, quick device pickers,
clearer participant and connection state, and the existing per-user volume.
See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Keep the call bar pinned and visible across server/channel switches and
      add a deafen control that stops all incoming audio while staying in the
      voice session, alongside mute and leave. Deafen and mute preserve each
      other's state and are conveyed by text/labels as well as icons.
- [ ] Add optional push-to-talk for the microphone (configurable key, off by
      default) that transmits only while held when not muted; keep local
      device-test audio local and never transmit test audio.
- [ ] Add quick input/output device pickers in the call panel using the
      existing device settings and persistence, showing device errors and
      in-use devices clearly.
- [ ] Improve the participant area: speaking ring plus text/accessible state,
      muted labels, per-user volume entry point, and readable joining/
      reconnecting/media-lost states; preserve per-server voice presence
      scoping and explicit muted rejoin after a lost session.
- [ ] Add state/rendered tests for deafen, push-to-talk, device changes,
      participant states and connection states; verify live audio behavior on
      macOS as far as available hardware allows and record limits (Linux
      deferred).
