# 09: Settings toggle focus and hover states

**What to build:** Fix the full-row white highlight when toggling settings and
audit missing hover/focus feedback across interactive controls. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

## Problem (reference screenshot)

Toggling Noise suppression highlights the entire horizontal row with a bright
white strip/shadow instead of a bounded control or deliberate row state. The
toggle row stretches to full width while the focus ring paints the full-width
box, so focus/toggle feedback looks like a layout artifact. Many other
clickable rows/controls also have no visible hover state.

- [ ] Replace the stretched focus-ring artifact on checkbox/toggle rows
      (`noise-toggle`, `ptt-toggle`, remember-me and similar settings toggles)
      with a deliberate modern setting-row/toggle treatment: bounded focus ring
      around the switch/checkbox or a subtle full-row highlight/border that
      does not paint a white strip across the card. Keep the whole row/label
      clickable if desired, with clear selected/checked state that does not rely
      on color alone, and visible keyboard focus.
- [ ] Audit and add consistent hover feedback for interactive controls that
      currently feel static: settings tabs/rows/device choices/checkboxes,
      secondary/icon/ghost buttons, form inputs and file/picker buttons,
      server/channel/member/DM rows, rail tiles/add-server/settings controls,
      menus/popovers and attachment/media actions. Use the shared palette
      hover tokens with smooth-but-restrained border/background/text changes;
      do not add animation/layout jumps.
- [ ] Make hover and focus states distinguishable (hover subtle, focus
      high-contrast ring) and theme-safe on default, light and saturated custom
      themes. Disabled controls must not look hoverable; diconnected/offline
      rows should not offer misleading hover feedback.
- [ ] Add/update rendered tests for toggle focus bounds/state, at least one
      representative hoverable row/button per major surface, and palette
      contrast checks; verify compact and wide settings layouts don't stretch
      toggles into bars.
