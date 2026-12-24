# 03: Cross-platform text editing shortcuts

**What to build:** Add standard macOS and Linux editing shortcuts to the shared
custom text input so typing and navigating text feels native in every field.
See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Support word-wise navigation and selection: macOS Option+Left/Right and
      Option+Shift+Left/Right; Linux Ctrl+Left/Right and
      Ctrl+Shift+Left/Right. Respect grapheme/UTF-8 boundaries and stop at
      word/punctuation boundaries like native text editors.
- [ ] Support word and line deletion: macOS Option+Backspace / Option+Delete,
      Cmd+Backspace (delete to line start) and Cmd+Fn+Delete where available;
      Linux Ctrl+Backspace / Ctrl+Delete (and Alt+Backspace if used by the
      desktop platform). Deletion works on the current selection as well.
- [ ] Extend existing line/document movement and selection: Home/End and
      Shift+Home/End, Cmd/Ctrl+Left/Right line edges, Cmd/Ctrl+Up/Down document
      edges, Shift+Up/Down with multiline visual movement, and Ctrl+A/E/K/W
      where appropriate for the platform. Preserve undo snapshots for all
      deletions and keep 8192-character/line normalization rules.
- [ ] Do not intercept unrelated shortcuts or insert control characters. Tab
      remains focus traversal and Enter/Shift+Enter behavior is unchanged.
- [ ] Extend deterministic text-input tests with macOS and Linux modifier
      combinations for word movement/selection, word/line deletion, home/end,
      multiline vertical selection, and undo; verify all fields using
      `TextInput` (composer, form fields, search) inherit the behavior.
