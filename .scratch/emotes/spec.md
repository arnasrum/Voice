# Emotes and server emotes

Status: ready-for-agent

Let people add expressive emoji to messages, and let server admins give their
server a set of custom image emotes that members can use in text channels and
direct messages on that server.

Tickets: [01](issues/01-server-custom-emotes.md), [02](issues/02-client-emotes.md), [03](issues/03-verify-emotes.md).

## Decisions

- **Built-in emoji:** the desktop client offers a searchable built-in Unicode
  emoji picker in both text-channel and direct-message composers. Choosing an
  emoji inserts its Unicode characters as ordinary message text; there is no
  server storage or conversion of typed emoji shortcodes. Built-in emoji work
  on every server and in direct messages without a server catalog.
- **Custom server emotes:** each server can have active custom emotes, managed
  only by that server's admins, with no fixed count cap; admins moderate their
  own catalog. An emote is a static PNG, JPEG or WebP
  image at most 256 KiB and 256×256. The server decodes it with a pixel/size
  bound, checks the dimensions and re-encodes it to PNG to strip metadata.
  The bytes live in PostgreSQL with a SHA-256 hash; no animated formats,
  transcoding or client-supplied image bytes are stored.
- **Names:** an emote's name is its inline token `:name:`, matching
  `[a-z][a-z0-9_]{1,31}` (2–32 chars, lowercase). Names are unique per server
  and are never reused, including after deletion, so an old `:name:` can never
  silently start pointing at a different image. Admins add and delete emotes;
  replacing/renaming an existing emote is not part of this slice.
- **Serving and catalog:** the server exposes the active emote catalog (id,
  name and hash-versioned image URL) in the home payload, so clients refresh it
  on the same home-refresh/reconnect cycle as server appearance. Images are
  served only to authenticated active members of that server with private,
  immutable hash-versioned URLs; there are no public emote URLs. Deleting an
  emote removes its bytes from the catalog and frees storage while reserving
  its name; old messages containing that token render the literal `:name:`.
- **Rendering:** message bodies in a server's text channels and in direct
  conversations belonging to that server parse `:name:` tokens against that
  server's current emote catalog. A known token renders its image inline,
  scaled to the text line height (at most 32 px) with accessible name
  `:name:`; a token that is unknown, deleted or fails to load stays literal
  text. Tokens inside an `http`/`https` URL, preview metadata, titles or
  non-body UI are never interpreted as emotes. Emote images come only from the
  message's own server; clients may cache them by hash like thumbnails.
- **Composer picker:** an emote button opens a searchable picker containing the
  built-in Unicode emoji and the current server's custom emotes. Choosing a
  built-in emoji inserts the character; choosing a custom emote inserts
  `:name: ` as plain body text. Typing a valid `:name:` manually has the same
  meaning. The picker is available in text-channel and direct-message
  composers, is keyboard accessible, and does not appear for archived
  read-only channels.
- **Admin management:** admins manage server emotes from the existing admin
  section of Settings → Account: list current emotes, upload a name and image,
  and delete an emote with confirmation. Non-admins see no controls and the
  admin endpoints reject them. Validation, duplicate/reserved name, size and
  active-count errors are shown inline. After an admin change the client
  refreshes home; other members pick up the catalog on their next home
  refresh/reconnect (no live emote push in this slice).
- **Accessibility and fallback:** emote images have an accessible label of
  their token, do not rely on color, and never replace the readable text when
  loading fails. Picker entries are selectable by keyboard and show names.

## Out of scope

- Message reactions, custom emote reactions, animated/GIF emotes, stickers,
  emote packs/marketplaces, global/cross-server emote sharing, per-channel
  emote restrictions, emote rename/replace, non-admin uploads, and automatic
  conversion of typed built-in shortcodes such as `:smile:` into Unicode
  emoji.
- Emote rendering in link previews, sidebar/list previews, display names or
  channel names.
- Live catalog push; catalog changes arrive with the next home refresh or
  reconnect.
