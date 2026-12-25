# 04: macOS client auto-update

**What to build:** Ed25519-signed feed updates for the desktop client:
automatic checks, checksum-verified downloads, restart prompt, manual check
action and visible update state. See the [release updates spec](../spec.md).

**Blocked by:** 02.

**Status:** done

- [x] Implement the signed HTTPS update feed (base64 payload + Ed25519
      signature, per-platform HTTPS asset URL, SHA-256 and binary/`app-tar-gz`
      format) and configure build/runtime feed URL and public key.
- [x] Check for updates on launch and from Settings; download and verify in the
      background and show a clear downloading / ready / "Restart to update"
      state. Disable restart during a voice session and never touch the
      profile, memberships, drafts or history files.
- [x] Add current version display, "Check for updates", up-to-date, failure and
      unconfigured states in Settings; keep raw self-built binaries working and
      clean up stale update artifacts on launch.
- [x] Handle verification/download/install failures gracefully without breaking
      the running app, and keep update controls labelled for accessibility.
- [x] Verify a real update from version N to N+1 on macOS (signed feed plus
      binary or app bundle) and record exactly what was verified, including
      code-signing/notarization limits.

## Verification

Verified a real published update on Apple Silicon macOS (2026-12-25):

- Downloaded the published `voice-client-aarch64-apple-darwin.app.tar.gz`
  from `v0.8.0` (`Voice.app` 0.8.0, ad-hoc bundle signature valid) into a
  writable directory and launched it with an isolated `--profile`.
- The app's startup check fetched
  `https://github.com/arnasrum/Voice/releases/latest/download/voice-update.json`.
  The repository was initially private; GitHub returned 404 to the
  unauthenticated request and the app showed "The update feed returned an
  error." After making the repository public, the same URL returned the
  signed `voice-update.json` and the check succeeded. The feed and asset URLs
  must stay publicly reachable without credentials.
- The signed feed advertised `0.11.0` and selected the
  `aarch64-apple-darwin` `app-tar-gz` asset from the `v0.11.0` release. The
  app downloaded and verified it, staged it under the profile's `updates/`
  directory, then replaced the running bundle on restart.
- After restart the bundle's `Info.plist` reported `0.11.0`, the relaunched
  process used the same `--profile`, and
  `/tmp/voice-update-e2e/install/Voice.app/Contents/MacOS/voice-client`
  SHA-256 `46184785810016dd3f6524133a7a34496477b28353e1b118cd16d5639901b5ee`
  matched the binary extracted from the published `v0.11.0` app archive.
  `codesign --verify --deep --strict` passed on the updated bundle, and the
  app showed "Voice 0.11.0 is up to date."
- The update left the profile's `membership.json`, `drafts.json`, and
  `release-manifest.json` in place; no history file was present in this
  clean-profile test, so history preservation is covered by the existing
  profile-storage tests rather than this live run.

Limits: the app is ad-hoc signed, not signed with an Apple Developer ID and
not notarized, so Gatekeeper still warns on download. Only the app-bundle
(`app-tar-gz`) macOS path was exercised live; the standalone-binary and
Windows/Linux install paths remain unit/integration tested but not run on
those desktops. This was a published `0.8.0 -> 0.11.0` update because
`v0.9.0`/`v0.10.0` had no published release.
