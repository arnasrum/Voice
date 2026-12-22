# 01: Per-user playback volume

**What to build:** Local per-member playback gain in voice: roster slider
controls, persistence in the profile, and gain applied at mixing. See the
[spec](../spec.md).

**Blocked by:** none beyond shipped 0.2 voice.

**Status:** ready-for-agent

Spec: [Per-user volume](../spec.md).

- [ ] Each remote participant's roster row offers a volume slider (0.0–2.0, default 1.0) with reset; the local user's own row has none.
- [ ] Gain applies at decode/mix time for that participant only — speaking indicators, mute state, and other listeners are unaffected; 0.0 silences that member locally.
- [ ] Gains persist per server + membership id in the local profile and apply on rejoin/restart without re-setting.
- [ ] Out-of-range stored values are clamped; unit tests cover gain application (including 0 and 2.0) and persistence round-trip.
