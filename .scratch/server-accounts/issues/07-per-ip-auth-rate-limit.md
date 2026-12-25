# 07: Rate-limit authentication attempts per client IP

**What to build:** Add a per-client-IP rate limit to the password-hashing and
password-verifying HTTP endpoints (`POST /v1/signup`, `POST /v1/signin`,
`POST /v1/account/upgrade`, `POST /v1/password-reset`). Today `hash_slots`
(`crates/server/src/http.rs:150`) only limits concurrent Argon2 work to four;
it does not limit repeated attempts. Reject excess attempts before acquiring a
hash slot or doing password work, returning `429 Too Many Requests` with a
`Retry-After` header. Rejections must not consume invites, create accounts or
sessions, or reveal whether an account exists.

**Blocked by:** 01, 02, 03, 04.

**Status:** done

Spec: [0.4 server accounts](../spec.md#server-accounts).

- [x] Derive the client address safely behind the Caddy reverse proxy
      (`Caddyfile`): trust forwarded client-IP headers only from the
      configured proxy/network, and prevent arbitrary `X-Forwarded-For` values
      from bypassing the limit or collapsing everyone into one bucket.
- [x] Apply a bounded, self-expiring per-IP limit shared across the password
      endpoints, with bounded memory and pruning of old entries. Blocked
      requests must not wait on `hash_slots` or perform Argon2 work.
- [x] Return `429` with `Retry-After` and the normal JSON error shape for
      excess attempts. Successful attempts continue to behave as today, and
      rejected signup attempts still leave valid invites unused.
- [x] Add server HTTP tests covering burst rejection, independent IPs, window
      expiry, forwarded-header trust and spoofing, and no invite/session/account
      changes on rejection. Record checks and any deployment or Caddy changes.

## Notes

- Finding from the architecture audit: no per-IP or per-account attempt limit
  exists in server code or deployment configs. `hash_slots` is only a
  concurrency cap (`crates/server/src/http.rs:150`). The server binds without
  `ConnectInfo`, and Caddy proxies to `server:8080` (`Caddyfile:1-3`).

## Implementation and verification

- Added `http/auth_limit.rs` with a bounded fixed-window limiter (20 attempts per 5 minutes, 4096 IP buckets), self-expiring/pruned entries, `429` JSON with `Retry-After`, and middleware on `signup`, `signin`, account upgrade, and password reset.
- Client IP derivation trusts `X-Forwarded-For` only from `VOICE_TRUSTED_PROXIES`, parsing the chain right-to-left and ignoring arbitrary client-supplied leftmost values. The server now uses `into_make_service_with_connect_info`; Compose defaults `VOICE_TRUSTED_PROXIES` to Docker's `172.16.0.0/12` bridge range and standalone servers trust loopback proxies by default.
- Tests cover burst rejection, independent IPs, window expiry, spoofed forwarded headers, trusted/untrusted peers, shared endpoint buckets, bounded memory, blocked requests not waiting on `hash_slots`, and rejected signups/sign-ins leaving invites/accounts/sessions untouched.
- `cargo test -p voice-server --offline http::auth_limit::tests` passed (6 tests, including live HTTP middleware tests against PostgreSQL).
