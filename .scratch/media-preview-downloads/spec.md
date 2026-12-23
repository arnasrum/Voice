# Image preview and media downloads

Status: ready-for-agent

Make uploaded images feel native to the desktop shell and let people keep
media shared in chat.

## Tickets

- [01](issues/01-image-modal-and-downloads.md) — fullscreen image modal and
  download controls for image/video attachments.

## Decisions

- Image previews open in an in-window fullscreen modal, not an OS window.
  Backdrop click, Close, and Escape dismiss it.
- Downloads fetch through the existing authenticated same-origin attachment
  route and save to a user-chosen path using the platform save dialog.
- Image and video card/modal controls share the same download state; no
  server API or stored-message changes are needed.
