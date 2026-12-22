# 02: Client display-name editing in Account settings

**What to build:** Settings → Account lets a member edit their own
display name for the selected server, with inline validation errors and
live update. See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Display name changes](../spec.md).

- [x] Settings → Account shows the selected server membership's current display name with an edit field and Save (Enter submits).
- [x] Saving calls the new endpoint and, on success, updates the shown membership name, message author names, member roster, and voice/DM lists without restarting.
- [x] Validation and name-conflict errors show inline; the entered name stays in the field for correction.
- [x] Works in wide and narrow layouts; no password re-entry is required; other server memberships are unaffected.

## Implementation notes

- `Api::change_display_name` sends `PATCH /v1/account/display-name` with the membership token; errors map to `InvalidDisplayName` (400) and `NameTaken` (409) with inline messages. `Command::ChangeDisplayName` / `Reply::DisplayNameChanged` / `DisplayNameChangeFailed` wire the worker; success refreshes Home via `admitted`.
- Settings → Account gains a Display name field (pre-filled per selected server) with Save and Enter-to-submit (`Submit` event), client-side emptiness/length/control validation, inline error text, and focus on error. On failure the entered text stays; on success the field shows the server-normalized name.
- Live update: `upsert_home` replaces membership + member roster, and `rename_member_in_server` rewrites cached text/direct message author names, direct-list last-message previews, and voice-presence participant names for that server only; other memberships/servers are untouched.
- Verified: `cargo fmt --all -- --check` clean; `cargo check --workspace --all-targets` 0 warnings; `cargo test --locked --workspace` → 53 client + 23 server tests pass (new client tests cover validation rules, cached-author rewrite scope, command emission, inline error retention, and success state update). Account field screenshot verified live with dev profile.
