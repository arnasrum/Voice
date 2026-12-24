# 06: Configurable voice shortcuts

**What to build:** Let users set keyboard shortcuts for voice actions,
including toggle mute, toggle deafen and push-to-talk. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Add configurable application shortcuts for at least **Toggle mute**,
      **Toggle deafen** and **Push-to-talk**. Existing push-to-talk stays
      supported, but its binding becomes a full shortcut/chord (modifiers plus
      key) rather than only a single unmodified key; preserve the current
      default key if no existing custom value needs changing.
- [ ] Provide a clear shortcut capture UI (in Settings → Shortcuts or the
      existing voice/audio shortcut section, without duplicating PTT in two
      places): click to capture, show `Press shortcut…`, Escape cancels,
      Backspace/Delete or an explicit Reset clears/resets, display the
      platform-appropriate modifier names (Cmd on macOS, Ctrl on Linux), and
      reject or clearly resolve conflicts with existing shell shortcuts and
      each other (for example Alt+Shift+M mark read/unread).
- [ ] Set sensible defaults: toggle mute and toggle deafen have explicit
      modifier shortcuts, and push-to-talk defaults to its current key. Users
      can customize each binding, reset to defaults, and persist bindings in
      the profile across restarts; migrate existing
      `audio_settings.push_to_talk_key` values without losing them.
- [ ] Match current voice semantics: mute/deafen toggle the active call when
      pressed; push-to-talk transmits only while held, remains subject to
      manual mute, releases/cancels on key-up, window focus loss or call end,
      and never fires while typing in a text input, while capturing a binding,
      or from an open modal. Define and document application-wide vs
      OS-global behavior; OS-global hotkeys are out of scope unless separately
      requested.
- [ ] Show the configured bindings in Settings → Shortcuts (with current
      values, not only hard-coded defaults), keep existing non-voice shortcut
      listings accurate, and add tests for capture/clear/reset, conflict
      handling, persistence/migration, mute/deafen toggles, push-to-talk
      keydown/keyup/release behavior, and suppression during typing/modals
      across macOS and Linux modifier conventions.
