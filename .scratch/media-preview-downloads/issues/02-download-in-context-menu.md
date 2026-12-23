# 02: Move downloads into the message context menu

Status: done

**What to build:** Remove visible Download buttons from image/video/ZIP cards
and the image modal; offer attachment downloads from the right-click message
menu. A single message can list one Download action per attachment.

Spec: [Image preview and media downloads](../spec.md).

- [x] Image, video, ZIP cards and the image modal no longer show Download
      buttons; download errors remain readable beside the attachment card.
- [x] Right-clicking a message lists `Download <name>` actions with a download
      icon for each attachment; clicking one closes the menu and starts the
      existing authenticated save-dialog download. Pending downloads show
      `Downloading <name>…` and do not queue duplicate prompts.
- [x] Rendered tests exercise image, video and ZIP downloads through the
      right-click menu and assert visible download buttons are absent.

## Verification (2026-12-23)

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` clean;
  rendered client tests cover the context-menu Download actions for image,
  video and ZIP attachments, focus/modal behavior without a modal download
  button, save-dialog cancel/error/write-failure paths, and exact-byte saves.
