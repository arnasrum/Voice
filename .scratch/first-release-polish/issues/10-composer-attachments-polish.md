# 10: Composer attachments polish

**What to build:** Make attaching files feel like a desktop chat app:
drag-and-drop, visible per-file state, cancel and retry, with the existing
validation, limits and upload protocol. See the [polish spec](../spec.md).

**Blocked by:** 08.

**Status:** ready-for-agent

- [ ] Accept dropping files onto the composer/chat pane and pasting files from
      the clipboard through the same staging/validation path as the attach
      button (images, audio, video, ZIP), including the existing 4-file and
      server-admin upload-size limits with clear inline errors. Show a visible
      drop-target state while dragging.
- [ ] Show per-file upload state on the composer and pending message
      (queued/uploading/ready/failed with readable text or bytes), mark the
      message pending while uploads run, and make failures visible next to
      the affected file instead of only a generic notice.
- [ ] Allow removing/cancelling a staged or in-flight attachment, retrying a
      failed upload without duplicating already-uploaded files, and sending
      once all required uploads are ready; cancelled uploads leave no staged
      attachment and do not block send.
- [ ] Preserve edit mode, reply context, mention chips, draft text, archived/
      offline restrictions and the existing Send behavior in channel and DM
      composers.
- [ ] Add rendered/client tests for drop/paste staging, validation errors,
      upload state transitions, cancel, retry and send gating; verify live on
      macOS and record limits.
