# Biometric credential storage

Status: ready-for-agent

On macOS, remember-me bearer tokens currently live in the legacy file-based
login keychain (via the `keyring` crate) or in plain text when no keychain is
available. The file-based keychain has no per-item access control: any process
running as the user, or anyone who unlocks the Mac, can read the token.

This feature moves macOS credentials into the data-protection keychain with a
user-presence access control, so reading a stored token requires Touch ID,
Apple Watch, or the login password.

Tickets: [01](issues/01-touch-id-keychain.md), [02](issues/02-verify-biometric-storage.md).

## Decisions

- **Protected read on macOS.** Tokens are stored as data-protection keychain
  items (`kSecUseDataProtectionKeychain`) with a
  `kSecAccessControlUserPresence` access control. Reading a token prompts for
  authentication (Touch ID, Apple Watch, or the account password on Macs
  without Touch ID). This replaces unattended keychain reads for remember-me.
- **Requires Developer ID signing with a provisioning profile.** The
  data-protection keychain and access control require the
  `keychain-access-groups`/`application-identifier` entitlement authorized by
  an embedded Developer ID provisioning profile. `scripts/package-macos` takes
  `--provisioning-profile` / `MACOS_PROVISIONING_PROFILE`, embeds it as
  `Contents/embedded.provisionprofile`, and signs with an entitlements plist
  derived from the profile. Release CI maps the
  `MACOS_PROVISIONING_PROFILE_BASE64` secret to it.
- **Fallback is the existing legacy keychain.** When the protected store is not
  available (ad-hoc builds, signed builds without a profile, missing
  entitlement), the `keyring` store behaves exactly as before:
  file-based keychain when it works, plain text with the Account-tab warning
  otherwise. No new warning UI in this feature.
- **Migration.** On first read with the protected store available, an existing
  file-based keychain token is read, written to the protected store, and the
  legacy file-based item is deleted. If the protected write fails, the legacy
  item is kept and the token is still returned.
- **Cancelled authentication.** A cancelled or failed prompt returns no token
  and does not fall back to the legacy keychain (which would bypass the
  access control). The membership row in `membership.json` is kept, so the
  server shows as signed out. The signed-out screen offers **Use saved
  sign-in** (re-reads the stored credential and prompts Touch ID again) next
  to the password Sign in form; the stored item is not deleted by a cancel.
  Signing in with a password rewrites the token.
- **Probe never prompts.** Store availability is probed with a plain
  (unprotected) data-protection keychain item, so startup probing and "Remember
  me" saves do not request authentication.
- **Opt-out unchanged.** Turning remember-me off deletes both the protected
  item and any legacy file-based keychain item.

## Out of scope

- Windows Credential Manager and Linux Secret Service behavior (unchanged).
- Biometric protection for non-credential profile data.
- iOS/macOS sandboxing changes, or App Store distribution.
- A settings toggle for biometric protection; the protected store is used
  whenever the signed app has the entitlement.
