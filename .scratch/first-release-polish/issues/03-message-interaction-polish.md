# 03: Message interaction polish

**What to build:** Make message actions discoverable and keyboard-accessible
without cluttering every row: a hover/focus action bar, the existing context
menu reachable from the keyboard, and consistent tokenized styling. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Show a compact action bar on message row hover or keyboard focus with
      Reply and More; Reply keeps the existing `reply-*` behavior, and More
      opens the existing context menu with its current Edit / Copy Text /
      Delete permissions and ids. Remove the always-visible Reply control from
      the header once the action bar provides it.
- [ ] Keep row layout stable when the action bar appears (overlay or reserved
      space) and keep reply quotes, delete confirmation, attachments, media
      controls and preview cards usable.
- [ ] Support keyboard access: focus a message row, move between rows with
      arrow keys using a roving focus rather than adding every message to the
      Tab order, and open the context menu with Shift+F10 / the context-menu
      key. Esc closes the menu and returns focus to the row. Do not hijack keys
      while a text input is focused.
- [ ] Add accessible labels/roles for row actions and menu entries, visible
      focus rings on hover/focus states, and labels that do not rely on color.
- [ ] Update/add rendered tests for action bar visibility, permissions, menu
      placement, keyboard open/close and focus return; record checks and
      macOS limits.
