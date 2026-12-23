# 08: Multiline composer

**What to build:** Make the composer a visibly multiline field: Shift+Enter
inserts a newline while Enter sends, the field grows with its content and
scrolls past a cap, and every other text input stays single-line. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Extend the shared text input with a multiline mode for the channel/DM
      composer and edit composer: Enter submits, Shift+Enter inserts a newline,
      pasted newlines stay, caret movement/selection/clipboard work across
      lines, and the 8192-character limit still applies. Join, sign-in, search,
      admin and other form inputs remain single-line with Enter submitting.
- [ ] Give clear visual multiline feedback: the composer frame starts at one
      line and auto-grows as content wraps or gains new lines up to a readable
      cap (about six lines), then scrolls internally with visible line breaks
      and scroll position; the attach/mention/emote/Send controls stay aligned
      and usable, and the existing compact/wide composer layout and tests are
      updated for the growing height.
- [ ] Show a subtle newline hint (for example "Shift+Enter for a new line")
      without cluttering the compact composer, and keep disabled/pending/offline
      states legible.
- [ ] Preserve Up-arrow edit when the composer is empty, draft switching,
      reply/mention/emote insertion and existing ids/labels; add rendered tests
      for Shift+Enter, auto-grow, cap/scroll, alignment and Enter-to-send;
      verify live on macOS and record limits.
