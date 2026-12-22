# 02: Direct messages in the desktop client

**What to build:** The client DM surface: sidebar section, conversation
pane reusing the channel message list/composer, unread dots, and starting
conversations. See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Direct messages](../spec.md).

- [ ] A Direct Messages sidebar section lists the signed-in member's conversations (other member's name/avatar, last-message preview); selecting one opens its history in the familiar pane with working composer/send.
- [ ] New conversations can be started from the member roster and from a picker in the DM section; reopening an existing pair navigates to it instead of duplicating.
- [ ] Unread conversations show a dot from locally stored last-read timestamps; opening a conversation clears it.
- [ ] Sending stops working (with an explanatory state, not a silent failure) when the other member was removed; channel text/voice behavior is unchanged.
- [ ] Narrow-window layout fits the DM section and conversation pane like channels.
