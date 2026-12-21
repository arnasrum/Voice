# 03: Upgrade an existing membership in place

**What to build:** A member still signed in on an existing client can add a username and password to their current membership from that server's membership settings, without a new invite. The account keeps the membership identity, display name, and authorship of past messages. Entering a matching display name never grants access to another member's identity. Per spec decision, a member who loses their only signed-in client before upgrading has no recovery path in 0.4 (host removes the membership; they rejoin as a new identity).

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#server-accounts).

- [x] A signed-in device session can set username/password on its own membership; the same membership id and display name are retained.
- [x] After upgrading, the member can sign in on a second installation with the new credentials and sees the same authorship on past messages.
- [x] Upgrade rejects usernames already taken on this server and does not disturb other memberships.
- [x] Membership settings entry point is reachable from the selected server without leaving the app or re-entering the server address.
- [x] Tests cover: upgrade preserves membership id/authorship; second-installation sign-in after upgrade; duplicate username rejected.

## Verification

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (no warnings), `cargo test --locked --workspace` (20 passed), and database-backed server tests against a throwaway Postgres (8 passed; env-guarded). The upgrade store test covers identity/authorship preservation across upgrade, second-installation session sign-in after upgrade, duplicate rejection including a removed member's username, already-upgraded rejection, and the removed-membership outcome.
- Live API against the rebuilt dev server: a legacy (password-less) membership upgraded with its installation credential kept the same membership id and gained the username; re-upgrade returned 409 already-has-username; a taken username returned 409; sign-in with the new credentials returned the same membership; the legacy installation token kept working.
- Desktop (fresh legacy profiles, Apple Silicon macOS): Settings → Account → Membership showed the upgrade form for the password-less member; submitting updated the database and immediately replaced the form with `@username` in place.
- Independent spec and quality reviews complete. Fixes from review: upgrade 400s map to username/password field errors, the upgrade form state is scoped to its server origin with focus and Enter submission, an already-upgraded retry refreshes the membership instead of looping on the error, same-generation home refreshes now apply membership changes, and removed members get the 410 outcome rather than already-upgraded.
