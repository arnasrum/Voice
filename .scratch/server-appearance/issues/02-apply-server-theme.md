# 02: Apply the selected server's theme

**What to build:** The desktop client applies the selected server's theme
palette to its chrome while that server is selected, with the spec's
contrast discard and immediate restore on switch. See the
[spec](../spec.md).

**Blocked by:** 01 (theme in the home payload).

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [x] The default theme is redesigned as part of this ticket: the current light default is replaced with a considered dark palette (accessible text contrast, legible surfaces/borders/selection) used whenever no valid server theme applies.
- [x] While a server with a theme is selected, panels/window/text/selection use its palette (derived shades computed client-side); selecting another server (or a server without a theme) restores the default palette in the same frame.
- [x] A palette whose `text` color contrasts below 3:1 against `background` or `surface` is discarded wholesale in favor of the default theme.
- [x] Selected/offline/focus indicators keep shapes, icons, and text under any palette — state is never conveyed by color alone.
- [x] Unit tests cover palette mapping, derived shades, and the contrast discard (passing, failing, and boundary palettes).
- [x] The unselected server rail keeps its default chrome; only the selected server's surfaces change.

## Implementation notes

- `Palette` in `crates/client/src/main.rs`: four theme colors plus derived shades (window/extreme/outline/inactive/hover/selection/call fills) by channel mixing. Applied per frame via `ctx.set_visuals` after reply processing, resolved from the selected server's home theme; the rail scopes itself to the default palette visuals, and the voice bar scopes text to the call server's palette.
- Default palette: background #101216, surface #1B1F27, text #E8EAF0 (15.6:1 on background), accent #969EFF.
- Reviews caught and fixed pre-commit: non-ASCII hex panic (byte-wise parsing now), accent-on-selection contrast 2.26:1 (selection fill deepened to 0.55 mix + text-contrast guard with surface fallback, selected labels use text color), rail inheriting themed text (scoped default visuals), one-frame-late application (apply after `receive`), dark widget `bg_fill` defaults under light themes, theme dropped on home refresh (now applied), hardcoded light-green speaking color under light themes (darkened).
- Verified: fmt/check clean, 26 client + 16 server tests (incl. boundary 3:1, guard, non-ASCII). Fresh binary screenshot confirms the new dark default. Themed egui screenshot was blocked by a macOS keychain prompt for the new binary; palette behavior was visually confirmed in the Iced spike instead (see spike report) — egui themed view itself remains un-screenshotted.
