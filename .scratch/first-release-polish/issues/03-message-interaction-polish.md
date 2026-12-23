# 03: Message interaction polish

**What to build:** Make message actions discoverable and keyboard-accessible
without cluttering every row: a hover/focus action bar, the existing context
menu reachable from the keyboard, and consistent tokenized styling. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [x] Show a compact action bar on message row hover or keyboard focus with
      Reply and More; Reply keeps the existing `reply-*` behavior, and More
      opens the existing context menu with its current Edit / Copy Text /
      Delete permissions and ids. Remove the always-visible Reply control from
      the header once the action bar provides it.
- [x] Keep row layout stable when the action bar appears (overlay or reserved
      space) and keep reply quotes, delete confirmation, attachments, media
      controls and preview cards usable.
- [x] Support keyboard access: focus a message row, move between rows with
      arrow keys using a roving focus rather than adding every message to the
      Tab order, and open the context menu with Shift+F10 / the context-menu
      key. Esc closes the menu and returns focus to the row. Do not hijack keys
      while a text input is focused.
- [x] Add accessible labels/roles for row actions and menu entries, visible
      focus rings on hover/focus states, and labels that do not rely on color.
- [x] Update/add rendered tests for action bar visibility, permissions, menu
      placement, keyboard open/close and focus return; record checks and
      macOS limits.

## Implementation notes

- Row headers no longer carry an always-visible Reply control. A compact,
  absolutely positioned action bar overlays the row top-right on hover or
  keyboard focus, containing Reply and More text buttons with explicit labels,
  roles, hover states, and focus rings. Action bar buttons are focusable only
  while the active row has keyboard focus, so hover alone cannot add transient
  Tab stops.
- Reply uses `start_reply` and keeps `reply-{index}-{id}`; More calls
  `open_message_menu` with the existing `message_buttons` permissions and
  `edit-*` / `copy-*` / `delete-*` / `reply-menu-*` ids. Closing menu actions
  returns focus to the row unless the action intentionally focuses the composer.
- Each pane renders one roving message-row tab stop (`message_focus` created
  with `tab_stop(true)`), defaulting to the newest loaded message and updating
  with Up/Down. Arrow navigation updates the focused row and uses existing
  `ScrollAnchor`s to reveal it; row focus handlers ignore events while another
  control (including the composer) holds focus.
- Message rows are `ListItem`s with labels; action buttons use `Button`;
  context menu root uses `MenuListPopup`, entries use `MenuItem`. Focus rings
  use accent shadows/borders so hover/focus visibility does not change layout.
- Shift+F10 and context-menu key aliases open the context menu. Keyboard-opened
  menus anchor to row bounds captured during prepaint (not the stale mouse
  position). The menu root receives focus; Up/Down/Tab move focus among explicit
  menu-item handles with wrap-around, and Esc closes the menu and returns focus
  to the row.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  warning in unrelated `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — 167 tests passed, including new
  rendered action-bar layout/permissions/menu-placement, Tab-entry, roving
  arrow navigation, Shift+F10 open, menu wrap/Esc focus return, keyboard More
  placement, and text-input key isolation tests.
- Rendered tests run in GPUI `VisualTestContext` on Apple Silicon macOS. Limit:
  live-window keyboard/mouse automation and visual screenshot review were not
  repeated in this pass; existing rendered attachment/media/reply/delete tests
  still pass with the overlay action bar.
- Independent review found one P1 (message focus handle was not a Tab stop) and
  three P2 issues (global menu navigation, stale-mouse keyboard menu placement,
  non-focusable action buttons); fixed with handle `tab_stop(true)`, explicit
  menu-item handles with wrapped navigation, captured row bounds, and focusable
  action buttons with Enter/Space activation. Follow-up review found keyboard
  More placement still used the mouse position and hover action bars exposed
  transient Tab stops; fixed by anchoring More to row bounds and gating button
  focusability on keyboard focus.
