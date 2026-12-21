# 02: Build the desktop layout

**What to build:** Ship the selected server rail, text and voice sidebar, conversation pane, and pinned call strip using the existing client behavior.

**Blocked by:** [01](01-prototype-desktop-layout.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), criterion 1.

Design: Build the [chosen server rail layout and focus behavior](01-prototype-desktop-layout.md#handoff-to-ticket-02). The three interactive variants are archived on `prototype/desktop-layout-02` (`0ad1b11fe7`); do not ship the prototype code.

- [x] Identify the selected server and channel. Distinguish offline servers and same-named servers without relying on color alone. Make the server and channel selectors usable at normal and narrow widths with keyboard and mouse.
- [x] Keep the channel title and active composer visible while scrolling. Make authors, timestamps, and delivery states legible. Preserve read-only archived conversations and distinguish pending, failed, and unconfirmed sends from accepted ones.
- [x] Keep the active voice server, room, connection, microphone state, mute, and leave controls visible while the member switches servers or sends text. Browsing never moves the call; explicitly joining a different room replaces it.
- [x] Verify the real desktop surface on Apple Silicon macOS and x86-64 Linux with two saved servers and a live call.

## Verification

### Passed

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets`, and `cargo test --locked --workspace` (4 tests).
- x86-64 Linux real desktop under Xvfb with two isolated Compose servers both named Campfire (`18943` and `19043`) and two saved memberships:
  - Joined both servers, joined voice on Alpha Stage, switched text channels and servers with the call controls staying active on Alpha Stage, and sent text on the other server during the call.
  - At 360 × 520, confirmed Servers/Channels buttons, non-modal chooser over the conversation with call strip still controllable, Escape restoring focus to the picker and Return reopening the chooser, mute label update, explicit switching to Bravo Stage, and leave.
  - Stopped server B: its chooser row showed the address and Offline while server A stayed usable. Archived channel showed read-only history without a composer. A 4,097-byte send showed Failed with Retry; seeded history showed author, UTC timestamp, latest messages, pinned channel title, and pinned composer while scrolling.
- Apple Silicon macOS real desktop with the same two isolated Campfire servers, run on an empty OmniWM workspace so the client window stayed key:
  - Joined both servers through the real join form, joined voice on Alpha Stage, switched servers while the call stayed on Alpha Stage (call strip showed "Other server"), and sent text on Bravo Text during the call; the sent message displayed its server UTC timestamp.
  - At 360 × 520, confirmed the Servers chooser over the conversation with the call strip still controllable, Escape/Return focus round-trip, mute label update, explicit switching to Bravo Stage, and leave.
  - Stopped server B: its chooser row showed "Text offline" while server A stayed usable; Alpha Archive showed read-only history without a composer; a 4,097-byte send showed Failed with Retry.
  - Seeded Alpha Text history showed author name, author ID, and UTC timestamp per message; clicking a channel returned keyboard focus to the composer (verified via accessibility focus).
- Independent spec and code-quality review completed. Material findings fixed before this record: wide breakpoint now accounts for gutter width, Escape no longer closes the chooser while the composer is focused, the "Text offline" distinction is restored, composer refocus after channel choice is restored, and author ID is visible text again. Remaining review notes are judgement-call duplication/smell suggestions in layout helpers, left as-is.

### Outstanding

- Pending and unconfirmed send states were not driven end-to-end; their labels and existing state transitions remain intact in `chat.rs`, and the failed-send state was driven on both platforms.
