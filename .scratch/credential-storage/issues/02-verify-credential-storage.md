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
- [x] Fallback: with the credential store unavailable, the token stays in `membership.json`, remember-me still works across restarts, and Account settings shows the unprotected-storage warning.
- [x] Opt-out: turning “Remember me on this device” off deletes stored credentials; the running session continues, and the next launch starts signed out until sign-in.
- [x] Linux: Secret Service storage verified on a desktop session if available; otherwise record the limit.
- [x] Record outcomes in this ticket, including which modes/platforms were actually exercised.

## Verification

Exercised this pass (macOS desktop against the dev Compose server, plus a Linux container):

- **Fresh sign-in (macOS):** a fresh profile signed in with username/password; `membership.json` carried `token: null` with a `voice-client` Keychain entry for the profile+origin, relaunch went straight home, and deleting the Keychain item (`security delete-generic-password`) made the next launch show the server signed out with a Sign in shortcut (origin prefilled).
- **Migration:** verified in ticket 01’s smoke (copied plain-text profile → Keychain entry created, file token scrubbed).
- **Opt-out:** verified in ticket 01’s smoke (toggle off persisted `remember_me: false`, deleted the Keychain entry, next launch signed out).
- **Linux Secret Service backend:** a probe binary built with the same `keyring` features (`linux-native-sync-persistent`) round-tripped set/get/delete successfully against `gnome-keyring-daemon` over D-Bus in a Debian container. With no D-Bus session the probe’s set failed, which is exactly the client’s `available()` signal for plain-text fallback. The full Linux GUI sign-in was **not** completed: the client launches under Xvfb, but synthetic keyboard input (XTEST/`xdotool`) did not reach egui text fields in the bare Xvfb+Openbox setup despite working in xterm, so the GUI flow on Linux remains unverified.
- **Fallback (macOS desktop, credential store unavailable):** launched the GPUI client with an empty `HOME` (`/tmp/nokeychain-home`), where `security default-keychain` reports “A default keychain could not be found” and `KeyringStore` probes unavailable, and a copy of the dev profile containing the plain-text token. The client loaded the server home; Settings → Account (`VOICE_GPUI_OPEN_SETTINGS=account`, screenshot `/tmp/fallback-account.png`) showed Remember me on and the red warning “Secure storage is unavailable on this system; the credential for https://localhost:8443/ is stored in plain text in this profile.” `membership.json` kept the token and `remember_me: true`. After terminating and relaunching with the same `HOME` and profile, the server home opened again with the same Account warning (`/tmp/fallback-relaunch.png`) and the token still in `membership.json`. This exercises the actual `KeyringStore::available()` failure path without production test hooks.
- **Fallback unit/Linux support (earlier pass):** `to_file`/`resolve` with an unavailable store keep the plain token and report the origin; the no-Secret-Service probe confirms the trigger; on Linux without D-Bus a pre-seeded plain-text profile loaded the server home and kept its token across restarts.

Suites re-run this pass: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (0 warnings), `cargo test --locked --workspace` (18 client + 10 server tests pass). Linux GUI build also compiled in the container (`cargo build -p voice-client`, needs `libdbus-1-dev`, ALSA and CMake).
