# 03: Show voice room participants and mute states

**What to build:** A member can see who is in each active voice room on the selected server without joining a call.

**Blocked by:** [02](02-build-desktop-layout.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), presence and mute in criterion 2.

- [x] A connected member appears only in their current voice room, with their display name and microphone mute state. Joining starts muted. Connecting members are not counted as present before voice connects, and an empty room is labeled as empty.
- [x] Mute, unmute, leave, room switch, confirmed disconnect, archive, and membership removal update the relevant room without a manual refresh. Restoring a room or reconnecting does not auto-join anyone.
- [x] Only active members of the server can see its presence. Check two independent servers and two voice rooms; no participant or mute update appears in the wrong roster. Presence is not retained as history.
- [x] An unreachable server shows presence as unavailable rather than empty or live. Returning to it refreshes its roster without interrupting the other server.

## Verification

### Passed

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets`, and `cargo test --locked --workspace` (5 tests, including a new presence snapshot test covering connecting-not-present, join-starts-muted, mute changes, drop, archive publish, and room-switch supersede).
- Apple Silicon macOS real desktop against the local dev server, two client instances (Isha and Arnie memberships):
  - Empty voice room showed "Empty"; after joining, the room showed the member with "Muted", and unmuting removed the label live in both clients without a refresh.
  - A member who never joined voice saw the other member's presence and mute state update in real time.
  - Stopping the server showed "Presence unavailable" (not empty, no stale roster) with cached history read-only; after restart the roster refreshed to "Empty" and nobody auto-rejoined.
- A second independent server (own Compose stack, own membership): while Isha was in-call on the first server, the second server's client still showed its General room as "Empty" — no cross-server leak. Presence is computed per server process and sent only on that server's text stream; nothing is stored as message history.
- Independent spec and code-quality review completed. Findings fixed before this record: archived rooms publish a roster update instead of leaving stale entries, and presence broadcasts are change signals with snapshots recomputed at write time so queued updates can never regress a client's roster. Terminology aligned to the glossary's "voice presence".

### Outstanding

- Archive and membership-removal publish paths are covered by the unit test and shared drop logic, not driven on the desktop surface.
- Linux desktop surface was not run for this ticket; ticket 08 verifies both platforms release-wide.
