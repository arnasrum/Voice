# 04: Join and account form redesign

**What to build:** Replace the primitive stacked join/sign-in/reset pane with a
modern, cohesive credential experience that matches the rest of the desktop
app. See the [polish spec](../spec.md).

**Blocked by:** 02 (keyboard traversal should work in the redesigned controls).

**Status:** ready-for-agent

## Current problem (reference screenshot)

The current pane reads like an early-2000s web form: a wide 560 px column of
label + oversized empty outlined input boxes, three separate bordered mode
buttons, a flat page background with no card/hierarchy, heavy borders on every
field, and a small fixed-width submit button parked at the bottom left. There
is little grouping, rhythm or primary-action emphasis, and the form fills the
pane vertically without feeling intentional. This needs a structural visual
redesign, not small color/radius tweaks.

- [ ] Rebuild the unauthenticated join pane as an intentional modern layout:
      centered bounded card/surface on the canvas with comfortable outer
      margins, rounded corners, subtle surface/border contrast and stronger
      title/subtitle hierarchy (plus an optional compact brand mark/context
      line). Avoid a full-bleed bare form and avoid giant full-width empty
      boxes; target a refined form width (roughly 420–500 px) that stays
      spacious without feeling stretched.
- [ ] Replace the three boxy bordered mode tabs with a cohesive segmented/
      pill tab track (shared container, quieter unselected items, clear
      selected pill with readable contrast, hover/focus states). Preserve ids
      such as `join-tab-*`, `join-submit`, field ids and each mode's behavior.
- [ ] Redesign fields as compact modern form controls: consistent height and
      padding, subtle filled/surface treatment with hairline border, strong
      accent focus treatment, clear label typography above inputs, helpful
      placeholder contrast, and grouped sections/divisors (for example Server
      details vs Account/profile details) with deliberate vertical rhythm.
      Keep accessible labels (not placeholder-only), validation and password
      masking.
- [ ] Make the submit action unmistakably primary: full-width or footer-aligned
      accent button with consistent height/radius and coherent disabled/
      loading state; replace the currently tiny bottom-left button. Present
      errors as a readable inline notice/banner (not bare red text), and keep
      mode-specific fields from causing jarring layout shifts where practical.
- [ ] Keep the card usable and scrollable in compact windows without clipping
      controls, and verify default + light/custom server-theme contrast.
      Preserve all existing join/sign-in/reset validation, errors, focus
      targets, remembered credentials/plaintext fallback copy, accessibility
      roles and keyboard activation.
- [ ] Add/update rendered tests for layout bounds at wide and compact widths,
      control presence, focus order, selected tab styling and error/loading
      states. Apply the same form/control conventions to adjacent credential
      prompts (upgrade credentials, reset/display-name dialogs) where they
      reuse account primitives; do not create a second visual convention.
