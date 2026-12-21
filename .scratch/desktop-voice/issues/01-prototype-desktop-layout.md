# 01: Prototype server switching during a call

**What to build:** A throwaway desktop prototype to decide how server navigation, channel navigation, chat, and a pinned call strip fit together at normal and narrow widths.

**Blocked by:** None.

**Status:** ready-for-agent

Spec: [Desktop layout and criterion 1](../spec.md#desktop-layout).

- [x] Walk through opening a saved server, switching text channels, and switching servers while a call stays on the original server. Use clearly distinct server and channel names, including two servers with the same name but different addresses.
- [x] At normal and narrow widths, show where navigation collapses, how to reopen it, and how the original call remains visible and controllable. Exercise the flow with keyboard and mouse before choosing a layout.
- [x] Capture the chosen layout, focus behavior, and how selected and offline states are distinguished for ticket 02. Keep throwaway code off the main branch; do not replace the shipped client in this ticket.

## Handoff to ticket 02

**Chosen: A — Server rail.** At desktop widths, keep a compact server rail and a separate channel sidebar beside the conversation. The server tree put channels below the selected server, moving navigation when switching. The chat-first layout made switching a two-step action at all widths. The rail gives routine switching a stable, direct target.

- At narrow widths, replace the rail and sidebar with labeled **Servers** and **Channels** buttons. Open a non-modal chooser over the conversation so **Mute** and **Leave** remain usable. Keep the call strip anchored below the conversation, not inside either chooser. It identifies the call's server and room even when the conversation is on another server.
- Focus the selected item when a chooser opens. Close restores focus to its opener; widening with an open chooser moves focus to the equivalent visible desktop selector. Keep scroll position when changing the call's mute state, and do not intercept editing keys while the composer is focused.
- Mark selected and offline states separately and without relying only on color. Show the selected server's address in the conversation context; expose each server's address by hover and keyboard focus on the rail, and show it inline in the narrow server chooser. Keep offline cached history distinguishable from live chat.
- The prototype collapsed at 740 CSS pixels. Treat this as a tested starting point, not a fixed native breakpoint: collapse when the server rail, channel sidebar, and usable composer no longer fit.

## Verification

Compared all three variants in Chromium with mouse input at 1120 × 720 and keyboard input at 360 × 600. The selected variant also passed keyboard selection at the wider size and mouse-driven room replacement and leave at the narrower size. Checked duplicate names, address and offline cues, call controls with a chooser open, focus restoration including on resize, composer arrows, and history position during mute. The prototype simulated server state and media; native macOS and Linux verification belongs to [ticket 02](02-build-desktop-layout.md).

Source: `prototype/desktop-layout-02` (`0ad1b11fe7`), `.scratch/desktop-voice/desktop-prototype.html`. The prototype is not shipped.
