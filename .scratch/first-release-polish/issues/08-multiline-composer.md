# 08: Multiline composer

**What to build:** Make the composer a visibly multiline field: Shift+Enter
inserts a newline while Enter sends, the field grows with its content and
scrolls past a cap, and every other text input stays single-line. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [x] Extend the shared text input with a multiline mode for the channel/DM
      composer and edit composer: Enter submits, Shift+Enter inserts a newline,
      pasted newlines stay, caret movement/selection/clipboard work across
      lines, and the 8192-character limit still applies. Join, sign-in, search,
      admin and other form inputs remain single-line with Enter submitting.
- [x] Give clear visual multiline feedback: the composer frame starts at one
      line and auto-grows as content wraps or gains new lines up to a readable
      cap (about six lines), then scrolls internally with visible line breaks
      and scroll position; the attach/mention/emote/Send controls stay aligned
      and usable, and the existing compact/wide composer layout and tests are
      updated for the growing height.
- [x] Show a subtle newline hint (for example "Shift+Enter for a new line")
      without cluttering the compact composer, and keep disabled/pending/offline
      states legible.
- [x] Preserve Up-arrow edit when the composer is empty, draft switching,
      reply/mention/emote insertion and existing ids/labels; add rendered tests
      for Shift+Enter, auto-grow, cap/scroll, alignment and Enter-to-send;
      verify live on macOS and record limits.

## Implementation notes

- `TextInput` gains an opt-in `multiline` mode used only by the channel/DM
  composer and the edit composer; every other input keeps the existing
  single-line row renderer. Enter emits `Submit`; Shift+Enter inserts `\n`;
  pasted CRLF/CR/LF are normalized to `\n` in multiline inputs, while
  single-line inputs collapse line breaks to spaces. The existing 8192-char
  limit, undo stack, selection/clipboard, and `PasteImage` event remain shared.
- Multiline rendering uses wrapped `StyledText` for visible hard/soft line
  breaks, a shaped caret overlay matching the text layout, and a vertical
  scroll viewport capped at six 20 px lines (120 px). The caret is kept in
  view by minimal vertical scroll on typing, Backspace/Delete, undo, redraw,
  Up/Down, Home/End, and restored drafts. A thin scrollbar thumb reports the
  position when content exceeds the cap. No per-frame line-range collection is
  retained; line ranges are shaped on demand for vertical navigation.
- Up from empty still emits `EditLast`. Unmodified Up/Down and Home/End move
  across visual (including soft-wrapped) lines; Command/Ctrl Home/End and
  Up/Down move to document edges. Wide channel/DM composers show a subtle
  "Shift+Enter for a new line" hint under the row; compact layouts omit it.
  Flex min-width constraints were added to the chat column/wrapper so the
  multiline input cannot force the shell wider than the window.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  warning in unrelated `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — **183 passed**, including rendered
  tests for one/two-line growth, trailing newline, soft wrapping, six-line cap
  and internal scroll/caret visibility, scrollbar bounds/thumb state, aligned
  composer controls, wide-only hint, compact hint absence, offline/disabled
  state, Enter-to-send, Shift+Enter in channel/DM edit composers, Up/Down/
  selection/copy across hard and soft-wrapped lines, document Home/End,
  CRLF/line-break paste handling, single-line form submit/sanitization, edit
  Enter-to-save, Up-edit when empty, and the 8192-char limit.
- Live macOS (Apple Silicon) verification: fresh-HOME dev-profile client built
  and launched against `https://localhost:8443/`; `/tmp/voice-ticket08-main.png`
  confirms the one-line composer layout and compact chrome.
  `/tmp/voice-ticket08-multiline3.png` confirms a six-line capped composer with
  wrapped/hard line breaks, bottom-scrolled content, visible caret and the thin
  scrollbar thumb. Because OS keyboard automation is unavailable in this
  environment, the live multiline state was populated through a temporary
  profile/smoke preload hook that was removed before the final build and test
  run; typing, selection, paste and edit interactions were verified through
  rendered GPUI tests.
- Limits: the tiling window manager caps the live window below the 760 px wide
  breakpoint, so the wide hint/layout and keyboard interactions were verified
  in 1100×750 rendered tests rather than live OS input. Live caret/scrollbar
  visual inspection was on the compact window; Linux/Windows were not run.
