# 01: Composer controls and contextual message actions

**What to build:** Move Attach and Mention into the composer frame as compact
icon buttons, paste clipboard images as staged attachments, move Edit/Delete
behind right-click, support Up-arrow edit of the latest own message, add clearer
message separators and fix avatar initial centering.

Spec: [Conversation UX follow-up](../spec.md).

- [x] Channel and DM composers keep the input, Attach and Mention (channel only)
      in one bordered composer frame. Attach uses a paperclip icon and Mention
      uses an at-sign icon, both small theme-colored icon buttons with existing
      ids (`attach-btn`, `mention-btn`, `dm-attach-btn`). Send remains beside the
      frame and disabled states stay legible.
- [x] Command/Ctrl+V with an image clipboard entry stages a PNG/JPEG/WebP
      attachment named `pasted-image.*` through the existing staging and upload
      path. Text paste continues to insert text. Unsupported clipboard formats
      or unavailable attachment targets show an error instead of panicking.
- [x] Edit and Delete button ids are absent from message rows by default.
      Right-clicking an actionable message opens an anchored menu with the
      allowed Edit/Delete actions using the same ids and transitions. Clicking
      outside, pressing Escape, changing thread/server, or running an action
      closes the menu.
- [x] Pressing Up in the empty main composer starts editing the current user's
      latest editable message in the visible channel or DM. Up does nothing when
      the composer has text, the thread is offline/archived, or no editable own
      message exists.
- [x] Message rows have a visible separator and placeholder avatar initials sit
      visually centered inside the circle.
- [x] Add focused unit/rendered tests for clipboard image staging, Up-arrow edit,
      right-click menu visibility/transitions, and composer control placement;
      update existing message-action tests for contextual Edit/Delete.

## Verification (2026-12-23)

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` — clean.
- `env -u DATABASE_URL cargo test --locked --workspace` — **118 client + 50 server tests passed**.
- Tests added/updated: inline composer icon bounds and containment, clipboard PNG/JPEG/WebP staging plus unsupported-format error and text-paste fallback, pasted image during edit error, Up-arrow edit for channel and DM plus draft/archived/offline guards, right-click menu visibility/transitions, outside-click/Escape/disconnect/channel-switch closure, authorization variants, and existing edit/delete confirmation flows.
- Live GPUI screenshot `/tmp/ui-ticket01.png` inspected on macOS against the local dev server: paperclip and at-sign icons visibly render inside the composer frame; Send remains outside; message separators show; placeholder initials appear centered. The omniwm live window was compact (window captured 1286 logical px scaled output), so wide layout remained covered by the rendered test.
- Independent review findings resolved: disabled attach icon styling, image paste during edit surfaces `edit-error`, and stale menu state clears on disconnect/reconnect.
- Limits: OS-click automation for the right-click menu and clipboard paste was unavailable; both are covered by rendered tests, and the clipboard image rendering was not screenshot-captured after the native paste event.
