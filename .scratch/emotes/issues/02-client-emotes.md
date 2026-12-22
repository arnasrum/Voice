# 02: Client emojis, custom emote rendering and admin controls

**What to build:** Add the built-in emoji picker, server custom emote rendering
in text channels and direct conversations, and admin emote management to the
GPUI client. See the [spec](../spec.md).

**Blocked by:** 01, better-text-and-media 06.

**Status:** ready-for-agent

Spec: [Emotes and server emotes](../spec.md).

- [ ] The client stores each server's active emote catalog from the home payload and refreshes it on the existing home refresh/reconnect flow. Emote images are fetched with bearer auth only from that server's own hash-versioned asset URL, cached by hash like thumbnails, and a failed or removed image decodes to no inline image.
- [ ] Message-body rendering in text channels and direct conversations belonging to that server resolves `:name:` tokens against the current catalog into inline images (scaled to line height, at most 32 px) with accessible label `:name:`. Unknown, deleted, malformed or failed tokens stay literal text. Emote tokens inside `http`/`https` URLs, preview metadata and non-body UI are never interpreted; links still render correctly.
- [ ] Text-channel and direct-message composers have an emote button opening a searchable picker with built-in Unicode emoji and current server custom emotes. Selecting a built-in emoji inserts its Unicode characters; selecting a custom emote inserts `:name: `; picker is keyboard/click operable and closes after selection. Archived channels show no composer/picker.
- [ ] Admins see a custom-emote management section in the existing Settings → Account admin area: active emote list with previews/names, a name field plus image file picker and upload action, and delete with confirmation. Non-admins see no controls. Client-side file checks and server errors (invalid name, duplicate/reserved, too large/invalid image, cap) render inline; a successful change refreshes home/catalog.
- [ ] Client tests cover catalog refresh, token parsing boundaries and URL/preview protection in channels and DMs, unknown/deleted/load-failure literal fallback, accessible names, emoji/custom picker search and insertion, archived-channel behavior, admin-only control visibility and upload/delete/error state.
