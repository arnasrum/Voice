# 02: Verify biometric credential storage on a signed build

**What to build:** Build a Developer ID-signed, profiled `Voice.app`, exercise
the protected keychain paths on hardware with Touch ID, and record outcomes
and limits.

**Blocked by:** 01. Requires a Developer ID Application certificate, an App ID
with Keychain Sharing, a Developer ID provisioning profile, and a Mac with
Touch ID.

**Status:** ready-for-human

Spec: [Biometric credential storage](../spec.md).

- [x] Signed + profiled build shows the protected backend: fresh sign-in writes a data-protection item, `membership.json` carries no token.
- [x] Relaunch prompts Touch ID once for the stored server and lands on home after a successful fingerprint.
- [x] Cancelling the prompt leaves the server signed out with the Sign in shortcut and does not delete the stored token; a later successful sign-in replaces it.
- [x] Legacy file-based keychain entry from an older build migrates on first launch and the legacy item is gone.
- [ ] Turning remember-me off deletes the protected item; next launch is signed out.
- [ ] An ad-hoc or profile-less build falls back to the legacy keychain path with no prompt and no regression.
- [ ] Record outcomes above, including which checks were not exercised.

## Verification so far (2026-12-30, macOS 27.3.1, Team 3Z9WD7YTCS)

- Signed Developer ID build with the embedded `Voice Developer ID` profile used the data-protection keychain (`SecItemAdd_ios` / `SecItemCopyMatching_ios` probe); `membership.json` carried `token: null`; the item appeared under `keychain-2.db` group `3Z9WD7YTCS.local.voice.desktop`.
- Relaunching the signed build showed the Touch ID prompt; authorizing opened the server home. Cancelling showed the signed-out screen and left the stored item intact.
- The default profile's file-based keychain entry for `https://07j2bgm.cserverhost.cloud/` migrated into the protected store on first launch and the legacy `login.keychain-db` item was removed.
- Signed-out recovery confirmed: cancel at launch → signed out screen → **Use saved sign-in** → Touch ID prompt again → session restored.
- Still unexercised: remember-me off deleting the protected item, and the ad-hoc/profile-less fallback relaunch.
