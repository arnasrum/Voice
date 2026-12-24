# 04: Join and account form redesign

**What to build:** Replace the primitive stacked join/sign-in/reset pane with a
polished, responsive form that matches the desktop design system. See the
[polish spec](../spec.md).

**Blocked by:** 02 (keyboard traversal should work in the redesigned controls).

**Status:** ready-for-agent

- [ ] Redesign the unauthenticated join pane as a centered, bounded card/panel
      on the canvas with deliberate padding, rounded surface, subtle border,
      clear title/subtitle hierarchy and balanced spacing instead of bare
      rows on the full surface.
- [ ] Style the mode switcher (Sign in / Join with an invite / Reset password)
      as a cohesive segmented control with readable selected emphasis, hover,
      focus and keyboard activation states. Preserve ids such as
      `join-tab-*`, `join-submit` and existing form field ids.
- [ ] Give each field a refined label/input treatment consistent with the
      shared TextInput tokens, clear spacing, placeholder/helper hierarchy,
      inline error placement near the form/fields, and a prominent primary
      submit action with coherent disabled/loading state. Keep the form
      usable at compact widths (scroll without clipping controls).
- [ ] Preserve all existing validation, join/sign-in/reset behavior, errors,
      focus targets, remembered credentials/plaintext fallback copy and
      accessibility roles; add/update rendered tests for layout bounds,
      control presence, focus order and state/theme readability (default and
      light theme).
- [ ] Check the same styling conventions in adjacent credential forms
      (upgrade credential prompt, reset/display-name dialogs) where they reuse
      the join/account primitives; avoid a second visual convention.
