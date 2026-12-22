# 04: Client media attachments and on-demand playback

**What to build:** Add attachment staging, authenticated upload/send and
inline image/audio/video attachment UI to the GPUI client, including explicit
on-demand playback and no persistent media cache. See the
[spec](../spec.md).

**Blocked by:** 03.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [ ] The composer has an attach file action for regular non-empty files, pre-checks the home-advertised upload limit, stages up to four attachments with filename/size/remove controls, and allows send with either body text or attachments. Switching channel/server clears staged files; errors keep the composer usable; archived channels cannot attach/send.
- [ ] Sending uploads staged files with bearer auth, then sends the message with the upload ids and its send id. Pending UI shows upload/send state; upload failure does not send the message, send rejection/time-outs show failed/unconfirmed state and retry reuses already-uploaded ids, and accepted/reconciled responses attach the final metadata to the message. Only same-origin authenticated attachment URLs are fetched.
- [ ] Image attachments fetch from the server with auth, decode with bounds and render inline inside a bounded preview; failed/expired images show a filename/size placeholder instead of breaking the message. Attachments-only messages render without an empty body bubble; reply previews and mentions still compose normally.
- [ ] Audio attachments render inline cards with explicit play/pause; bytes are fetched only on first explicit play, playback never autoplays, stops any other inline audio, and shows errors beside the card. Video attachments render cards with an explicit Play action that fetches on demand to a temporary file and opens the OS default player; no embedded video decoder is added, playback errors are shown, and temporary files are not persistent.
- [ ] Attachment bytes are held in memory (or short-lived video temp files) and are dropped with the message/expiry; there is no persistent attachment cache. Message retention expiry removes the cards and stops inline audio. Existing text-only sends, direct messages and retry/reconcile behavior remain intact.
- [ ] Client tests cover staging limits/removal, upload/send failure and retry reuse, attachment-only messages, authenticated fetch path/origin checks, image decode failures, explicit fetch/play state with no autoplay, stop-other-audio, video temp cleanup and expiry cleanup.
