# 11: Navigation and keyboard polish

**What to build:** A quick switcher, sensible global shortcuts, mark
read/unread controls and a shortcut reference in Settings, following
Slack/Discord desktop habits. See the [polish spec](../spec.md).

**Blocked by:** 06.

**Status:** done

- [x] Add a quick switcher (Cmd+K on macOS, Ctrl+K elsewhere) that filters
      servers, text channels, voice channels and direct conversations by name
      as the user types, supports arrow/Enter/Esc and selects the result (opening
      the server/channel/DM as appropriate). It never searches message text.
- [x] Add a small, consistent shortcut set: open Settings (Cmd/Ctrl+,),
      next/previous unread conversation (Alt+Shift+Down/Up), and mark
      read/unread from channel and DM context menus. Shortcuts do not fire while
      typing in a text input except global Cmd/Ctrl combos, and respect the
      platform primary modifier.
- [x] Make Esc behavior predictable: close the topmost overlay/menu, then
      clear search/switcher state, then leave or return focus without closing
      the app or losing a draft.
- [x] Add a Shortcuts section (or panel in Settings) listing the supported
      shortcuts with readable key labels, accessible from the Settings
      navigation added in 06.
- [x] Keep unread state and selection consistent across servers, DMs and
      offline/unavailable servers; add state/render tests for switcher
      filtering, keyboard selection, unread cycling, mark read/unread and Esc
      ordering; verify live on macOS and record limits.

## Implementation notes

- Quick switcher is a top-priority dialog overlay with a focused search input,
  case-insensitive name filtering over servers, text channels, active voice
  channels, and direct conversations, mouse selection, arrow wrap navigation,
  Enter selection, Tab trapping, and ScrollHandle selection visibility. Server
  results open the server; text channels select the channel; voice channels
  open the server and join voice; DMs open the aggregate DM view. Message bodies
  are never included in entries.
- Global shortcuts use the platform primary modifier: Cmd/Ctrl+K opens the
  quick switcher, Cmd/Ctrl+, toggles Settings, and Alt+Shift+Up/Down cycles
  unread conversations relative to the current conversation order. TextInput
  consumes Alt+Up/Down to keep unread navigation from firing while typing, and
  navigation shortcuts are suppressed behind modals/menus. Quick switcher and
  Settings are mutually exclusive; duplicate Cmd/Ctrl+K does not overwrite the
  restored focus target.
- Channel and DM sidebar rows open context menus with Mark as read / Mark as
  unread actions (server-requested `MarkRead`/`MarkUnread`,
  `DirectMarkRead`/`DirectMarkUnread`). Actions require an online target, an
  available DM, and a latest message; failures restore optimistic read-marker
  snapshots on `ReadMarkerRejected` and surface the rejection notice. Unread
  cycling skips archived channels and unavailable DMs and chooses the nearest
  unread in conversation order when the current conversation is read.
- Esc now closes exactly one topmost layer in priority order (image modal,
  quick switcher, settings, conversation menu, message menu, profile popup,
  composer pickers/autocomplete, DM filter) and preserves drafts. The Settings
  Shortcuts panel lists readable key labels for switcher, settings, unread
  cycling, send/newline, picker/switcher navigation, context-menu read state,
  and Esc.
- Review findings resolved: overlay mutual exclusion/focus restoration, Tab
  trapping, selection scrolling, next-unread ordering, modal shortcut
  suppression, single-layer Esc order, read-marker rollback/disabled states,
  and accessibility labels/selected state.

## Verification (2026-12-23)

- `cargo fmt -p voice-client` — clean.
- `cargo check -p voice-client --all-targets --offline` — passed (plus
  pre-existing update warning and temporary dead-code warnings from the parallel
  notification core slice not yet wired).
- `cargo test -p voice-client --offline` — **212 passed**, including new tests
  for quick switcher filtering/selection/Esc/draft preservation, switcher ↔
  Settings exclusivity, duplicate shortcut/focus behavior, unread cycling
  across servers/DMs, unread shortcut suppression while typing, context menu
  Mark read/unread + command emission + rejection rollback/offline disable, and
  Shortcuts settings rendering.
- `cargo build -p voice-client --offline` — passed.
- Live macOS limit: local fixture profile/invite was unavailable and OS
  keyboard automation is not granted, so global shortcut delivery, live focus
  restoration, and context-menu clicks were verified through GPUI rendered/state
  tests rather than the real window; Linux/Windows live checks deferred.
