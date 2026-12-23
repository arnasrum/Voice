# 02: Client emojis, custom emote rendering and admin controls

**What to build:** Add the built-in emoji picker, server custom emote rendering
in text channels and direct conversations, and admin emote management to the
GPUI client. See the [spec](../spec.md).

**Blocked by:** 01, better-text-and-media 06.

**Status:** done

Spec: [Emotes and server emotes](../spec.md).

- [x] The client stores each server's active emote catalog from the home payload and refreshes it on the existing home refresh/reconnect flow. Emote images are fetched with bearer auth only from that server's own hash-versioned asset URL, cached by hash like thumbnails, and a failed or removed image decodes to no inline image.
- [x] Message-body rendering in text channels and direct conversations belonging to that server resolves `:name:` tokens against the current catalog into inline images (scaled to line height, at most 32 px) with accessible label `:name:`. Unknown, deleted, malformed or failed tokens stay literal text. Emote tokens inside `http`/`https` URLs, preview metadata and non-body UI are never interpreted; links still render correctly.
- [x] Text-channel and direct-message composers have an emote button opening a searchable picker with built-in Unicode emoji and current server custom emotes. Selecting a built-in emoji inserts its Unicode characters; selecting a custom emote inserts `:name: `; picker is keyboard/click operable and closes after selection. Archived channels show no composer/picker.
- [x] Admins see a custom-emote management section in the existing Settings → Account admin area: active emote list with previews/names, a name field plus image file picker and upload action, and delete with confirmation. Non-admins see no controls. Client-side file checks and server errors (invalid name, duplicate/reserved, too large/invalid image, cap) render inline; a successful change refreshes home/catalog.
- [x] Client tests cover catalog refresh, token parsing boundaries and URL/preview protection in channels and DMs, unknown/deleted/load-failure literal fallback, accessible names, emoji/custom picker search and insertion, archived-channel behavior, admin-only control visibility and upload/delete/error state.


## Verification (2026-12-23)

- `Home.emotes` now populates `ShellServer.emotes` through `upsert_home`; reconnect/home refresh replaces the catalog and prunes removed emote images from the in-memory cache.
- Emote assets are requested through `Command::FetchThumbnail` only for catalog URLs matching the server's `/v1/emotes/{id}?v=<hex>` hash-versioned form; the existing worker reuse path validates PNG bytes, decodes with caps, caches by hash on disk, and sends bearer auth only to the emote's own origin.
- Markdown inline rendering splits plain styled spans on `:name:` tokens only when the name exists in the current server catalog and the validated image is loaded. Tokens inside link/URL spans and code are skipped; unknown, deleted, malformed, boundary-invalid, or failed-image tokens remain literal. Inline emote images are line-height sized (≤28 px, max 32), carry accessible labels of `:name:`, and `Role::Image`.
- Text-channel and DM composers include a smile icon button opening a searchable picker (`emote-picker`, `emote-search-input`) with built-in Unicode emoji and the current server's custom emotes. Search filters names/keywords; Enter selects the first match, Tab/Enter/Space activates options, click selects options, and selecting inserts Unicode or `:name: ` then closes and refocuses the composer. Escape closes the picker. Archived channels have no composer or picker and state toggling is rejected.
- Settings → Account shows admin-only Custom emotes management: active list with previews/names, name field, image picker with client-side 256 KiB/magic validation, upload action, delete confirmation, inline error/notice states, and automatic `FetchHome` refresh after successful upload/delete. Non-admins never render the section.
- Tests added for admin/client catalogs, URL validation, token boundaries/fallbacks, URL/preview protection, accessible label, channel and DM rendering, picker search/insertion/keyboard/click/archived behavior, admin visibility, client validation, upload/delete commands and reply state, and emote catalog/asset refresh.
- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` clean.
- `env -u DATABASE_URL cargo test --locked --workspace` — **148 client + 56 server tests passed**.
