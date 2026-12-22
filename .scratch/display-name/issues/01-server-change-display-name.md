# 01: Server endpoint to change a member's display name

**What to build:** An authenticated member can change their own display
name; validation, uniqueness, storage update, and author-name
propagation. See the [spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [Display name changes](../spec.md).

- [x] `PATCH /v1/account/display-name` (or equivalent existing account route) takes the new display name, normalizes it with the signup rules, and rejects empty, over-long, or control-character names with a field-level 400.
- [x] A name already held by another active member on this server is rejected with a field-level conflict (409); renaming to the member's own normalized name succeeds as a no-op.
- [x] Only the authenticated member's own membership changes; membership id, username, admin flag, avatar, and device sessions are untouched, and removed members are rejected.
- [x] Past `text_messages` rows authored by that membership show the new name after the change; home payload and member roster return the new name.
- [x] Server tests cover validation, conflict/self-name, authorization (no renaming other members or removed members), persistence, and history author-name update (DB-backed).

## Implementation notes

- `PATCH /v1/account/display-name` (`ChangeDisplayNameRequest { display_name }`) authenticates by bearer/session credential, reuses `name::normalize` (trim/NFC/1–64/control) and the case-folded key, and returns the refreshed `Home` JSON (`no-store`) like upgrade/reset.
- `Store::change_display_name` updates the membership in one transaction (unique partial index `memberships_active_display_name` maps to 409; own normalized name succeeds), rewrites `text_messages.author_name` and `direct_messages.author_name` for that membership, and returns Removed for removed memberships.
- Verified: `cargo fmt --all -- --check` clean; `cargo check --workspace --all-targets` 0 warnings; fresh Postgres run: 23 server tests pass (new DB-backed store test covers home/member list/DM list propagation, both author tables, conflict, self-name no-op, removed; handler test covers 400 validation, 401 anonymous, 409 conflict, no-op + rename Home response, 410 removed).
Note: direct-message author names are also rewritten, and the voice rooms registry updates a member's active presence display name (publishing a presence refresh), matching the spec's "new name everywhere". Verified by room unit test.
