# 04: Client media attachments and on-demand playback

**What to build:** Add attachment staging, authenticated upload/send and
inline image/audio/video attachment UI to the GPUI client for text channels and
direct conversations, including explicit on-demand playback and no persistent
media cache. See the [spec](../spec.md).

**Blocked by:** 03.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [ ] The text-channel and direct-message composers have an attach file action for regular non-empty files, pre-check the home-advertised upload limit, stage up to four attachments with filename/size/remove controls, and allow send with either body text or attachments. Switching channel, server or open conversation clears staged files; errors keep the composer usable; archived channels cannot attach/send.
- [ ] Sending uploads staged files with bearer auth to the current text-channel or direct-conversation target, then sends the message with the upload ids and its send id. Pending UI shows upload/send state; upload failure does not send the message, send rejection/time-outs show failed/unconfirmed state and retry reuses already-uploaded ids, and accepted/reconciled responses attach the final metadata to the message. Only same-origin authenticated attachment URLs are fetched.
- [ ] Image attachments fetch from the server with auth, decode with bounds and render inline inside a bounded preview in text channels and direct conversations; failed/expired images show a filename/size placeholder instead of breaking the message. Attachments-only messages render without an empty body bubble, direct-message list rows show an attachment label when the last message has attachments and no body, and reply previews still compose normally.
- [ ] Audio attachments render inline cards with explicit play/pause; bytes are fetched only on first explicit play, playback never autoplays, stops any other inline audio, and shows errors beside the card. Video attachments render cards with an explicit Play action that fetches on demand to a temporary file and opens the OS default player; no embedded video decoder is added, playback errors are shown, and temporary files are not persistent.
- [ ] Attachment bytes are held in memory (or short-lived video temp files) and are dropped with the message/expiry; there is no persistent attachment cache. Message retention expiry removes cards and stops inline audio in both text channels and direct messages. Existing text-only sends, retry/reconcile behavior and direct-message drafts remain intact.
- [ ] Client tests cover staging limits/removal, upload/send failure and retry reuse, attachment-only messages and direct-list label, authenticated fetch path/origin checks, image decode failures, explicit fetch/play state with no autoplay, stop-other-audio, video temp cleanup and expiry cleanup in both channel and direct-message views.
