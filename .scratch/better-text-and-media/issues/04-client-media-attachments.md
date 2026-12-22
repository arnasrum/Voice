# 04: Client media attachments and on-demand playback

**What to build:** Add attachment staging, authenticated upload/send and
inline image/audio/video attachment UI to the GPUI client for text channels and
direct conversations, including explicit on-demand playback and no persistent
media cache. See the [spec](../spec.md).

**Blocked by:** 03.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [x] The text-channel and direct-message composers have an attach file action for regular non-empty files, pre-check the home-advertised upload limit, stage up to four attachments with filename/size/remove controls, and allow send with either body text or attachments. Switching channel, server or open conversation clears staged files; errors keep the composer usable; archived channels cannot attach/send.
- [x] Sending uploads staged files with bearer auth to the current text-channel or direct-conversation target, then sends the message with the upload ids and its send id. Pending UI shows upload/send state; upload failure does not send the message, send rejection/time-outs show failed/unconfirmed state and retry reuses already-uploaded ids, and accepted/reconciled responses attach the final metadata to the message. Only same-origin authenticated attachment URLs are fetched.
- [x] Image attachments fetch from the server with auth, decode with bounds and render inline inside a bounded preview in text channels and direct conversations; failed/expired images show a filename/size placeholder instead of breaking the message. Attachments-only messages render without an empty body bubble, direct-message list rows show an attachment label when the last message has attachments and no body, and reply previews still compose normally.
- [x] Audio attachments render inline cards with explicit play/pause; bytes are fetched only on first explicit play, playback never autoplays, stops any other inline audio, and shows errors beside the card. Video attachments render cards with an explicit Play action that fetches on demand to a temporary file and opens the OS default player; no embedded video decoder is added, playback errors are shown, and temporary files are not persistent.
- [x] Attachment bytes are held in memory (or short-lived video temp files) and are dropped with the message/expiry; there is no persistent attachment cache. Message retention expiry removes cards and stops inline audio in both text channels and direct messages. Existing text-only sends, retry/reconcile behavior and direct-message drafts remain intact.
- [x] Client tests cover staging limits/removal, upload/send failure and retry reuse, attachment-only messages and direct-list label, authenticated fetch path/origin checks, image decode failures, explicit fetch/play state with no autoplay, stop-other-audio, video temp cleanup and expiry cleanup in both channel and direct-message views.

## Implementation notes

- Added `crates/client/src/media.rs`: bounded regular-file reads (symlink/directory rejection), size formatting, client content-type sniffing, bounded PNG validation/decode, inline audio playback via rodio/cpal with non-blocking startup and polled errors, media-type-based temporary video files with magic-byte validation, and monitored OS default-player launch with exit status reporting.
- Added `UploadTarget`, `AttachmentError`, `Api::upload_attachment` (bearer auth, filename query, content type, 600s per-request transfer timeout) and `Api::fetch_attachment` (same-origin `asset_endpoint`, bearer auth, bounded response). Worker commands/replies upload staged bytes and fetch attachment bytes with per-origin credentials.
- `ShellState` stages up to four files from the home-advertised limit, clears staged files on channel/server/DM switches, blocks archived/unavailable targets, and shows filename/size/remove controls and errors. Submit uploads missing drafts, sends the message with uploaded ids, tracks uploading/failed/unconfirmed pending rows, and retries reuse already-uploaded ids.
- Media bytes live only in memory keyed by origin + attachment id and are scoped to the visible conversation; expiry/navigation prunes images, audio bytes, errors, active playback, and video temp files. Images decode off the UI thread, video validation/temp writes run off the UI thread, audio starts non-blocking with errors polled on the 100ms tick, and video player failures remove the temp file and show beside the card.
- Message rows render inline bounded images (with filename/size placeholder on loading/failure), audio play/pause/resume cards, and video Play cards; attachment-only messages suppress the empty body bubble; direct-list previews label attachment-only messages; pending rows show attachment names/sizes and state.

## Verification

- `cargo fmt --all -- --check` clean
- `cargo check --workspace --all-targets` 0 warnings
- `cargo test --locked --workspace -- --test-threads=1` → **125 tests pass (89 client + 36 server)** against a fresh PostgreSQL 17 container
- New client tests cover staged limits/removal/archive/switch/home limit, partial upload failure and retry id reuse, direct acceptance/list label, authenticated same-origin fetch and image decode failure, audio explicit fetch/pause/resume/stop-other/error polling, video media validation, background decode, temp-file cleanup, player-failure polling, and channel/DM expiry cleanup.
- Independent reviews found seven initial issues (transfer timeout, video suffix/validation, blocking audio startup, unmonitored player exit, UI-thread decode/write, cleanup gaps, missing body-bubble test) and a follow-up audio error/finished polling race; all were fixed and the focused race fix was rechecked against the final code.
- No persistent attachment cache is written; only short-lived video temp files are created and deleted on failure, expiry, navigation, or process drop. Live OS audio/video device playback was not manually exercised in a desktop session; state, decode/validation, and failure paths are covered by tests.
