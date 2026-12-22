# 01: Store remember-me credentials in the OS credential store

**What to build:** Per-server bearer tokens are kept in the OS credential
store (macOS Keychain / Linux Secret Service) instead of plain text in the
profile's `membership.json`, with the spec's plain-text fallback and
no-remember-me opt-out. See the [spec](../spec.md).

**Blocked by:** none. Follows the 0.4 sign-in work (sessions/installation
credentials in `.scratch/server-accounts/`).

**Status:** ready-for-agent

Spec: [Credential storage](../spec.md).

- [ ] Tokens are stored in the OS credential store keyed by this profile and server origin; `membership.json` no longer contains bearer tokens when the store is available.
- [ ] Existing plain-text profiles migrate on first load: token moves to the credential store and is scrubbed from `membership.json`; a failed move keeps the plain-text token.
- [ ] When no credential store is available, tokens fall back to plain text in `membership.json` and Settings → Account shows a persistent per-server warning that the credential is unprotected.
- [ ] “Remember me on this device” (Settings → Account, on by default) can be turned off: stored credentials for this profile are deleted, tokens live in memory only until quit, and the next launch starts signed out per server.
- [ ] Signup, sign-in, account upgrade, and password reset flows keep working unchanged in all three modes (keychain, fallback, opted out), including revocation on password reset.
- [ ] Launching with a stored credential goes straight to the server home as today, on macOS and Linux; a missing/unavailable store never blocks sign-in.
