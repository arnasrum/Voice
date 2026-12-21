# 04: Admin-assisted password reset

**What to build:** An administrator generates a reset token for a specific account (host CLI minimum; in-app admin settings arrive in ticket 05) and shares it privately. On that server's sign-in screen the member enters username, reset token, and new password. Tokens are single-use, expire, and are replaced when a new one is issued for the same account. A successful reset signs out existing sessions, keeps the member's identity and history, and invalidates the old password. No email service or public reset toggle. The host keeps a CLI recovery path if the only administrator is locked out.

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#admin-assisted-password-reset).

- [ ] Reset token is bound to one account, single-use, expires, and is replaced by a newer token for that account; expired/replaced/used tokens are rejected.
- [ ] A reset token for one username cannot reset another account.
- [ ] Completing a reset revokes existing sessions, the old password no longer signs in, and the new password does.
- [ ] Desktop sign-in offers Reset password without re-asking for the server address.
- [ ] Host CLI can generate a reset token (and recover a locked-out only administrator per ticket 05's grant path).
- [ ] Tests cover: happy-path reset + session revocation; wrong-account token; expired token; replaced token; token reuse after success.
