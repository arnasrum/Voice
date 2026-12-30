# 03: “Use saved sign-in” action on signed-out servers

**What to build:** When a server shows signed out but remember-me is on, the
signed-out screen offers **Use saved sign-in**, which re-reads the stored
credential (prompting Touch ID again) and reconnects without asking for the
password. See the [spec](../spec.md).

**Blocked by:** none.

**Status:** resolved

- [x] Sessions signed out because the Touch ID prompt was cancelled can reopen with Touch ID from the signed-out screen (`Command::Unlock` → store read → `FetchHome`).
- [x] `Command::Unlock` only restores credentials for joined memberships when remember-me is on; a missing credential or failed prompt replies `UnlockFailed`, leaves the signed-out state and membership file untouched, and shows a failure message.
- [x] The signed-out screen shows “Use saved sign-in” alongside “Sign in” only while remember-me is on, disables duplicate attempts while a prompt is pending, and keeps the password form as the fallback.
- [x] Worker unit test covers restoring a stored token and the remember-me-off/no-token refusal; rendered test covers the button's visibility and pending state.

## Implementation notes

- `worker::State::restore_credential` reads `store.get` for the membership account, puts the token back into the in-memory membership, marks it stored, persists (`membership.json` stays token-less), then `fetch_home` reuses the normal `HomeLoaded` flow to clear `signed_out`.
- `ShellState.unlocking` / `unlock_failed` drive the button label (“Waiting for Touch ID…”) and the failure message; `HomeLoaded` clears both.
- Password autofill remains out of scope: the client never stores passwords.
- Checks: `cargo test -p voice-client restore_credential`, `rendered::signed_out`, rendered join-form tests, full workspace check/tests.
- Verified manually (2026-12-30, signed + profiled build, `/tmp/voice-bio-profile` against the local dev server): cancelling the launch prompt showed the signed-out screen; **Use saved sign-in** prompted Touch ID again and restored the server session.
