# 01: Serve thumbnails and theme from the server

**What to build:** The server stores and serves the server icon, member
avatars, and the server theme palette, with validation and home-payload
fields. See the [spec](../spec.md).

**Blocked by:** none beyond the shipped 0.4 accounts/admin work.

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [ ] Members can upload (PNG/JPEG/WebP, ≤2 MiB, ≤1024×1024) and clear their own avatar; the server decodes, re-encodes to PNG, stores blob + SHA-256, and rejects invalid/oversized images without storing anything.
- [ ] Admins can set/clear the server icon and set/clear the server theme (`accent`, `background`, `surface`, `text` hex colors); non-admins are rejected as with other admin endpoints.
- [ ] Authenticated members can fetch the server icon and any member's avatar (versioned by content hash, ETag set); non-members/anonymous requests are rejected. Removing a member deletes their avatar.
- [ ] The home payload carries the server icon URL, the theme palette (or null), and each member's avatar URL (or null), so clients need no extra round trips to discover appearance.
- [ ] Server tests cover upload validation/re-encoding, authorization (self vs admin vs non-member), serving/ETag, clearing, member-removal cleanup, and theme set/clear persistence.
