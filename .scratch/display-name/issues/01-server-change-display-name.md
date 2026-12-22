# 01: Server endpoint to change a member's display name

**What to build:** An authenticated member can change their own display
name; validation, uniqueness, storage update, and author-name
propagation. See the [spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [Display name changes](../spec.md).

- [ ] `PATCH /v1/account/display-name` (or equivalent existing account route) takes the new display name, normalizes it with the signup rules, and rejects empty, over-long, or control-character names with a field-level 400.
- [ ] A name already held by another active member on this server is rejected with a field-level conflict (409); renaming to the member's own normalized name succeeds as a no-op.
- [ ] Only the authenticated member's own membership changes; membership id, username, admin flag, avatar, and device sessions are untouched, and removed members are rejected.
- [ ] Past `text_messages` rows authored by that membership show the new name after the change; home payload and member roster return the new name.
- [ ] Server tests cover validation, conflict/self-name, authorization (no renaming other members or removed members), persistence, and history author-name update (DB-backed).
