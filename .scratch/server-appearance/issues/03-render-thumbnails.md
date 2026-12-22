# 03: Render server and member thumbnails

**What to build:** The desktop client shows the server thumbnail in the rail
and sidebar and member thumbnails beside messages and in voice rosters,
with the existing placeholders as fallback. See the [spec](../spec.md).

**Blocked by:** 01 (image endpoints and home-payload URLs).

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [ ] The rail tile and sidebar header show the server icon when the server has one; otherwise the existing letter tile.
- [ ] Message rows and voice roster entries show the member's avatar when set; otherwise the existing generated placeholder (initial on stable color).
- [ ] Thumbnails are fetched on demand, cached in the profile directory keyed by content hash, center-cropped square for display, and placeholders show until/unless loading succeeds.
- [ ] A changed or cleared thumbnail (new hash, or null in the home payload) replaces the cached image without a restart.
- [ ] Failed fetches (offline, 404 after removal) degrade to placeholders and never block text or voice.
