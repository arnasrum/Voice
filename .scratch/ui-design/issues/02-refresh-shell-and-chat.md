# 02: Refresh shell and chat surfaces

**What to build:** Apply the design tokens and primitives to the main GPUI
surfaces while preserving behavior and responsive breakpoints. See the
[design pass spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Desktop UI design pass](../spec.md).

- [x] Wide layout: server rail (brand mark, DMs, server tiles, add-server, settings), channel sidebar, members sidebar and DM list have distinct surface levels, consistent rounded controls, selected/hover states, clearer section labels and compact unread/mention badges. Server/member placeholder avatars keep their generated colors and initials.
- [x] Compact layout: top navigation, channel strip and voice strip become cohesive compact bars with consistent button/chip sizing, readable selected states and less dead vertical chrome; the 760 px breakpoint and compact controls remain usable.
- [x] Chat/direct headers, status/error notices, empty/loading states and archived/offline states use the new hierarchy (title, muted type/status, notice surfaces) rather than bare text lines. Channel and DM headers align with the compact bars.
- [x] Message rows use the canvas/panel hierarchy, clearer author/timestamp/edited hierarchy, subtle row hover, compact quiet action controls, quote blocks with accent edge, readable body text, and restyled link preview cards and image/audio/MP4 cards. Keep all existing ids, scroll anchors, media controls, player backgrounds required by tests, and explicit fetch-on-click behavior.
- [x] Composer area (both channel and direct), edit composer, attachment chips, reply/mention pickers and call bar use the shared button styles and consistent spacing, radii and colors; disabled/pending states remain legible without relying on color alone.
- [x] Add focused rendered tests/assertions for visual consistency where useful (for example equal composer control heights) and keep the full client test suite green. 
