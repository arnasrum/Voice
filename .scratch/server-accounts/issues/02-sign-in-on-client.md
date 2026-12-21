# 02: Sign in on the client installation

**What to build:** Returning members sign in with server URL, username, and password — no invite needed, including on a second installation. Desktop entry for a server separates Sign in and Join with an invite; both keep the server name/address visible and switching between them does not re-ask for the address. Credentials work only on the server where the account was registered.

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#server-accounts), [Desktop account screens](../spec.md#desktop-account-screens).

- [x] Sign-in endpoint verifies username/password and issues a session credential for the existing membership.
- [x] Desktop shows Sign in and Join with an invite as separate paths for a server, with the server name/address visible on both and preserved when switching paths.
- [x] A second installation can sign in with the same credentials and sees the same display name and message authorship, without an invite.
- [x] Wrong password, unknown username, and credentials presented to the wrong server fail without revealing which part was wrong beyond what the spec allows.
- [x] Existing device-token sign-in keeps working for not-yet-upgraded memberships (ticket 03 upgrades them).

## Verification

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (no warnings), `cargo test --locked --workspace` (19 passed), and database-backed server tests against a throwaway Postgres (7 passed; env-guarded skip without `DATABASE_URL`). Store tests cover invite consumption/rollback, per-server username uniqueness, session coexistence with the installation token, cross-table token-binding rejection, and invites staying usable after token-bound rejections.
- Rebuilt dev server API scenarios: second-installation sign-in returns the same membership, its token authenticates home while the first installation token keeps working, wrong password and unknown username both return identical `401 Invalid username or password.`, and username lookup is case-insensitive.
- Desktop (fresh profile, Apple Silicon macOS): typed the server address, switched Join → Sign in (address preserved), signed in, and landed on the server home; a matching session row exists in the database.
- Independent spec and quality reviews complete. Fixes from review: bearer-token namespace is mutually exclusive between memberships and sessions (advisory-lock serialized binding in both signup and sign-in, deterministic resolution), and sign-in distinguishes invalid credentials from transport/server/local failures instead of reporting every failure as bad credentials.
- Existing device-token authentication is unchanged: admitted memberships keep authenticating by their installation credential (verified by the pre-existing profiles continuing to load after the server rebuild).
