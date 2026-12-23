# 01: Design tokens and UI primitives

**What to build:** Add semantic visual tokens derived from the server-provided
four-color `Palette` and shared GPUI primitives for buttons, section labels and
status notices. See the [design pass spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [Desktop UI design pass](../spec.md).

- [x] Extend `Palette` with semantic roles derived from the four server colors: canvas, sidebar/window fill, surface/raised panels, input fill, hover/row-hover fills, hairline and strong borders, secondary and muted text, accent text/ink, and success/warning/danger status colors. Refresh the default dark palette while keeping its existing accent (`#96a0ff`) and contrast behavior.
- [x] Add a small client UI module (`gpui_shell/ui.rs`) with reusable primary/secondary/danger button styling, section labels and status notices that use those tokens without changing existing ids, labels, click targets or Tab focus order.
- [x] Restyle the shared text input with the tokenized input fill, rounded corners, border/focus-accent border and consistent padding. Apply the button/notice primitives in at least the composer, edit composer, and call bar so the primitives are used rather than dead code.
- [x] Add unit tests that prove the default, light server theme and a saturated custom theme keep readable text/ink/accent/status contrast and ordered surface shades. Update existing palette expectations only where the refreshed default changes them.
- [x] Keep all existing client tests passing, including the rendered control/action tests and media slider bounds.
