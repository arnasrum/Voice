# 04: Show who is speaking

**What to build:** Show when a participant is speaking in their own voice room, independently of which text conversation the viewer is reading.

**Blocked by:** [03](03-show-room-participants-and-mute.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), speaking activity in criterion 2 and known-signal checks in criterion 4.

- [x] Feed a known signal through the normal audio input. Only the correct participant in the correct room and server shows speaking; silence clears the indicator without a manual refresh. The indicator represents voice activity, not proof another participant heard it.
- [x] Muting clears speaking without interrupting incoming audio. Leaving, switching rooms, disconnecting, archiving, and membership removal do not leave a stale speaking indicator in the old room.
- [x] Verify that another server never receives the indicator and that members can still read it without joining voice on the selected server. Use a state distinguishable without color alone.

## Verification

### Passed

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets`, and `cargo test --locked --workspace` (7 tests, including detector threshold/hangover unit tests and presence snapshot assertions for speaking masked while muted).
- Apple Silicon macOS real desktop, two client instances (Isha in voice unmuted, Arnie not in voice): a 440 Hz tone played through the default output was captured by the built-in microphone and the in-call participant showed as speaking (bold name) in the other client's roster; silence afterwards cleared it without a refresh.
- Independent spec and quality review completed. Findings fixed before this record: the server clears speaking on mute and clamps speaking reports received while muted (no stale speaking resurfacing on unmute), snapshot reads use one muted load, a closed audio sender no longer masquerades as a signaling disconnect, and the speaking highlight keeps the same font size (weight only).

### Outstanding

- Tone-to-microphone coupling on this machine is unreliable (default output is Bluetooth headphones, default input the built-in mic), so repeated tone attempts sometimes stayed under the detector threshold; the detector itself is unit-tested with synthetic levels.
- Muting-clears-speaking is covered by the server mask/clear logic and unit tests, not captured on the surface; Linux desktop was not run for this ticket (ticket 08 verifies both platforms release-wide).
