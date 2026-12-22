# 01: Store remember-me credentials in the OS credential store

**What to build:** Per-server bearer tokens are kept in the OS credential
store (macOS Keychain / Linux Secret Service) instead of plain text in the
profile's `membership.json`, with the spec's plain-text fallback and
no-remember-me opt-out. See the [spec](../spec.md).

**Blocked by:** none. Follows the 0.4 sign-in work (sessions/installation
credentials in `.scratch/server-accounts/`).

**Status:** ready-for-agent

Spec: [Credential storage](../spec.md).

- [x] Tokens are stored in the OS credential store keyed by this profile and server origin; `membership.json` no longer contains bearer tokens when the store is available.
- [x] Existing plain-text profiles migrate on first load: token moves to the credential store and is scrubbed from `membership.json`; a failed move keeps the plain-text token.
- [x] When no credential store is available, tokens fall back to plain text in `membership.json` and Settings → Account shows a persistent per-server warning that the credential is unprotected.
- [x] “Remember me on this device” (Settings → Account, on by default) can be turned off: stored credentials for this profile are deleted, tokens live in memory only until quit, and the next launch starts signed out per server.
- [x] Signup, sign-in, account upgrade, and password reset flows keep working unchanged in all three modes (keychain, fallback, opted out), including revocation on password reset.
- [x] Launching with a stored credential goes straight to the server home as today, on macOS and Linux; a missing/unavailable store never blocks sign-in.

## Implementation notes

- Store: `keyring` crate — macOS `apple-native` (Keychain), Linux `linux-native-sync-persistent` (Secret Service via D-Bus, with keyutils fallback inside the crate). Note `linux-native` alone is the in-memory keyutils backend and is **not** sufficient. Linux builds need `libdbus-1-dev` (plus the usual ALSA/CMake deps) at compile time.
- `membership.json` rows carry `token: null` when the credential lives in the OS store; a plain token appears only in fallback mode. Provenance is tracked in the worker (`stored_credentials`) so already-stored tokens are not rewritten on every save, and a deleted store entry stays deleted until the token changes or remember-me is toggled.
- Migration happens in `open_profile` via the normal persist path; a failed store write keeps (or restores) the plain token and reports the origin in `Reply::CredentialStorage.plaintext`, which drives the Account-tab warning.
- Opt-out: turning “Remember me on this device” off persists `remember_me: false` first (reverting the toggle if the save fails), then deletes this profile's store entries. In-memory sessions continue until quit; next launch shows the server signed out with a Sign in shortcut (origin prefilled). A token minted for a previously credential-less membership is cleared again if that auth attempt fails, so no unverified token is persisted.
- Pending (`joined: false`) credentials are still probed on startup (lost-response signup recovery unchanged).
- Verified so far (full pass in ticket 02): fmt/check clean, 18 client + 10 server tests pass (new store-mode/migration unit tests in `creds.rs`/`profile.rs`); Linux `cargo check -p voice-client` passes in a Debian container; macOS desktop smoke — copied plain-text profile migrated into Keychain (file token scrubbed, entry present), relaunch signed in from Keychain only, opt-out deleted the entry and persisted `remember_me: false`, next launch showed the signed-out server. Fallback-warning rendering and Linux Secret Service runtime are not yet exercised on hardware (ticket 02).
