# 03: Member profiles and online presence

**What to build:** Clicking a user in chat or the member sidebar opens a profile
popup, the popup can start a direct message, and the member sidebar shows live
online/offline status from the server text connection.

Spec: [Conversation UX follow-up](../spec.md).

- [x] Clicking a message author avatar/name opens an anchored profile popup for
      that membership with avatar, display name, username when present, role,
      online status when known, and a Direct message button for other members.
      Clicking outside, pressing Escape, or starting a DM closes the popup.
- [x] Clicking a member-sidebar row opens the same profile popup instead of
      immediately opening a DM. The Direct message action in the popup keeps
      the existing `open_member_dm` behavior. Self shows no DM button.
- [x] Add `online_presence` as live TextEvent state: the server text session
      tracks active member connections (reference-counted across reconnects),
      sends the initial online member ids and broadcasts updates as connections
      open/close. Client stores it per server, applies events, and clears it on
      disconnect.
- [x] Member-sidebar rows show a status indicator when presence is known: a
      filled success dot for online and an outlined muted dot for offline, with
      accessible labels; the profile popup shows the matching text status.
- [x] Add server tests for reference-counted connection presence and client
      unit/rendered tests for presence updates, popup open/close/DM action, and
      member-row status.

## Verification (2026-12-23)

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` — clean.
- `env -u DATABASE_URL cargo test --locked --workspace` — **128 client + 52 server tests passed**.
- Client tests cover presence event application and clearing on connect/disconnect, member status dots present only once presence is known, profile popup open/Escape/outside-click/trigger toggle, self popup without DM, message-author popup, and Direct message action entering the DM view. Server unit test covers reference-counted session online state and broadcast notification.
- Independent review findings resolved: popup/menu overlays occlude pointer events (plus a popup backdrop that cleanly dismisses on outside clicks and prevents trigger re-open), member status dots expose an accessible Label role, popup status row relies on visible text, and a DB-gated WebSocket integration test verifies initial presence snapshots and connect/disconnect/reconnect broadcasts.
- Limits: the DB-gated server WebSocket integration test requires `DATABASE_URL` and was not executed in this environment; the running local Docker dev server still hosts the previous server image, so live online dots/profile popup were verified through rendered GPUI tests rather than the live dev stack. Rebuild/restart the dev server container to receive `online_presence` events.
