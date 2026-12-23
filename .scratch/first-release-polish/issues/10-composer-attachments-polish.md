# 10: Composer attachments polish

**What to build:** Make attaching files feel like a desktop chat app:
drag-and-drop, visible per-file state, cancel and retry, with the existing
validation, limits and upload protocol. See the [polish spec](../spec.md).

**Blocked by:** 08.

**Status:** done

- [x] Accept dropping files onto the composer/chat pane and pasting files from
      the clipboard through the same staging/validation path as the attach
      button (images, audio, video, ZIP), including the existing 4-file and
      server-admin upload-size limits with clear inline errors. Show a visible
      drop-target state while dragging.
- [x] Show per-file upload state on the composer and pending message
      (queued/uploading/ready/failed with readable text or bytes), mark the
      message pending while uploads run, and make failures visible next to
      the affected file instead of only a generic notice.
- [x] Allow removing/cancelling a staged or in-flight attachment, retrying a
      failed upload without duplicating already-uploaded files, and sending
      once all required uploads are ready; cancelled uploads leave no staged
      attachment and do not block send.
- [x] Preserve edit mode, reply context, mention chips, draft text, archived/
      offline restrictions and the existing Send behavior in channel and DM
      composers.
- [x] Add rendered/client tests for drop/paste staging, validation errors,
      upload state transitions, cancel, retry and send gating; verify live on
      macOS and record limits.

## Implementation notes

- External file drags are handled on the chat pane with GPUI file-drop and
  drag-move listeners: dropping/pasting `ExternalPaths` routes into the shared
  `ingest_attachment_paths` path, which validates through `stage_attachment`
  (4-file cap, non-empty, upload-size cap, supported content detection) and runs
  reads off the UI thread. Composer/edit inputs opt into file-paste interception
  so non-chat form inputs keep normal text paste behavior. A generation token
  invalidates stale async reads after conversation/edit changes.
- The chat pane shows an accent “Drop files to attach” target only while files
  are dragged over a valid attach target and clears on drop/exit/mouse-up and
  when overlays are open; rejection errors surface in the composer when visible
  and as a pane-level error in archived/unavailable states.
- Staged attachments display `name · size · Queued` with an accessible remove
  action. Pending messages display each file’s own state (`Queued`,
  `Uploading…`, `Ready`, or `Failed — <error>`) and size, with per-file Cancel
  and Retry actions; cancel removes the attachment and dispatches the remaining
  body/uploads when the target is still sendable, retry uploads only the failed
  file, and already-uploaded files are never re-uploaded. Dispatch, message
  retry, and per-file retry re-check archived/unavailable targets; late upload
  replies for cancelled files are ignored.
- Reply context, mentions, draft text, edit rejection, and attachment clearing
  on conversation switches are preserved.

## Verification (2026-12-23)

- `cargo fmt -p voice-client` — clean.
- `cargo check -p voice-client --all-targets --offline` — passed (one
  pre-existing unrelated warning in `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — **196 passed**, including new tests
  for clipboard file paste, dropped-path ingestion, empty/too-large/>4-file
  validation, drop-target hover banner, queued/uploading/ready/failed pending
  rows, per-file cancel/retry without duplicate uploads, late cancelled upload
  response handling, archived-target send blocking, and existing attachment
  retry tests.
- `cargo build -p voice-client --offline` — passed (final binary smoke checked
  with a temp profile).
- Live macOS interaction limit: the local fixture profile/invite was no longer
  available and OS drag/keyboard automation is not granted, so Finder drag/drop
  and live upload timing were not driven through the real window. Those paths
  are covered by state/render tests; Linux/Windows live checks remain deferred.
