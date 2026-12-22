# 03: Render server and member thumbnails

**What to build:** The desktop client shows the server thumbnail in the rail
and sidebar and member thumbnails beside messages and in voice rosters,
with the existing placeholders as fallback. See the [spec](../spec.md).

**Blocked by:** 01 (image endpoints and home-payload URLs).

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [x] The rail tile and sidebar header show the server icon when they have one; otherwise the existing letter tile.
- [x] Message rows and voice roster entries show the member's avatar when set; otherwise the existing generated placeholder (initial on stable color).
- [x] Thumbnails are fetched on demand, cached in the profile directory keyed by content hash, center-cropped square for display, and placeholders show until/unless loading succeeds.
- [x] A changed or cleared thumbnail (new hash, or null in the home payload) replaces the cached image without a restart.
- [x] Failed fetches (offline, 404 after removal) degrade to placeholders and never block text or voice.

## Implementation notes

- **Worker fetch + cache** (`worker.rs`, `api.rs`): new `Command::FetchThumbnail(origin, path)` / `Reply::Thumbnail`; the worker uses the membership token, validates the URL stays on the origin (`Origin::asset_endpoint`, https/host/port check so the bearer token never leaves the server), caps responses at 8 MiB, and fully decodes PNGs with 1024×1024 + 64 MiB allocation limits before returning or caching (`image` crate, `png` feature). Cache files live at `<profile>/thumbnails/<v>.png` (v = content-hash prefix from the URL), written atomically via `NamedTempFile` in a 0700 dir with 0600 files; corrupt cache files are discarded and refetched. Cached bytes get a header dimension check on read.
- **GPUI render** (`gpui_shell.rs`): rail tiles, sidebar header (icon 24px + server name, letter placeholder when absent), message avatars (28px) and voice roster entries (20px, same `avatar_element` helper, `ObjectFit::Cover`, rounded circle). `ensure_thumbnails` requests only the server icons plus avatars for selected-server message authors + voice-presence participants, deduplicated, with at most 4 in flight; failed URLs are remembered (cleared for that server on the next reachable home payload). `prune_thumbnails` drops cached decodes for URLs no longer referenced by any home payload; membership-lost/home-error paths clear `server_icon`.
- **Reviews fixed pre-commit**: cleared `server_icon` on membership lost (stale icon); added client-side PNG dimension/allocation validation + cache poison prevention; pruned thumbnail maps on home updates; raised 4 MiB response cap to 8 MiB (worst-case 1024² RGBA PNG); restricted requests from all members to displayed authors/participants with a 4-request concurrency cap.
- **Verified**: `cargo fmt --all -- --check` clean; `cargo check --workspace --all-targets` 0 warnings; `cargo test --locked --workspace` → 36 client (incl. asset-origin, cache key/round-trip, PNG validation tests) + 16 server tests pass. Live smoke against the dev server with a fresh member: uploaded icon + avatar rendered in rail/sidebar and message row; cache files created (`thumbnails/<hash>.png`, 0700/0600); changing both uploaded images to new hashes created new cache files and rendered the new blue icon/yellow avatar; clearing both via API restored letter tiles/placeholders while stale cache files remained. Home refresh is driven by existing `FetchHome` triggers (opening Account settings / reconnect / retry), not a push; test verified updates across restarts, not mid-session push. Voice roster image rendering uses the same tested helper; live presence not captured (no click/voice automation available). Failed-fetch placeholder path is implemented/tested at the validation/cache layer; a live 404-after-removal was not exercised.
