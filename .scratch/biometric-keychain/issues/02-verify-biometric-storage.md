# 02: Verify biometric credential storage on a signed build

**What to build:** Build a Developer ID-signed, profiled `Voice.app`, exercise
the protected keychain paths on hardware with Touch ID, and record outcomes
and limits.

**Blocked by:** 01. Requires a Developer ID Application certificate, an App ID
with Keychain Sharing, a Developer ID provisioning profile, and a Mac with
Touch ID.

**Status:** ready-for-human

Spec: [Biometric credential storage](../spec.md).

- [ ] Signed + profiled build shows the protected backend: fresh sign-in writes a data-protection item, `membership.json` carries no token.
- [ ] Relaunch prompts Touch ID once for the stored server and lands on home after a successful fingerprint.
- [ ] Cancelling the prompt leaves the server signed out with the Sign in shortcut and does not delete the stored token; a later successful sign-in replaces it.
- [ ] Legacy file-based keychain entry from an older build migrates on first launch and the legacy item is gone.
- [ ] Turning remember-me off deletes the protected item; next launch is signed out.
- [ ] An ad-hoc or profile-less build falls back to the legacy keychain path with no prompt and no regression.
- [ ] Record outcomes above, including which checks were not exercised.
