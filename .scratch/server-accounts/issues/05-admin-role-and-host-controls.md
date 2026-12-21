# 05: Administrator role and host controls

**What to build:** Administrator role per server. Per spec decision, the first administrator is granted by the host CLI (`voice-server admin grant <username>`); a fresh server starts with zero admins, and CLI grant doubles as lockout recovery for the only administrator. Host controls ship in both places: the host CLI (invite create, member remove, reset-token generation, admin grant) and an in-app administrator section under the server's settings (not in the composer or call controls) for signed-in administrators.

**Blocked by:** 01, 04.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#decisions-before-implementation), [Desktop account screens](../spec.md#desktop-account-screens).

- [ ] Admin flag on the account/membership; CLI grant/revoke works with no admin present and recovers a locked-out only administrator.
- [ ] In-app administrator section under the selected server's settings, visible only to administrators of that server: member list, generate reset token, grant/revoke admin, remove member.
- [ ] Non-admin members cannot see or use administrator controls; the CLI paths keep working for hosts.
- [ ] Removing a member or revoking admin takes effect for existing sessions per existing membership-removal behavior.
- [ ] Tests/manual checks cover: CLI grant on a zero-admin server, admin-only visibility of the settings section, reset-token generation from the app.
