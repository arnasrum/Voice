# Server appearance

Status: ready-for-agent

A host can give a server its own look: the server serves a thumbnail and a
theme, and the client applies that server's theme only while it is selected.
Each member can also set a thumbnail for their membership on that server.
This is the 0.5 slice from [the vision](../../docs/vision.md).

Tickets: [01](issues/01-serve-thumbnails-and-theme.md), [02](issues/02-apply-server-theme.md), [03](issues/03-render-thumbnails.md), [04](issues/04-upload-appearance.md), [05](issues/05-verify-server-appearance.md).

## Decisions

- **Server thumbnail (icon):** one image per server deployment, set by an
  admin (0.4 admin role), shown in the client's server rail and sidebar.
  Without one, the existing letter tile stands in.
- **Member thumbnail (avatar):** one image per membership, set by that
  member, shown beside their messages and in voice rosters. Without one, the
  existing generated placeholder (initial on a stable membership-derived
  color) stands in. It is visible only to that server's members.
- **Image handling (server):** uploads are PNG/JPEG/WebP, at most 2 MiB and
  1024×1024 decoded. The server decodes and re-encodes to PNG (stripping
  metadata) and stores the blob with its SHA-256. Images are served only to
  authenticated members of that server, with `ETag` = the hash and
  `Cache-Control: private, immutable` semantics via a `?v=<hash-prefix>`
  version parameter in the URLs the home payload carries.
- **Theme:** a server-set palette of four sRGB hex colors — `accent`,
  `background`, `surface`, `text` — set or cleared by an admin. The client
  applies it only while that server is selected (panel/window fills, body
  text, selection accent; other shades derived) and restores the default
  theme immediately when another server is selected. If `text` lacks
  contrast (below 3:1 against `background` or `surface`), the client
  discards the whole theme and uses the default — a hostile or broken
  palette can never make the UI illegible.
- **State stays legible:** themes only recolor fills, text, and accent.
  Selected/offline/focus indicators keep their existing shapes, icons, and
  text and never depend on color alone.
- **Default theme redesign:** the current default (light) palette is
  retired as part of this work. Ticket 02 replaces it with a considered
  default palette (dark surfaces, accessible contrast, state indicators
  legible) that server themes override per selected server. The old light
  default is not preserved as a user-selectable theme in this slice.
- **Client caching:** thumbnails are cached in the profile directory keyed
  by content hash, fetched on demand, and the placeholder shows until (and
  unless) the image loads. Display center-crops to square; there is no
  cropping UI.
- **Removal:** clearing a thumbnail (member or admin) or removing a member
  deletes the stored image; clients fall back to placeholders. Clearing the
  theme restores the default palette everywhere.

## Out of scope

- A theme editor or preview beyond the admin fields; per-member or
  per-device themes; themes applied to unselected servers' chrome.
- Animated thumbnails, uploads beyond the size/dimension limits above, and
  public/unauthenticated image URLs.
- Image attachments in chat (0.3) — this spec is only server/member identity
  imagery.
