# Better text and media

Status: ready-for-agent

This is the 0.3 slice from [the vision](../../docs/vision.md). Make server text
channels easier to follow and richer without making the client fetch external
sites on its own. Direct-message conversations keep their existing one-to-one
behavior.

Tickets: [01](issues/01-server-conversation-context.md), [02](issues/02-client-conversation-context.md), [03](issues/03-server-media-attachments.md), [04](issues/04-client-media-attachments.md), [05](issues/05-server-link-previews.md), [06](issues/06-client-link-previews.md), [07](issues/07-verify-better-text-and-media.md).

## Decisions

- **Scope:** replies, mentions, sidebar unread/mention markers, attachments and
  link previews apply to server text channels. Existing direct messages keep
  their current history, unread dot and plain-text behavior.
- **Replies:** a message may reply to one retained message in the same text
  channel. The reply carries the target's id and the server includes a bounded
  preview (target author, timestamp and the first 160 characters of the body
  with whitespace collapsed) from the retained target when serving history or
  the live message. No separate copy of the target body is stored: when the
  target expires or is removed, the relation is cleared and the reply remains
  as an ordinary message. Replies do not create threads or nested reply chains.
  Replying to a missing, expired or other-channel target is rejected.
- **Mentions:** mentions are structured membership IDs on a message, not text
  parsing. A message stores at most 16 distinct active members other than its
  author; unknown, removed, self or cross-server IDs are dropped by the server.
  The composer selects members explicitly and keeps removable mention chips
  alongside the body; the body still contains the readable `@DisplayName`.
  Mention notification is derived from the stored IDs, so renaming a member or
  editing the body text cannot create phantom mentions.
- **Unread and mention markers:** read position is profile-local, keyed by
  server origin and text channel, like direct-message read state. It is not a
  server read receipt. The server provides each member's latest retained
  message id and latest retained message id that mentions that member, and
  pushes lightweight activity for all text channels. Full message bodies are
  still only sent for the selected channel. Selecting a channel and loading its
  latest history, or receiving live messages while it is selected, advances the
  read position. Unselected channels show an unread marker; if an unread
  message mentions the current member, a distinct mention marker takes
  precedence. Markers use text/shape/icon in addition to color. Own messages
  never make a channel unread or mention the author.
- **Attachments:** a message has at most four attachments. A message body may
  be empty only when at least one attachment is present; otherwise the current
  1–4096 UTF-8-byte body rules remain. Supported uploads in 0.3 are images
  (PNG, JPEG, WebP), audio (Ogg, MP3, WAV, FLAC) and video (MP4, WebM). Images
  are decoded with a pixel/size bound, checked to at most 4096×4096 and
  re-encoded to PNG to strip metadata; audio and video are magic-byte checked
  and stored without transcoding. Filenames are display metadata only and are
  never used as storage paths.
- **Upload and storage limits:** hosts configure
  `VOICE_UPLOAD_MAX_BYTES` (default 8 MiB, accepted 1 KiB–64 MiB) and
  `VOICE_STORAGE_MAX_BYTES` (default 1 GiB; `0` disables new uploads, accepted
  up to 1 TiB). Limits are enforced server-side. Storage counts pending uploads
  plus attachments on retained messages. Pending uploads are one-time drafts
  bound to the uploader and channel, expire after one hour, and are cleaned up
  when unused. The home payload advertises the per-file upload limit so the
  client can pre-check files. Host configuration is documented in
  `docs/self-hosting.md`.
- **Attachment ownership and retention:** uploads and downloads use bearer
  authenticated HTTP, not the text WebSocket. Attachment bytes live in
  PostgreSQL with their message so database backups cover them; URLs are never
  public. Only active members can fetch an attachment, and only while its
  message is retained. Pending drafts are not fetchable. Retention deletes a
  message and its attachment bytes in the same transaction and frees storage.
  Clients do not keep attachment bytes in a persistent cache, so expired
  content cannot outlive the server's retention.
- **Image, audio and video presentation:** images render inline in the message
  with a bounded preview. Audio renders as an inline card with an explicit
  play/pause control that fetches and plays only after a click. Video renders
  as a card with an explicit Play action that fetches on demand and opens the
  downloaded file in the operating system's default player; the client does
  not embed a video decoder in 0.3. Playback errors are shown beside the
  attachment. Audio and video never autoplay, and playing one stops any other
  inline audio playback. Staged files are in-memory UI state; if the app exits
  before sending, those drafts expire on the server.
- **Link previews:** the server detects the first `http`/`https` URL in a
  message body and fetches one preview after the message is accepted, without
  blocking delivery. Reader clients receive preview metadata from their server
  and never contact the destination site when a chat opens. A stored preview
  contains the final destination domain and page title; titles are stripped of
  markup/control characters, whitespace-collapsed and capped at 200 characters.
  No preview images, descriptions or external page content are stored. If the
  URL is disabled, unreachable, blocked, non-HTML, redirected too often or has
  no title, no preview is stored and the URL remains ordinary clickable text.
- **Server-side outbound safety:** preview fetches use only public internet
  destinations, reject loopback/private/link-local/multicast/metadata and
  userinfo URLs, re-check each redirect (at most three), cap the response at
  64 KiB and time out within three seconds. Hosts can disable outbound previews
  with `VOICE_LINK_PREVIEWS=off`; the default is on. Preview rows follow message
  retention.
- **Links in the client:** only explicit `http`/`https` URLs are clickable.
  A click opens the URL in the operating system browser; opening a message or
  channel never opens a link or contacts an external host. A preview card shows
  the destination domain and title when present and opens the same URL on an
  explicit click; when no preview is available the plain link remains usable.

## Out of scope

- Message editing/deletion, reactions, threads or nested reply chains, rich
  text/Markdown rendering, inline mention highlighting beyond the mention chip
  and marker, and custom emoji.
- File types outside the supported list, server-side transcoding, generated
  video thumbnails, embedded video decoding, persistent media downloads, and
  cloud/object-storage backends.
- Reply, mention, attachment or link-preview support in direct messages.
- Server-synchronized read receipts, push notifications, and email/desktop
  notifications.
- Link previews for multiple URLs in one message or preview cards that contact
  external sites from the client.
