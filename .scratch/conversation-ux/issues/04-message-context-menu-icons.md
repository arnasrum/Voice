# 04: Message context menu icons and layout

Status: done

**What to build:** Restyle the right-click message menu like a desktop app
context menu: wider rounded surface, icon-led rows, hover highlight, an action
group, a separator, and Copy Text.

Spec: [Conversation UX follow-up](../spec.md).

- [x] Right-click menu uses wide padded rows with 17px icons, readable text,
      rounded hover/focus highlight, a divider, and a wider rounded shadowed
      surface (`message-menu`).
- [x] Show Reply (reply icon), Edit (pencil, own editable message), Copy Text
      (copy icon, non-empty body), separated Delete (trash icon) when allowed;
      preserve the existing ids (`edit-*`, `delete-*`) and add
      `reply-menu-*` / `copy-*`, with actions preserving current permissions and
      closing the menu.
- [x] Copy Text writes the selected message body to the clipboard.
- [x] Update existing message-action rendered tests and add a test for menu
      icon rows, Copy Text clipboard content, Reply action, and preserved
      permissions/separators.

## Verification (2026-12-23)

- Rebuilt the right-click message menu as a 216px-minimum, rounded 12px shadowed surface with 36px icon rows and a divider before Delete.
- Actions: Reply (`reply-menu-*`), Edit (`edit-*`), Copy Text (`copy-*`, writes raw body via clipboard), Delete (`delete-*`); permissions and archived/offline behavior preserved. Right-click now opens for any actionable message so Copy/Reply are available on other members' messages.
- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` clean; rendered tests cover row geometry/divider, Copy Text clipboard, Reply preview, heartbeat prune behavior, and existing author/admin/archived/offline permissions. Fixed heartbeat `prune_message_actions` so Copy/Reply menus on other members' non-editable messages stay open (regression caught in review).
- Live menu screenshot not captured automatically; rendered GPUI bounds/actions verified in tests.
