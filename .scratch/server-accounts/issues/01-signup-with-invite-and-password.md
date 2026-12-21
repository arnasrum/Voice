# 01: Signup with invite, username, and password

**What to build:** Server-side accounts. A new member submits a single-use invite token, chosen username and password, and display name in one signup step; the server consumes the invite only when the account is successfully created. Passwords are stored hashed (Argon2), usernames are unique per server, and the resulting membership works with the existing text/voice flows. Accounts are local to each server.

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#server-accounts).

- [x] Signup accepts invite + username + password + display name together and creates the account and membership in one step.
- [x] The invite is consumed only on successful signup; missing, invalid, expired, revoked, or used invites create no account and a rejected signup does not consume a valid invite.
- [x] Passwords are stored as Argon2 hashes; usernames are unique per server (case-insensitive sign-in identity) and display names stay unique among active members as today.
- [x] A signed-up member receives a session credential usable by the existing client flows (text/voice) without further invite use on this installation.
- [x] Server tests cover: valid signup consumes invite; rejected signup (duplicate username, bad invite, short password per policy) leaves the invite usable; second signup with the same invite fails.

## Verification

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (no warnings), `cargo test --locked --workspace` (18 passed). Server tests include username/password policy and Argon2 hashing units plus database-backed store tests for invite consumption and rejection rollback; the database tests run against `DATABASE_URL` when set and skip cleanly otherwise.
- Rebuilt dev server (migrations 0004–0005): scripted API scenarios passed 10/10 — short password rejected with invite intact, valid signup consumes the invite, reuse rejected 403, duplicate username (case-insensitive) 409 with invite intact, duplicate display name 409 with invite intact, installation token authenticates `/v1/home`, credential-less admission (`POST /v1/memberships`) rejected 404 with the invite still usable. Database shows `$argon2id$` hashes only.
- Desktop (fresh profile, Apple Silicon macOS): joined via the form with required username/password and landed on the server home; the account row is present in the database.
- Independent spec and quality reviews complete. Fixes from review: the accountless legacy join admission path was removed (existing memberships keep token authentication; new admission requires account fields), Argon2 hashing is invite-prechecked, semaphore-bounded, and offloaded to `spawn_blocking`, signup errors surface the correct field/message to the user, the password is restored after a rejected attempt, and username uniqueness is per-server including removed members.
