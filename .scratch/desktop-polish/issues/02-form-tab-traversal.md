# 02: Form Tab traversal

**What to build:** Make Tab and Shift+Tab reliably move between fields and
actions in every form, including the join/sign-in/reset account pane. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Fix Tab/Shift+Tab traversal in the join/sign-in/reset form so focus moves
      through Server address, conditional Invite/Display name or Reset token,
      Username, Password and the submit action in visual order. Repeated Tab
      wraps through the visible form controls; hidden mode-specific fields are
      skipped.
- [ ] Make join mode tabs and the submit button real focusable tab stops with
      role/aria labels, Enter/Space activation and a visible focus ring; ensure
      a focused submit path does not focus the password field by mistake.
- [ ] Audit every other form (upgrade credentials, display-name dialog,
      admin channel create/rename, server/appearance/attachment settings, and
      modal traps) for the same traversal behavior. Tab must not insert into
      text inputs, must not leave an active modal, and disabled controls must
      not be reached.
- [ ] Verify focus order and Enter/Space activation in rendered GPUI tests on
      the join form and at least one settings/admin form; keep existing Escape/
      focus-restoration behavior intact. Confirm behavior on macOS and record
      Linux verification/limits.
