# 05: Administrator role and host controls

**What to build:** Administrator role per server. Per spec decision, the first administrator is granted by the host CLI (`voice-server admin grant <username>`); a fresh server starts with zero admins, and CLI grant doubles as lockout recovery for the only administrator. Host controls ship in both places: the host CLI (invite create, member remove, reset-token generation, admin grant) and an in-app administrator section under the server's settings (not in the composer or call controls) for signed-in administrators.

**Blocked by:** 01, 04.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#decisions-before-implementation), [Desktop account screens](../spec.md#desktop-account-screens).

- [x] Admin flag on the account/membership; CLI grant/revoke works with no admin present and recovers a locked-out only administrator.
- [x] In-app administrator section under the selected server's settings, visible only to administrators of that server: create single-use invite codes with an expiry choice, member list, generate reset token, grant/revoke admin, remove member.
- [x] Non-admin members cannot see or use administrator controls; the CLI paths keep working for hosts.
- [x] Removing a member or revoking admin takes effect for existing sessions per existing membership-removal behavior.
- [x] Tests/manual checks cover: CLI grant on a zero-admin server, admin-only visibility of the settings section, reset-token generation from the app.

## Verification

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (0 warnings), `cargo test --locked --workspace` (22 passed), and database-backed server tests against a throwaway Postgres (10 passed; env-guarded). The admin store test covers grant/revoke/require, zero-admin recovery grant, unknown and password-less membership rejection.
- Rebuilt dev server API scenarios (18/18): CLI grant on a zero-admin server, non-admin 403 with the administrator message, admin member list, app-issued reset token redeeming successfully, API grant visible in the member list, CLI revoke taking effect immediately on the existing session (403), CLI re-grant recovering access, unknown-username grant failing, and API member removal.
- Desktop (Apple Silicon macOS): signed-in admin sees the Administrator section in Settings → Account with the member list, own-row controls disabled, and in-app reset-token generation displaying the token; a non-admin profile shows no section; a CLI grant made while the client was open appeared after reopening Settings → Account without restarting the app.
- In-app invite creation: the admin API issues a single-use code for 1 hour, 24 hours, 7 days, or 30 days; the code is shown once with Copy/Dismiss controls. Covered by the server endpoint test, worker plumbing test, rendered settings test, and a live HTTP check (admin 201, non-admin 403, second member signup with issued code). Review fixes: membership error mapping, admin state reset on denied/removed sessions, and accessible expiry labels.
- Independent spec and quality reviews complete. Fixes from review: a revoked admin's client clears admin state and refetches home so the section disappears, panel state is cleared when the selected server changes, and entering the Account tab refetches membership so grants/demotions apply without restart.
