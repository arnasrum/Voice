# 03: Server media attachments and host limits

**What to build:** Store and serve authenticated chat attachments on text
channels and direct-message conversations with supported media validation,
draft uploads, message attachment limits, host upload/storage limits, and
retention cleanup. See the [spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [ ] Schema and protocol support attachment metadata on text-channel and direct messages (id, kind, display filename, canonical media type, byte size, image dimensions when applicable, authenticated download URL). A send accepts up to four pending upload ids, requires them to belong to the sender and target (a text channel or direct conversation), and accepts an empty body only when at least one attachment is present. Duplicate send retries return the retained message with the same attachments and never attach or count a draft twice.
- [ ] Add bearer-authenticated HTTP upload for an active, non-archived text channel or an accessible direct conversation, and authenticated fetch by attachment id. Channel attachments require an active server member; direct-message attachments require one of the two active conversation participants. Pending uploads are not fetchable. Retained-message attachments are served with a safe canonical content type and no public URL. Uploads and attachment bytes are stored in PostgreSQL.
- [ ] Validate uploads by content, not just the declared type: PNG/JPEG/WebP images are size/dimension bounded, checked to at most 4096×4096 and re-encoded to PNG; Ogg/MP3/WAV/FLAC audio and MP4/WebM video are signature-checked and stored without transcoding; unsupported/mismatched or empty files are rejected. Filenames are display-only, sanitized and bounded.
- [ ] Host limits `VOICE_UPLOAD_MAX_BYTES` (default 8 MiB, 1 KiB–64 MiB) and `VOICE_STORAGE_MAX_BYTES` (default 1 GiB, `0` disables uploads, up to 1 TiB) are parsed and enforced transactionally across channel and direct attachments. Storage counts pending drafts plus attachments on retained messages; concurrent uploads cannot exceed the limit. The home payload advertises the per-file limit; document both settings in `docs/self-hosting.md`.
- [ ] Pending drafts expire after one hour and are cleaned up at startup and periodically, bound to their uploader and channel or conversation target; unused drafts are not counted indefinitely. Retention pruning deletes attachments for both text and direct messages and frees storage in the same transaction/cleanup, while send receipts remain for idempotent expired-send handling. Archived channels reject new uploads/sends and existing retained attachments remain readable.
- [ ] Server tests cover upload validation/re-encoding, size and count limits, cross-member/cross-channel/cross-conversation/reused/expired drafts, empty-body rules, storage quota including pending and concurrent enforcement, disabled storage, idempotent resend, channel-member vs DM-participant vs nonparticipant/pending fetch rejection, archive rejection, expiry cleanup and retention freeing storage for both message kinds.
