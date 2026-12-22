# 01: GPUI shell and palette

**What to build:** The GPUI application skeleton in the client crate —
window, server rail, and channel sidebar rendered with the ported palette
system — behind the existing worker boundary. See the [spec](../spec.md).

**Blocked by:** none (spike validated the approach in a throwaway crate).

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [ ] `gpui`/`gpui_platform` pinned in the client; the app opens a window showing rail + sidebar + placeholder conversation pane at wide and narrow sizes.
- [ ] The Palette system (default dark palette, derived shades, <3:1 contrast discard, selection guard) is ported with its unit tests passing unchanged in expectations.
- [ ] The unselected rail keeps default chrome while the selected server's surfaces use its theme; theme restore on switch is immediate.
- [ ] Worker replies bridge into GPUI (channel drain + notify) with no busy-loop; egui UI still runs as the default entry point until ticket 05.
