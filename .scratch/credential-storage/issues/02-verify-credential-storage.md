# 02: Verify credential storage

**What to build:** Exercise the credential storage modes end-to-end (keychain,
plain-text fallback, remember-me off, migration of an existing plain-text
profile) and record outcomes and limits. Do not mark the feature verified for
modes that went untested.

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Credential storage](../spec.md).

- [ ] macOS: fresh sign-in stores the token in Keychain (absent from `membership.json`), relaunch goes straight home, and deleting the keychain item returns the client to sign-in for that server.
- [ ] Migration: a pre-existing plain-text profile moves its token to Keychain on first load and the file no longer contains it.
- [ ] Fallback: with the credential store unavailable, the token stays in `membership.json`, remember-me still works across restarts, and Account settings shows the unprotected-storage warning.
- [ ] Opt-out: turning “Remember me on this device” off deletes stored credentials; the running session continues, and the next launch starts signed out until sign-in.
- [ ] Linux: Secret Service storage verified on a desktop session if available; otherwise record the limit.
- [ ] Record outcomes in this ticket, including which modes/platforms were actually exercised.
