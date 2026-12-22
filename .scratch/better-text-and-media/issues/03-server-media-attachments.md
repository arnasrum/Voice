# 03: Server media attachments and host limits

**What to build:** Store and serve authenticated chat attachments on text
channels and direct-message conversations with supported media validation,
draft uploads, message attachment limits, host upload/storage limits, and
retention cleanup. See the [spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [x] Schema and protocol support attachment metadata on text-channel and direct messages (id, kind, display filename, canonical media type, byte size, image dimensions when applicable, authenticated download URL). A send accepts up to four pending upload ids, requires them to belong to the sender and target (a text channel or direct conversation), and accepts an empty body only when at least one attachment is present. Duplicate send retries return the retained message with the same attachments and never attach or count a draft twice.
- [x] Add bearer-authenticated HTTP upload for an active, non-archived text channel or an accessible direct conversation, and authenticated fetch by attachment id. Channel attachments require an active server member; direct-message attachments require one of the two active conversation participants. Pending uploads are not fetchable. Retained-message attachments are served with a safe canonical content type and no public URL. Uploads and attachment bytes are stored in PostgreSQL.
- [x] Validate uploads by content, not just the declared type: PNG/JPEG/WebP images are size/dimension bounded, checked to at most 4096×4096 and re-encoded to PNG; Ogg/MP3/WAV/FLAC audio and MP4/WebM video are signature-checked and stored without transcoding; unsupported/mismatched or empty files are rejected. Filenames are display-only, sanitized and bounded.
- [x] Host limits `VOICE_UPLOAD_MAX_BYTES` (default 8 MiB, 1 KiB–64 MiB) and `VOICE_STORAGE_MAX_BYTES` (default 1 GiB, `0` disables uploads, up to 1 TiB) are parsed and enforced transactionally across channel and direct attachments. Storage counts pending drafts plus attachments on retained messages; concurrent uploads cannot exceed the limit. The home payload advertises the per-file limit; document both settings in `docs/self-hosting.md`.
- [x] Pending drafts expire after one hour and are cleaned up at startup and periodically, bound to their uploader and channel or conversation target; unused drafts are not counted indefinitely. Retention pruning deletes attachments for both text and direct messages and frees storage in the same transaction/cleanup, while send receipts remain for idempotent expired-send handling. Archived channels reject new uploads/sends and existing retained attachments remain readable.
- [x] Server tests cover upload validation/re-encoding, size and count limits, cross-member/cross-channel/cross-conversation/reused/expired drafts, empty-body rules, storage quota including pending and concurrent enforcement, disabled storage, idempotent resend, channel-member vs DM-participant vs nonparticipant/pending fetch rejection, archive rejection, expiry cleanup and retention freeing storage for both message kinds.

## Implementation notes

- Migration `0012_attachments.sql` adds the PostgreSQL attachment table (bytes, metadata, channel/conversation and nullable text/direct message links with cascade, draft expiry index); `0013_attachment_only_messages.sql` relaxes existing message body checks so attachment-only sends can store an empty body.
- Protocol adds `AttachmentKind`, `Attachment`, `AttachmentDraft`, message/request attachment fields with serde defaults, and `Home.upload_max_bytes`. Client changes are compile-only for ticket 04.
- Store methods scope drafts to uploader and target, enforce at most four unique attachments, lock quota checks with a transaction advisory lock, exclude and prune drafts older than one hour, attach drafts atomically with sends, load attachments into history/conversations, and check parent-message retention on fetch. Retention pruning runs transactionally and cascades attachment deletion.
- HTTP endpoints: bearer-authenticated `POST /v1/channels/{id}/attachments`, `POST /v1/direct/{id}/attachments`, and `GET /v1/attachments/{id}`. Uploads sniff content, allow PNG/JPEG/WebP with dimensions bounded to 4096×4096 and re-encoded to PNG, signature-check Ogg/MP3/WAV/FLAC and MP4/WebM, sanitize filenames, and enforce the per-file limit on both uploaded and re-encoded bytes. Fetches require an active member and return canonical content types with `nosniff`, private no-store cache headers, and an ETag.
- `VOICE_UPLOAD_MAX_BYTES` and `VOICE_STORAGE_MAX_BYTES` parse defaults, boundaries, empty values, and invalid values; both are passed through `compose.yaml` and documented in `docs/self-hosting.md`. Startup and periodic cleanup remove expired drafts.

## Verification

- `cargo fmt --all -- --check` clean
- `cargo check --workspace --all-targets` 0 warnings
- `cargo test --locked --workspace -- --test-threads=1` → **110 tests pass (74 client + 36 server)** against a fresh PostgreSQL 17 container
- Added server coverage for upload validation/re-encoding (including JPEG metadata stripping, WebP conversion, MP4/WebM container rejection, and post-reencode size limit), size/count limits, draft scoping and expiry, empty bodies, idempotent resend, quota with pending/concurrent uploads and disabled storage, retention cutoff fetch behavior and storage freeing for both message kinds, HTTP auth/archive/fetch rules, and config parsing.
- Independent review found four issues (post-reencode size limit, retention-aware fetch, loose MP4/WebM signatures, and missing image re-encode tests); all were fixed and re-reviewed with no remaining findings.
