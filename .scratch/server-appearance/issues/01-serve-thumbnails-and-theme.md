# 01: Serve thumbnails and theme from the server

**What to build:** The server stores and serves the server icon, member
avatars, and the server theme palette, with validation and home-payload
fields. See the [spec](../spec.md).

**Blocked by:** none beyond the shipped 0.4 accounts/admin work.

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [x] Members can upload (PNG/JPEG/WebP, ≤2 MiB, ≤1024×1024) and clear their own avatar; the server decodes, re-encodes to PNG, stores blob + SHA-256, and rejects invalid/oversized images without storing anything.
- [x] Admins can set/clear the server icon and set/clear the server theme (`accent`, `background`, `surface`, `text` hex colors); non-admins are rejected as with other admin endpoints.
- [x] Authenticated members can fetch the server icon and any member's avatar (versioned by content hash, ETag set); non-members/anonymous requests are rejected. Removing a member deletes their avatar.
- [x] The home payload carries the server icon URL, the theme palette (or null), and each member's avatar URL (or null), so clients need no extra round trips to discover appearance.
- [x] Server tests cover upload validation/re-encoding, authorization (self vs admin vs non-member), serving/ETag, clearing, member-removal cleanup, and theme set/clear persistence.

## Implementation notes

- Endpoints: `PUT`/`DELETE /v1/avatar`, `GET /v1/server-icon`, `GET /v1/members/{id}/avatar`, admin `PUT`/`DELETE /v1/admin/server-icon` and `/v1/admin/server-theme`. Home gains `members` (all active members with `avatar` URLs), `server_icon`, and `theme`; URLs are hash-versioned (`?v=<first 16 hex of SHA-256>`), responses carry quoted ETag + `private, max-age=31536000, immutable`.
- Validation reads dimensions from the image header before decoding and caps decoder allocations (64 MiB), then re-encodes PNG stripping metadata.
- Reviews caught and fixed before commit: invalid migration SQL (missing `ADD`), avatar bytes now nulled on member removal, decode-before-dimension-check allocation bound, hash-slice panic guard. Handler-level auth/serving tests added per review.
- Verified: fmt/check clean (0 warnings), 18 client + 16 server tests (unit + DB-backed including handler authorization/serving), migration 0009 applied against a fresh Postgres (schema inspected).
