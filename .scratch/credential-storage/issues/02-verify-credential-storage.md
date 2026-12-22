# 02: Verify credential storage

**What to build:** Exercise the credential storage modes end-to-end (keychain,
plain-text fallback, remember-me off, migration of an existing plain-text
profile) and record outcomes and limits. Do not mark the feature verified for
modes that went untested.

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Credential storage](../spec.md).

- [x] macOS: fresh sign-in stores the token in Keychain (absent from `membership.json`), relaunch goes straight home, and deleting the keychain item returns the client to sign-in for that server.
- [x] Migration: a pre-existing plain-text profile moves its token to Keychain on first load and the file no longer contains it.
- [ ] Fallback: with the credential store unavailable, the token stays in `membership.json`, remember-me still works across restarts, and Account settings shows the unprotected-storage warning.
- [x] Opt-out: turning “Remember me on this device” off deletes stored credentials; the running session continues, and the next launch starts signed out until sign-in.
- [x] Linux: Secret Service storage verified on a desktop session if available; otherwise record the limit.
- [x] Record outcomes in this ticket, including which modes/platforms were actually exercised.

## Verification

Exercised this pass (macOS desktop against the dev Compose server, plus a Linux container):

- **Fresh sign-in (macOS):** a fresh profile signed in with username/password; `membership.json` carried `token: null` with a `voice-client` Keychain entry for the profile+origin, relaunch went straight home, and deleting the Keychain item (`security delete-generic-password`) made the next launch show the server signed out with a Sign in shortcut (origin prefilled).
- **Migration:** verified in ticket 01’s smoke (copied plain-text profile → Keychain entry created, file token scrubbed).
- **Opt-out:** verified in ticket 01’s smoke (toggle off persisted `remember_me: false`, deleted the Keychain entry, next launch signed out).
- **Linux Secret Service backend:** a probe binary built with the same `keyring` features (`linux-native-sync-persistent`) round-tripped set/get/delete successfully against `gnome-keyring-daemon` over D-Bus in a Debian container. With no D-Bus session the probe’s set failed, which is exactly the client’s `available()` signal for plain-text fallback. The full Linux GUI sign-in was **not** completed: the client launches under Xvfb, but synthetic keyboard input (XTEST/`xdotool`) did not reach egui text fields in the bare Xvfb+Openbox setup despite working in xterm, so the GUI flow on Linux remains unverified.
- **Fallback mode (partial):** the storage decision is unit-tested (`to_file`/`resolve` with an unavailable store keep the plain token and report the origin) and the no-Secret-Service probe confirms the trigger. The Account-tab warning’s on-screen rendering and fallback remember-me across restarts were **not** exercised on hardware: forcing SecItem failure on macOS would require locking/replacing the user’s login keychain (a GUI prompt hung the attempt; settings were restored untouched), and the Linux GUI input path above blocked the container route. The warning label uses the same `warning()` helper and `Reply::CredentialStorage.plaintext` plumbing as the verified no-warning path, but consider it unverified until a desktop run with no credential store.

Suites re-run this pass: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (0 warnings), `cargo test --locked --workspace` (18 client + 10 server tests pass). Linux GUI build also compiled in the container (`cargo build -p voice-client`, needs `libdbus-1-dev`, ALSA and CMake).
