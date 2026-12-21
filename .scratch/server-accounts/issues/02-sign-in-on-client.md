# 02: Sign in on the client installation

**What to build:** Returning members sign in with server URL, username, and password — no invite needed, including on a second installation. Desktop entry for a server separates Sign in and Join with an invite; both keep the server name/address visible and switching between them does not re-ask for the address. Credentials work only on the server where the account was registered.

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#server-accounts), [Desktop account screens](../spec.md#desktop-account-screens).

- [ ] Sign-in endpoint verifies username/password and issues a session credential for the existing membership.
- [ ] Desktop shows Sign in and Join with an invite as separate paths for a server, with the server name/address visible on both and preserved when switching paths.
- [ ] A second installation can sign in with the same credentials and sees the same display name and message authorship, without an invite.
- [ ] Wrong password, unknown username, and credentials presented to the wrong server fail without revealing which part was wrong beyond what the spec allows.
- [ ] Existing device-token sign-in keeps working for not-yet-upgraded memberships (ticket 03 upgrades them).
