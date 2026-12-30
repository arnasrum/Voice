# 01: Store macOS remember-me credentials behind user-presence access control

**What to build:** On macOS, remember-me bearer tokens are stored in the
data-protection keychain with a user-presence access control, migrating
existing file-based keychain tokens, with the legacy keychain fallback and
packaging support described in the [spec](../spec.md).

**Blocked by:** none.

**Status:** claimed

Spec: [Biometric credential storage](../spec.md).

- [x] macOS protected store: add/read/delete data-protection keychain items with `kSecAccessControlUserPresence`; reads prompt for Touch ID/Apple Watch/password.
- [x] Probe uses an unprotected data-protection item and never prompts; store availability chooses the protected backend, then the legacy `keyring` backend, then reports unavailable (plain-text fallback as today).
- [x] First read of a legacy file-based item migrates it into the protected store and deletes the legacy item; a failed write keeps the legacy token.
- [x] Cancelled/failed authentication returns no token without falling back to the legacy keychain; remember-me off deletes both protected and legacy items.
- [x] `package-macos` accepts `--provisioning-profile` / `MACOS_PROVISIONING_PROFILE`, embeds `Contents/embedded.provisionprofile`, and signs with `com.apple.application-identifier` + `com.apple.developer.team-identifier` + `keychain-access-groups` entitlements derived from the profile; ad-hoc packaging is unchanged.
- [x] Release workflow passes `MACOS_PROVISIONING_PROFILE_BASE64` when configured; `docs/releasing.md` documents the secret and local option.

## Implementation notes

- `KeyringStore` picks a backend once per probe: the macOS data-protection
  backend when its probe succeeds (`creds::macos` using `security-framework`'s
  `PasswordOptions` with `use_protected_keychain` + `USER_PRESENCE` access
  control), otherwise the legacy `keyring` backend.
- `security-framework` needs the `OSX_10_15` feature for
  `kSecUseDataProtectionKeychain`; `security-framework-sys` provides
  `errSecItemNotFound`. Both were already in `Cargo.lock` via `keyring`.
- Packaging derives the application identifier (`com.apple.application-identifier`,
  falling back to `application-identifier` for Mac Catalyst profiles) and team
  identifier from the decoded profile (`security cms -D` + PlistBuddy) and
  rejects profiles for another bundle ID. Developer ID signed builds also claim
  `com.apple.security.cs.disable-library-validation` because `libmpv`/`libvpx`
  are Homebrew-linked dylibs rejected by the hardened runtime otherwise.
- Checks: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets --locked`, `cargo test --workspace --locked`, `scripts/tests/package-macos`. Touch ID runtime behavior is ticket 02 and needs a Developer ID cert, provisioning profile, and a fingerprint.
