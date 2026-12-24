# 10: Warn when audio device changes need a rejoin

**What to build:** Make it unmistakable that changing the microphone or
speaker while already in a call does not affect the current call until the user
rejoins. See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [ ] When the user selects a different input or output device while a voice
      call is active (from the call-bar device picker or Settings → Audio),
      show a clear warning notice immediately: the change is saved for the
      next call and they must **leave and rejoin** the current call to use it.
      Keep the current call on its existing devices unless/until rejoin; do not
      silently imply the live call switched.
- [ ] Make the warning contextual and obvious: include the affected device
      (microphone/speaker or both), the selected new device name, and a clear
      action/acknowledgement (e.g. `Rejoin now` if safe and available, or a
      dismissible notice). Place it near the call bar/device picker and keep it
      visible in Settings instead of only a small muted helper line. Do not
      block joining/leaving or show the warning when no call is active.
- [ ] Preserve existing behavior: selections still persist and apply on the
      next call/rejoin, existing in-use text/status remains accurate, and the
      warning uses accessible text/role plus theme-safe contrast (not color
      alone). If the user switches back to the in-use device, clear the
      warning.
- [ ] Add rendered tests covering device change during a call (warning shown
      with names, cleared when matching in-use device selected, hidden outside
      a call, remains visible through settings/call-bar layouts and compact
      widths), plus command/save assertions that current call devices do not
      change until rejoin.
