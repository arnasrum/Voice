# 06: Verify server accounts

**What to build:** Run the 0.4 acceptance scenarios end-to-end (server API + desktop + host CLI) and record what passed and any limits. Do not mark 0.4 verified for scenarios that went untested.

**Blocked by:** 01, 02, 03, 04, 05.

**Status:** ready-for-agent

Spec: [0.4 acceptance scenarios](../spec.md#acceptance-scenarios).

- [x] New member signs up with invite + password, then signs in on a second installation without an invite; bad/used invites and rejected signups behave per spec.
- [x] Existing member upgrades in place and signs in elsewhere with the same authorship; a matching display name alone grants nothing.
- [x] Reset flow: wrong-account, expired, replaced, and reused tokens rejected; successful reset revokes sessions and the old password.
- [x] CLI-only-admin bootstrap and locked-out-admin recovery exercised; in-app admin section visibility checked for admin vs member.
- [x] Record outcomes and platform limits in this ticket before calling 0.4 ready.

## Verification

0.4 acceptance pass on Apple Silicon macOS with the dev Compose server(s); Linux was compile-checked in earlier tickets but its hardware flows were not run (see desktop-voice ticket 08 record).

- **Signup + second-installation sign-in (ticket 01–02):** scripted API scenarios covered valid signup consuming the invite, rejected signups (bad invite, duplicate username/display name, short password) leaving invites usable, and reuse rejection. Desktop: a fresh profile signed up with invite + username + password, posted a message, and a second fresh profile signed in with the same credentials and saw the same `Auth Six (You)` authorship in #General history.
- **In-place upgrade (ticket 03):** legacy password-less memberships upgraded from the signed-in session kept the same membership id and message authorship (database test asserts the author join after upgrade), duplicates including removed members' usernames were rejected, and second-installation sign-in worked after upgrade. The lost-client decision stands: no recovery path in 0.4.
- **Password reset (ticket 04):** wrong-account, expired, replaced, and reused tokens rejected with one generic message; successful reset rotated the password and installation credential, revoked sessions (live text/voice sockets end on their next poll), preserved identity/history, and the old password stopped signing in. Desktop reset from the sign-in screen landed on the server home.
- **Admin bootstrap and controls (ticket 05):** CLI grant on a zero-admin server, locked-out-admin recovery via re-grant, per-request admin authorization (403 for members), and the in-app Administrator section (member list, reset-token generation, grant/revoke, remove) verified for an admin; the section is hidden for non-admins, and a CLI grant made while the client was open appeared without restart.
- **Negative cases:** credential-less admission returns 404 without consuming invites; wrong password/unknown user/wrong-server sign-ins return one generic 401; revoked admins lose admin endpoints immediately on existing sessions.
- **Suites re-run this pass:** `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (0 warnings), `cargo test --locked --workspace` (22 passed), database-backed server tests against a throwaway Postgres (10 passed; env-guarded skip without `DATABASE_URL`).
- **Limits:** scenarios ran on macOS against the dev Compose server; no Linux hardware run, no multi-device-per-account hardware beyond the two local profiles used above. Matching display names never authenticate (authentication is by credential only, covered in tickets 01–02).
