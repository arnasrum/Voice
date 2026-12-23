# 03: Member profiles and online presence

**What to build:** Clicking a user in chat or the member sidebar opens a profile
popup, the popup can start a direct message, and the member sidebar shows live
online/offline status from the server text connection.

Spec: [Conversation UX follow-up](../spec.md).

- [ ] Clicking a message author avatar/name opens an anchored profile popup for
      that membership with avatar, display name, username when present, role,
      online status when known, and a Direct message button for other members.
      Clicking outside, pressing Escape, or starting a DM closes the popup.
- [ ] Clicking a member-sidebar row opens the same profile popup instead of
      immediately opening a DM. The Direct message action in the popup keeps
      the existing `open_member_dm` behavior. Self shows no DM button.
- [ ] Add `online_presence` as live TextEvent state: the server text session
      tracks active member connections (reference-counted across reconnects),
      sends the initial online member ids and broadcasts updates as connections
      open/close. Client stores it per server, applies events, and clears it on
      disconnect.
- [ ] Member-sidebar rows show a status indicator when presence is known: a
      filled success dot for online and an outlined muted dot for offline, with
      accessible labels; the profile popup shows the matching text status.
- [ ] Add server tests for reference-counted connection presence and client
      unit/rendered tests for presence updates, popup open/close/DM action, and
      member-row status.
