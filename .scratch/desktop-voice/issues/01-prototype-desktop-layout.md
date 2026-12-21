# 01: Prototype server switching during a call

**What to build:** A throwaway desktop prototype to decide how server navigation, channel navigation, chat, and a pinned call strip fit together at normal and narrow widths.

**Blocked by:** None.

**Status:** ready-for-agent

Spec: [Desktop layout and criterion 1](../spec.md#desktop-layout).

- [ ] Walk through opening a saved server, switching text channels, and switching servers while a call stays on the original server. Use clearly distinct server and channel names, including two servers with the same name but different addresses.
- [ ] At normal and narrow widths, show where navigation collapses, how to reopen it, and how the original call remains visible and controllable. Exercise the flow with keyboard and mouse before choosing a layout.
- [ ] Capture the chosen layout, focus behavior, and how selected and offline states are distinguished for ticket 02. Discard throwaway code after the decision; do not replace the shipped client in this ticket.
