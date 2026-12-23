# 11: Navigation and keyboard polish

**What to build:** A quick switcher, sensible global shortcuts, mark
read/unread controls and a shortcut reference in Settings, following
Slack/Discord desktop habits. See the [polish spec](../spec.md).

**Blocked by:** 06.

**Status:** ready-for-agent

- [ ] Add a quick switcher (Cmd+K on macOS, Ctrl+K elsewhere) that filters
      servers, text channels, voice channels and direct conversations by name
      as the user types, supports arrow/Enter/Esc and selects the result (opening
      the server/channel/DM as appropriate). It never searches message text.
- [ ] Add a small, consistent shortcut set: open Settings (Cmd/Ctrl+,),
      next/previous unread conversation (Alt+Shift+Down/Up), and mark
      read/unread from channel and DM context menus. Shortcuts do not fire while
      typing in a text input except global Cmd/Ctrl combos, and respect the
      platform primary modifier.
- [ ] Make Esc behavior predictable: close the topmost overlay/menu, then
      clear search/switcher state, then leave or return focus without closing
      the app or losing a draft.
- [ ] Add a Shortcuts section (or panel in Settings) listing the supported
      shortcuts with readable key labels, accessible from the Settings
      navigation added in 06.
- [ ] Keep unread state and selection consistent across servers, DMs and
      offline/unavailable servers; add state/render tests for switcher
      filtering, keyboard selection, unread cycling, mark read/unread and Esc
      ordering; verify live on macOS and record limits.
