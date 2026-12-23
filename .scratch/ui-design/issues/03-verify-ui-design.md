# 03: Verify the UI design pass

**What to build:** Verify the refreshed desktop UI in real rendered surfaces
and record outcomes and limitations. See the [design pass spec](../spec.md).

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [Desktop UI design pass](../spec.md).

- [ ] Run the formatted/checked workspace and full client tests after the final design edits; record commands and results.
- [ ] Capture and inspect real GPUI screenshots for the main chat/channel view and the DM view, plus a compact-width window (<=760 px). Confirm readable hierarchy, selected/hover styling, composer buttons, message actions, quotes, cards, notices and call bar. If OS window resizing is blocked by the desktop tiling environment, record the actual width used and verify wide layout with rendered bounds/tests instead.
- [ ] Verify a light or custom server theme renders readable text, borders, selected rows, buttons and status colors (using the server theme path or the rendered/token tests where a live theme switch is impractical).
- [ ] Exercise at least one edit composer and delete confirmation in the refreshed styling and verify no control ids/labels or behavior regressed.
- [ ] Record exact commands/tests, screenshots/observations, platforms and limits in this ticket; leave an item unchecked with the blocking reason if it cannot be exercised.
