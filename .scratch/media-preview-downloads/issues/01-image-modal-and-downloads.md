# 01: Fullscreen image modal and attachment downloads

Status: done

**What to build:** Clicking an uploaded image opens a fullscreen image modal
with the filename/size, a Download action and a Close action. Image and video
attachment cards also offer Download. Downloads use the existing authenticated
same-origin attachment route and save to a path chosen in the native save
dialog.

Spec: [Image preview and media downloads](../spec.md).

- [x] Clicking a loaded image attachment opens an in-window fullscreen modal
      showing the image fit-to-window on a dimmed backdrop, with its name/size,
      a `Download` button (`image-modal-download`) and a `Close` button
      (`image-modal-close`). Backdrop click and Escape close it. The backdrop
      prevents clicks reaching the chat underneath.
- [x] Image and video attachment cards show a `Download` action
      (`image-download-*`, `video-download-*`). Image cards remain clickable to
      open the modal. Download controls disable with `Downloading…` while busy
      and show a readable error beside the card/modal when dialog, transport,
      or file-write saving fails; Cancel leaves the attachment state unchanged.
- [x] Choosing a save path fetches the exact attachment bytes through the
      worker/auth path, writes them off the UI thread, and reports success by
      clearing the pending state and writing the file. Paths and filenames are
      sanitized through the normal attachment display name rules; no arbitrary
      URL is fetched.
- [x] Add focused client tests for modal open/close/Escape/backdrop behavior,
      card download buttons and pending/error state, save-dialog cancellation,
      exact byte download writing, and worker download command/reply plumbing.
      Keep existing media playback and message-action tests green.


## Verification (2026-12-23)

- Image cards open an in-window fullscreen modal on a dimmed occluding backdrop; content fit-to-window, Close, Escape, and backdrop click dismiss it. Opening the modal moves focus to the shell root so typing/Enter cannot edit or send from the hidden composer; closing restores composer focus. Modal and card Download controls share pending/error state.
- Downloads prompt for a save path, send `Command::DownloadAttachment` through the authenticated worker fetch path, and write exact bytes off the UI thread. Cancel leaves state unchanged; failures show readable card/modal errors.
- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` clean; client tests cover fullscreen bounds, backdrop/content click handling, Escape/Close, keyboard isolation while open, image-card and modal/video Download controls, pending re-click guard, exact-byte file writing, cancel, transport error, unwritable-path write failure, directory-path rejection, card/modal error rendering, and worker download reply plumbing.
- Live OS modal/save-dialog screenshots were not captured; rendered GPUI tests cover the full changed surface.
