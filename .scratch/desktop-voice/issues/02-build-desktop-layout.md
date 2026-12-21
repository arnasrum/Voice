# 02: Build the desktop layout

**What to build:** Ship the selected server rail, text and voice sidebar, conversation pane, and pinned call strip using the existing client behavior.

**Blocked by:** [01](01-prototype-desktop-layout.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), criterion 1.

Design: Build the [chosen server rail layout and focus behavior](01-prototype-desktop-layout.md#handoff-to-ticket-02). The three interactive variants are archived on `prototype/desktop-layout-02` (`0ad1b11fe7`); do not ship the prototype code.

- [ ] Identify the selected server and channel. Distinguish offline servers and same-named servers without relying on color alone. Make the server and channel selectors usable at normal and narrow widths with keyboard and mouse.
- [ ] Keep the channel title and active composer visible while scrolling. Make authors, timestamps, and delivery states legible. Preserve read-only archived conversations and distinguish pending, failed, and unconfirmed sends from accepted ones.
- [ ] Keep the active voice server, room, connection, microphone state, mute, and leave controls visible while the member switches servers or sends text. Browsing never moves the call; explicitly joining a different room replaces it.
- [ ] Verify the real desktop surface on Apple Silicon macOS and x86-64 Linux with two saved servers and a live call.
