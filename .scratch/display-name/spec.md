# Display name changes

Status: ready-for-agent

Members can change their own display name at any time from the selected
server's account settings. No administrator approval, invite, or
password re-entry is required. A display name belongs to one membership
on one server; changing it changes only that membership.

Tickets: [01](issues/01-server-change-display-name.md), [02](issues/02-client-edit-display-name.md), [03](issues/03-verify-display-name-change.md).

## Decisions

- **Self-service, any time:** an authenticated active member renames
  only themselves. Server admins do not get to rename other members in
  this slice.
- **Same rules as signup:** the server normalizes with the existing
  display-name rules (trim, NFC, 1–64 characters, no control characters)
  and keeps the existing case-insensitive uniqueness among active
  memberships. A name already used by another active member is rejected
  with a field-level conflict; the member's own current name is allowed
  (no-op rename succeeds).
- **Identity and sessions are untouched:** membership id, username,
  password, admin flag, avatar, and signed-in device tokens keep
  working. Only the display name changes.
- **New name everywhere:** past messages authored by the membership, the
  member list, direct-message lists, and presence/voice rosters show the
  new name after the change (historical text rows' stored author name is
  updated in the same transaction rather than keeping a stale name).
- **Client surface:** Settings → Account shows the current display name
  with an edit field and Save; success updates the app without a restart
  and validation/conflict errors show inline beside the field.
- **Removed members:** cannot rename (same rejection as other
  removed-member paths).

## Out of scope

- Admins renaming or moderating other members' names.
- Name history, per-message nicknames, or keeping an old name on old
  messages.
- Allowing two active members to share the same display name.
