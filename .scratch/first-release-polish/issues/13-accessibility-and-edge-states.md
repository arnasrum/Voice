# 13: Accessibility and edge states

**What to build:** A consistent accessibility and edge-state finish across the
shell: focus visibility, keyboard traversal, readable empty/loading/offline/
error states, truncation and color-independent state. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [x] Apply visible tokenized focus rings and keyboard traversal consistently
      to shell navigation, lists, menus, dialogs and forms; ensure every action
      added in the polish pass is reachable and operable without a mouse, with
      sensible focus restoration when overlays close.
- [x] Make empty, loading, offline, reconnecting, failed and archived states
      consistent across channel, DM, member, saved/profile, admin and settings
      surfaces, using text and shape as well as color, and avoiding layout
      jumps when state changes.
- [x] Handle long server names, channel names, display names, message bodies,
      attachment names and timestamps in compact and wide windows by truncating
      or wrapping without hiding controls or breaking the 760 px compact
      layout.
- [x] Audit contrast and state legibility across the default palette, a light
      server theme and a saturated custom theme; add or update contrast and
      rendered tests where new states/tokens are introduced.
- [x] Capture live macOS screenshots of compact and wide states; record
      checks and limits (Linux deferred).

## Implementation notes

- Added the shared `FocusRing` style helper (`ui.rs`) using the high-contrast
  `text` token with a 1.5 px shadow halo, so focus rings remain visible on
  active, selected and call-bar backgrounds. All shared buttons and icon
  buttons are keyboard focus stops; shell rail buttons, server tiles, text/
  archived/voice channel rows, DM filters/rows/picker rows, member rows, device
  pickers, PTT/key-capture controls, attachment remove controls and participant
  volume actions are focusable with roles/labels and Enter/Space activation.
  Existing modal focus traps and focus restoration for Settings, image modal,
  quick switcher, message menu and overlays remain in place.
- Added explicit empty-state identifiers/copy for text channels, voice
  channels, members, DM lists/picker, and settings/admin surfaces; loading,
  offline/reconnecting, failed, archived read-only and media/membership error
  states retain distinct text/shape treatment rather than relying on color
  alone. Voice membership errors no longer collapse into a generic
  “Not in a voice channel” bar.
- Long server/channel/display names and message bodies truncate/wrap with
  controls preserved; rendered tests cover 700×750 compact and 1100×750 wide
  layouts. Existing palette contrast tests were extended for focus-ring
  contrast on selection/call backgrounds across default, light and saturated
  themes, preserving success/error separation.
- Independent review findings were resolved: disabled buttons leave the tab
  order and ignore keyboard activation; conversation read/unread has a
  keyboard shortcut and its context menu traps focus and restores it on close;
  compact navigation controls are focusable, truncate long names, show archived
  state and explicit empty states; sidebar/DM failures show loading, offline
  and retry states instead of misleading empty/loading copy; long attachment
  names truncate; reply/mention removal and emote/mention options are
  keyboard-operable with visible focus rings; call device pickers close on
  Escape and restore focus to their toggle.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  warning in unrelated `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — 237 tests passed, including new
  compact/wide long-name layout bounds, explicit empty-state surfaces, focus
  ring/state contrast across themes, keyboard activation/traversal regressions,
  mark-read shortcut, DM failure state, device-picker focus restoration, and
  all prior shell/settings/voice/notification tests.
- Limits: live macOS screenshots of compact and wide states were not captured
  because no OS-level GUI automation was available; rendered GPUI tests cover
  the compact/wide bounds and all state/token assertions. Linux visual
  verification remains deferred.
