# 05: Verify server appearance

**What to build:** Exercise 0.5 end-to-end (two servers with different
looks, uploads, fallbacks, hostile palette) and record outcomes and limits.
Do not mark verified for modes that went untested.

**Blocked by:** 01, 02, 03, 04.

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [ ] Two servers with different icons/themes/avatars: each client's selected-server theme, rail icon, and member avatars match that server only; switching servers swaps appearance immediately.
- [ ] Member avatar upload by one member appears to another member (messages + voice roster) without restart; clearing reverts to the placeholder on both.
- [ ] Admin icon/theme changes apply as above; a non-admin cannot set them (controls hidden and endpoint rejected).
- [ ] A low-contrast palette is discarded client-side (default theme shown); focus/selection/offline indicators remain legible under a valid custom palette.
- [ ] Offline/unavailable server: cached thumbnails/placeholders render, theme falls back to default, and nothing blocks text/voice.
- [ ] Record outcomes in this ticket, including platforms actually exercised.
