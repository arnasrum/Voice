# 02: Apply the selected server's theme

**What to build:** The desktop client applies the selected server's theme
palette to its chrome while that server is selected, with the spec's
contrast discard and immediate restore on switch. See the
[spec](../spec.md).

**Blocked by:** 01 (theme in the home payload).

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [ ] The default theme is redesigned as part of this ticket: the current light default is replaced with a considered dark palette (accessible text contrast, legible surfaces/borders/selection) used whenever no valid server theme applies.
- [ ] While a server with a theme is selected, panels/window/text/selection use its palette (derived shades computed client-side); selecting another server (or a server without a theme) restores the default palette in the same frame.
- [ ] A palette whose `text` color contrasts below 3:1 against `background` or `surface` is discarded wholesale in favor of the default theme.
- [ ] Selected/offline/focus indicators keep shapes, icons, and text under any palette — state is never conveyed by color alone.
- [ ] Unit tests cover palette mapping, derived shades, and the contrast discard (passing, failing, and boundary palettes).
- [ ] The unselected server rail keeps its default chrome; only the selected server's surfaces change.
