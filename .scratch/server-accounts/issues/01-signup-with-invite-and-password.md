# 01: Signup with invite, username, and password

**What to build:** Server-side accounts. A new member submits a single-use invite token, chosen username and password, and display name in one signup step; the server consumes the invite only when the account is successfully created. Passwords are stored hashed (Argon2), usernames are unique per server, and the resulting membership works with the existing text/voice flows. Accounts are local to each server.

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#server-accounts).

- [ ] Signup accepts invite + username + password + display name together and creates the account and membership in one step.
- [ ] The invite is consumed only on successful signup; missing, invalid, expired, revoked, or used invites create no account and a rejected signup does not consume a valid invite.
- [ ] Passwords are stored as Argon2 hashes; usernames are unique per server (case-insensitive sign-in identity) and display names stay unique among active members as today.
- [ ] A signed-up member receives a session credential usable by the existing client flows (text/voice) without further invite use on this installation.
- [ ] Server tests cover: valid signup consumes invite; rejected signup (duplicate username, bad invite, short password per policy) leaves the invite usable; second signup with the same invite fails.
