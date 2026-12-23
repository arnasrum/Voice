# 01: Server custom emotes

**What to build:** Store, validate and serve admin-managed custom server emotes
and include their catalog in the home payload. See the [spec](../spec.md).

**Blocked by:** none.

**Status:** done

Spec: [Emotes and server emotes](../spec.md).

- [x] Schema stores each server emote's id, name, PNG bytes and content hash, with a permanent per-server name reservation including deleted names. At most 64 active emotes exist at once; deleting an emote removes its bytes/catalog entry but keeps the name reserved. Deleting or re-adding a reserved name cannot replace an image.
- [x] Admin-only authenticated endpoints add an emote by name and raw image bytes and delete an active emote. Non-admins are rejected like other admin endpoints. Names must match `[a-z][a-z0-9_]{1,31}`; duplicates and reserved names are rejected; the 64-active cap is enforced transactionally.
- [x] Uploads accept PNG/JPEG/WebP up to 256 KiB and 256×256, decode with bounds, re-encode to PNG stripping metadata, and reject empty, oversized, over-dimension or invalid images without storing anything.
- [x] An authenticated member-only image endpoint serves active emote PNGs with a canonical `image/png` type and hash-versioned private immutable URL/ETag semantics; unauthenticated/removed members and deleted or unknown emotes are rejected. The home payload carries the active emote catalog (id, name, hash-versioned URL) ordered deterministically; deleted emotes are omitted immediately.
- [x] Server tests cover admin authorization vs non-admin, name validation/duplicate/reserved names, 64-active cap, image decode/re-encode and rejected uploads, delete freeing bytes while keeping the name reserved, authenticated serving/ETag, removed/anonymous rejection, home catalog contents and persistence.


## Verification (2026-12-23)

- Added migration `0018_server_emotes.sql` with permanent unique names, PNG/hash pairing, active/deleted invariants, name format check, and an active-name index.
- Added admin `POST /v1/admin/emotes?name=...` (raw image bytes) and `DELETE /v1/admin/emotes/{id}`, plus authenticated member `GET /v1/emotes/{id}` serving PNG with ETag, immutable private cache headers, and `nosniff`.
- Home payload now includes the active emote catalog (`Emote { id, name, url }`) ordered by name with 16-hex hash-versioned URLs; deleted emotes are omitted immediately.
- Uploads accept PNG/JPEG/WebP up to 256 KiB and 256x256, decode with dimension/allocation limits, re-encode to PNG, hash the stored bytes, and reject empty/oversized/invalid inputs before storage.
- Reserved names survive deletion; re-adding a reserved name is rejected; 64-active cap and name uniqueness are enforced under a transaction advisory lock.
- Tests: pure name/image validation plus a DB-backed endpoint test covering admin/non-admin auth, invalid names/images, duplicate/reserved names, home catalog order/persistence, authenticated image/ETag/cache headers, deleted/unknown 404, removed-member 410, byte release, and 64-active cap with slot reuse.
- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` clean.
- `env -u DATABASE_URL cargo test --locked --workspace` — **136 client + 56 server tests passed**.
- Against a fresh temporary PostgreSQL 17 container: `DATABASE_URL=... cargo test -p voice-server --locked -- --test-threads=1` — **56 server tests passed**, including migrations 0001–0018 and the emote integration test.
