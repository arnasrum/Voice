# 08: Throttle repeated sign-in attempts per account

**What to build:** Track failed password attempts per normalized username
across client IPs and apply a temporary backoff or temporary sign-in lockout so
distributed attempts against one account cannot continue unchecked. This
complements ticket 07's per-IP limit. Unknown and removed usernames must
behave indistinguishably from wrong passwords, the state must be bounded and
self-expiring, and an attacker must not be able to permanently lock out a
valid account.

**Blocked by:** 02.

**Status:** done

Spec: [0.4 server accounts](../spec.md#server-accounts).

- [x] Count failed sign-in attempts by the same case-folded username key used
      for account lookup, regardless of whether the username exists, so the
      response does not become an account-existence oracle.
- [x] Throttle before password verification once the failure budget is
      reached, return `429 Too Many Requests` with `Retry-After`, and clear the
      failure state on a successful sign-in. Entries must expire and memory
      must stay bounded.
- [x] Keep the lockout temporary (no permanent lockout from repeated failures);
      confirm how an administrator recovers a locked-out account if the
      backoff is long, and document the chosen backoff policy.
- [x] Add server HTTP tests covering the failure threshold, cross-IP attempts,
      successful-sign-in reset, expiry, unknown/removed usernames, and
      non-permanent recovery. Record the chosen limits and verification
      results in this ticket.

## Notes

- Existing sign-in always verifies against either the stored hash or the dummy
  hash under `hash_slots` (`crates/server/src/http.rs:150`, `:505-525`). The
  per-account limit is the missing protection against low-and-slow or
  distributed password guessing.
- Chosen policy: 5 failed sign-ins in a 15-minute window lock that username for
  15 minutes. Each sign-in atomically reserves an attempt before account lookup
  or Argon2 work, so concurrent requests cannot bypass the budget; attempts
  rejected during an active lock do not extend it. Unknown and removed usernames
  use the same lock; keys are SHA-256 hashes of the normalized username and
  capped at 4096 active entries, with active locks preferred over unlocked
  entries during eviction. A successful sign-in, signup, upgrade, or completed
  password reset clears the failure state. Administrators can recover a locked
  account by issuing a reset token (`member reset-password USERNAME`); waiting
  15 minutes also unlocks it.
- Verified with `cargo test -p voice-server --offline http::auth_limit::tests`
  (9 tests including atomic concurrent reservations, locked-entry eviction
  priority, the cross-IP account lock, unknown/removed parity,
  successful-sign-in reset, expiry, non-extension during lockout, and
  admin-reset recovery) against fresh PostgreSQL.
