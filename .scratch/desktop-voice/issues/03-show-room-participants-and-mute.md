# 03: Show voice room participants and mute states

**What to build:** A member can see who is in each active voice room on the selected server without joining a call.

**Blocked by:** [02](02-build-desktop-layout.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), presence and mute in criterion 2.

- [ ] A connected member appears only in their current voice room, with their display name and microphone mute state. Joining starts muted. Connecting members are not counted as present before voice connects, and an empty room is labeled as empty.
- [ ] Mute, unmute, leave, room switch, confirmed disconnect, archive, and membership removal update the relevant room without a manual refresh. Restoring a room or reconnecting does not auto-join anyone.
- [ ] Only active members of the server can see its presence. Check two independent servers and two voice rooms; no participant or mute update appears in the wrong roster. Presence is not retained as history.
- [ ] An unreachable server shows presence as unavailable rather than empty or live. Returning to it refreshes its roster without interrupting the other server.
