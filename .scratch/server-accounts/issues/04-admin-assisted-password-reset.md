# 04: Admin-assisted password reset

**What to build:** An administrator generates a reset token for a specific account (host CLI minimum; in-app admin settings arrive in ticket 05) and shares it privately. On that server's sign-in screen the member enters username, reset token, and new password. Tokens are single-use, expire, and are replaced when a new one is issued for the same account. A successful reset signs out existing sessions, keeps the member's identity and history, and invalidates the old password. No email service or public reset toggle. The host keeps a CLI recovery path if the only administrator is locked out.

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#admin-assisted-password-reset).

- [x] Reset token is bound to one account, single-use, expires, and is replaced by a newer token for that account; expired/replaced/used tokens are rejected.
- [x] A reset token for one username cannot reset another account.
- [x] Completing a reset revokes existing sessions, the old password no longer signs in, and the new password does.
- [x] Desktop sign-in offers Reset password without re-asking for the server address.
- [x] Host CLI can generate a reset token (and recover a locked-out only administrator per ticket 05's grant path).
- [x] Tests cover: happy-path reset + session revocation; wrong-account token; expired token; replaced token; token reuse after success.

## Verification

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (no warnings), `cargo test --locked --workspace` (21 passed), and database-backed server tests against a throwaway Postgres (9 passed; env-guarded). The reset store test covers replacement, expiry, single-use, wrong-account rejection, session + installation-credential revocation, and identity preservation.
- Rebuilt dev server API scenarios (15/15): wrong/used/replaced/expired/wrong-account tokens rejected with one generic message; correct reset returns the same membership; old session and installation credentials stop authenticating; old password fails generically and the new password signs in; CLI issuance fails for unknown usernames.
- Desktop (fresh profile, Apple Silicon macOS): typed the server address, switched to Reset password (address preserved), reset with a CLI-issued token, and landed on the server home.
- Independent spec and quality reviews complete. Fixes from review: reset rotates the membership installation credential as well as deleting sessions, live text/voice sockets re-check their credential on the existing poll and end when it stops resolving to the same member, sign-in creation re-checks the verified password hash under a row lock so a concurrent reset wins, and reset issuance eligibility is enforced inside the single upsert statement.
