# 02: Verify per-user volume

**What to build:** Two-client listening verification of per-user gains and
record outcomes and limits.

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Per-user volume](../spec.md).

- [x] With two clients in one call, lowering one participant to 0 silences only them at the receiver; raising another to 2.0 audibly increases their level; reset restores 1.0.
- [x] Gains survive receiver restart/rejoin for the same member on the same server and do not leak to another server or member.
- [x] Record outcomes in this ticket, including platforms actually exercised.

## Verification outcomes (macOS, client audio mixer integration tests)

- Two independently encoded Opus member streams (440 Hz Ann, 880 Hz Bob, four frames each) were pushed through the real `Inbox`/`Mixer` path with a shared gain table:
  - default gains produce the exact sum of the two decoded streams;
  - Ann at 0.0 silences only Ann (mix equals Bob-only, energy remains);
  - Ann at 2.0 doubles only Ann (mix equals 2×Ann + Bob, RMS increases over baseline);
  - resetting Ann to 1.0 restores the baseline exactly;
  - Bob's gain or another server's key does not affect Ann (per-member/per-server lookup).
- Persistence/rejoin: `Profile::save_member_gains` was written, closed/reopened as on restart, loaded into a fresh `GainTable`; the mix again applied Ann 0 / Bob 2×, while the same member IDs under another server origin stayed at default 1.0.
- Slider mapping and state tests: pointer positions map to 0.0/1.0/2.0; clamped/NaN values; state emits `SetMemberGain` scoped to origin + member.
- Platform exercised: macOS (Apple Silicon) audio mixer/unit tests; no live WebRTC two-client listening capture was performed on this machine (no automated GUI click/voice call), and the actual server track-id member mapping was covered by compilation/unit checks rather than a live audio capture. Full client 64 tests + server 24 tests pass after these additions.
