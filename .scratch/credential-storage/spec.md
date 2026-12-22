# Credential storage

Status: ready-for-agent

Remember-me credentials (the per-server installation/session bearer tokens) are
currently stored in plain text in the profile's `membership.json`. Anyone who
can read the profile directory — backups, synced dotfiles, a shared screenshot
of the folder — effectively has the credential.

Tickets: [01](issues/01-keychain-credential-storage.md), [02](issues/02-verify-credential-storage.md).

## Decisions

- **Primary store: the OS credential store.** macOS Keychain and Linux Secret
  Service (GNOME Keyring / KWallet), via the `keyring` crate or equivalent.
  `membership.json` keeps only metadata (server origin, joined state); the
  bearer token itself lives in a keychain item keyed by this profile and the
  server origin.
- **Fallback: plain text with a warning.** When no credential store is
  available (e.g. headless Linux without a Secret Service daemon), the token
  is stored in `membership.json` as today, and the Account settings tab shows
  a persistent per-server warning that the credential is stored unprotected.
- **Opt-out: no remember-me.** A “Remember me on this device” setting
  (Settings → Account, on by default) can be turned off. Turning it off
  deletes this profile's stored credentials (keychain items and any plain-text
  tokens); credentials are then kept in memory only for the running app, and
  the next launch starts signed out for each server until the member signs in
  again. The password is never stored in either mode.
- **Migration:** on first load with an existing plain-text token, move it into
  the credential store when available and scrub it from `membership.json`. If
  the move fails, keep the plain-text token and show the fallback warning.
- **Scope of protection:** this protects the profile directory at rest
  (backups, sync, other users, disk access while logged out). It does not
  protect against other processes running as the same user, which is inherent
  to unattended remember-me. Keychain items do not roam: a new machine signs
  in fresh.

## Out of scope

- Encrypting with a password-derived key (remember-me must work without
  entering the password).
- Server-side changes to credentials or sessions; password reset behavior is
  unchanged (a reset revokes the credential wherever it is stored, and the
  client then signs in again as today).
- Mobile or browser credential stores.
