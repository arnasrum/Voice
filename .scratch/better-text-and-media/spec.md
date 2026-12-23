# Better text and media

Status: ready-for-agent

This is the 0.3 slice from [the vision](../../docs/vision.md). Make server text
channels and direct-message conversations easier to follow and richer without
making the client fetch external sites on its own. Replies, attachments and
link previews apply to both; mentions and channel-sidebar markers remain
text-channel features.

Tickets: [01](issues/01-server-conversation-context.md), [02](issues/02-client-conversation-context.md), [03](issues/03-server-media-attachments.md), [04](issues/04-client-media-attachments.md), [05](issues/05-server-link-previews.md), [06](issues/06-client-link-previews.md), [07](issues/07-verify-better-text-and-media.md).

## Decisions

- **Scope:** replies, attachments and link previews apply to server text
  channels and to one-to-one direct-message conversations on that server.
  Mentions and channel-sidebar unread/mention markers apply only to text
  channels; direct messages keep their existing profile-local unread dot and
  have no mention picker or mention metadata because the conversation is
  already addressed to the other participant.
- **Replies:** a message may reply to one retained message in the same text
  channel or direct-message conversation. The reply carries the target's id
  and the server includes a bounded preview (target author, timestamp and the
  first 160 characters of the body with whitespace collapsed) from the retained
  target when serving history or the live message. No separate copy of the
  target body is stored: when the target expires or is removed, the relation is
  cleared and the reply remains as an ordinary message. Replies do not create
  threads or nested reply chains. Replying to a missing, expired, other-channel
  or other-conversation target is rejected.
- **Mentions:** in text channels, mentions are structured membership IDs on a
  message, not text parsing. A message stores at most 16 distinct active
  members other than its author; unknown, removed, self or cross-server IDs are
  dropped by the server. The composer selects members explicitly and keeps
  removable mention chips alongside the body; the body still contains the
  readable `@DisplayName`. Mention notification is derived from the stored IDs,
  so renaming a member or editing the body text cannot create phantom mentions.
- **Unread and mention markers:** read position is profile-local, keyed by
  server origin and text channel, like direct-message read state. It is not a
  server read receipt. The server provides each member's latest retained
  message id by another member and latest retained message id by another member
  that mentions that member, and pushes lightweight activity for messages by
  other members in all text channels. Full message bodies are still only sent
  for the selected channel. Selecting a channel and loading its
  latest history, or receiving live messages while it is selected, advances the
  read position. Unselected channels show an unread marker; if an unread
  message mentions the current member, a distinct mention marker takes
  precedence. Markers use text/shape/icon in addition to color. Own messages
  never make a channel unread or mention the author. Direct messages keep their
  existing profile-local unread dot.
- **Attachments:** a message in a text channel or direct-message conversation
  has at most four attachments. A message body may be empty only when at least
  one attachment is present; otherwise the current 1–4096 UTF-8-byte body rules
  remain. Supported uploads in 0.3 are images (PNG, JPEG, WebP), audio (Ogg,
  MP3, WAV, FLAC) and video (MP4, WebM). Images are decoded with a pixel/size
  bound, checked to at most 4096×4096 and re-encoded to PNG to strip metadata;
  audio and video are magic-byte checked and stored without transcoding.
  Filenames are display metadata only and are never used as storage paths.
- **Upload and storage limits:** hosts configure
  `VOICE_UPLOAD_MAX_BYTES` (default 8 MiB, accepted 1 KiB–64 MiB) and
  `VOICE_STORAGE_MAX_BYTES` (default 1 GiB; `0` disables new uploads, accepted
  up to 1 TiB). Limits are enforced server-side. Storage counts pending uploads
  plus attachments on retained messages. Pending uploads are one-time drafts
  bound to the uploader and their text-channel or direct-conversation target,
  expire after one hour, and are cleaned up when unused. The home payload
  advertises the per-file upload limit so the client can pre-check files. Host
  configuration is documented in `docs/self-hosting.md`.
- **Attachment ownership and retention:** uploads and downloads use bearer
  authenticated HTTP, not the text WebSocket. Attachment bytes live in
  PostgreSQL with their message so database backups cover them; URLs are never
  public. Only active members can fetch a text-channel attachment, and only the
  two active participants can fetch a direct-message attachment; fetch is
  allowed only while its message is retained. Pending drafts are not fetchable.
  Retention deletes channel and direct-message attachments with their message
  in the same transaction and frees storage. Clients do not keep attachment
  bytes in a persistent cache, so expired content cannot outlive the server's
  retention. A direct-message list preview shows an attachment label when the
  last message has attachments and an empty body.
- **Image, audio and video presentation (text channels and direct messages):**
  images render inline in the message with a bounded preview. Audio renders as
  an inline card with an explicit play/pause control and always-visible time
  and volume sliders. Volume can be set before playback; seeking is disabled
  until playback has a known duration. Playback fetches and starts only after
  a Play click. The inline MP4 player on macOS and Linux has sound, pause,
  resume, replay, and visible time and volume sliders. WebM still opens in the
  operating system's default player. Video fetches only after Play. Playback
  errors are shown beside the attachment, and only one inline audio or video
  clip plays at a time.
  Staged files are in-memory UI state; if the app exits before sending, those
  drafts expire on the server.
- **Link previews:** the server detects the first `http`/`https` URL in a
  message body and fetches one preview after the message is accepted, without
  blocking delivery, for both text-channel and direct messages. Reader clients
  receive preview metadata from their server and never contact the destination
  site when a chat opens. A stored preview contains the final destination domain
  and page title; titles are stripped of markup/control characters,
  whitespace-collapsed and capped at 200 characters. No preview images,
  descriptions or external page content are stored. If the URL is disabled,
  unreachable, blocked, non-HTML, redirected too often or has no title, no
  preview is stored and the URL remains ordinary clickable text.
  Direct-message history and direct-list last-message payloads include stored
  preview metadata; no new live direct-message push is added in 0.3.
- **Server-side outbound safety:** preview fetches use only public internet
  destinations, reject loopback/private/link-local/multicast/metadata and
  userinfo URLs, re-check each redirect (at most three), cap the response at
  64 KiB and time out within three seconds. Hosts can disable outbound previews
  with `VOICE_LINK_PREVIEWS=off`; the default is on. Preview rows follow message
  retention.
- **Links in the client (text channels and direct messages):** only explicit
  `http`/`https` URLs are clickable. A click opens the URL in the operating
  system browser; opening a message or channel never opens a link or contacts
  an external host. A preview card shows the destination domain and title when
  present and opens the same URL on an explicit click; when no preview is
  available the plain link remains usable.

## Out of scope

- Message editing/deletion and standard/custom emotes are separate specs:
  [message editing and deletion](../message-edit-delete/spec.md) and
  [emotes](../emotes/spec.md). Reactions, threads or nested reply chains, rich
  text/Markdown rendering, and inline mention highlighting beyond the mention
  chip and marker are out of scope.
- File types outside the supported list, server-side transcoding, generated
  video thumbnails, inline playback of WebM, persistent media downloads, and
  cloud/object-storage backends.
- Mentions and mention markers in direct messages, and live/push direct-message
  delivery beyond existing list/history behavior.
- Server-synchronized read receipts, push notifications, and email/desktop
  notifications.
- Link previews for multiple URLs in one message or preview cards that contact
  external sites from the client.
