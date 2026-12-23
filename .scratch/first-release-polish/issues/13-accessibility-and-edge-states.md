# 13: Accessibility and edge states

**What to build:** A consistent accessibility and edge-state finish across the
shell: focus visibility, keyboard traversal, readable empty/loading/offline/
error states, truncation and color-independent state. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Apply visible tokenized focus rings and keyboard traversal consistently
      to shell navigation, lists, menus, dialogs and forms; ensure every action
      added in the polish pass is reachable and operable without a mouse, with
      sensible focus restoration when overlays close.
- [ ] Make empty, loading, offline, reconnecting, failed and archived states
      consistent across channel, DM, member, saved/profile, admin and settings
      surfaces, using text and shape as well as color, and avoiding layout
      jumps when state changes.
- [ ] Handle long server names, channel names, display names, message bodies,
      attachment names and timestamps in compact and wide windows by truncating
      or wrapping without hiding controls or breaking the 760 px compact
      layout.
- [ ] Audit contrast and state legibility across the default palette, a light
      server theme and a saturated custom theme; add or update contrast and
      rendered tests where new states/tokens are introduced.
- [ ] Capture live macOS screenshots of compact and wide states; record
      checks and limits (Linux deferred).
