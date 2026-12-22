# 02: Client display-name editing in Account settings

**What to build:** Settings → Account lets a member edit their own
display name for the selected server, with inline validation errors and
live update. See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Display name changes](../spec.md).

- [ ] Settings → Account shows the selected server membership's current display name with an edit field and Save (Enter submits).
- [ ] Saving calls the new endpoint and, on success, updates the shown membership name, message author names, member roster, and voice/DM lists without restarting.
- [ ] Validation and name-conflict errors show inline; the entered name stays in the field for correction.
- [ ] Works in wide and narrow layouts; no password re-entry is required; other server memberships are unaffected.
