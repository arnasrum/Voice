# 04: macOS client auto-update

**What to build:** Ed25519-signed feed updates for the desktop client:
automatic checks, checksum-verified downloads, restart prompt, manual check
action and visible update state. See the [release updates spec](../spec.md).

**Blocked by:** 02.

**Status:** ready-for-agent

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
- [ ] Verify a real update from version N to N+1 on macOS (signed feed plus
      binary or app bundle) and record exactly what was verified, including
      code-signing/notarization limits.
