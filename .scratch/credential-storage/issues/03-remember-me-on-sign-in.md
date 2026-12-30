# 03: Remember-me toggle on the join and sign-in form

**What to build:** Show the “Remember me on this device” toggle in the join /
sign-in / reset form, not only in Settings → Account, so the choice is visible
when the credential is created. See [credential storage](../../credential-storage/spec.md)
and the [biometric keychain spec](../spec.md).

**Blocked by:** none.

**Status:** claimed

- [x] Join, Sign in, and Reset tabs render the same “Remember me on this device” toggle bound to the profile setting.
- [x] Mouse click and Enter/Space toggle the setting and send `Command::SetRememberMe`; keyboard tab order includes the toggle between the last field and submit, and the short-form scroll test reaches submit.
- [x] Rendered join-form tests cover the toggle's presence, focus order, and keyboard toggle.

## Implementation notes

- Reuses `settings::settings_toggle` (`pub(super)`) with a new `join_remember_focus` handle in `ShellState`; the toggle sits between the last input and Submit in `focus_join_form`.
- The form toggle mirrors `Settings → Account`: off clears plaintext credential warnings and the worker deletes stored credentials; the worker's `Reply::CredentialStorage` stays the source of truth for the setting.
- Not implemented: password autofill. The client never stores passwords (only the session token), so there are no password fields to autofill; signing in after a cancelled Touch ID prompt still asks for the password unless the stored-token retry path is added separately.
- Checks: `cargo test -p voice-client join_form`, `cargo test -p voice-client settings_dialog`, workspace check/tests.
