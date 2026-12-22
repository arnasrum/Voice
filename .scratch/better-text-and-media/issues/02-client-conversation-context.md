# 02: Client replies, mentions and unread markers

**What to build:** Add reply composition and reply context to text channels
and direct-message conversations, a channel member mention picker/chip flow,
and persisted per-channel unread/mention markers to the GPUI desktop client.
See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [ ] A message action starts a reply in both a text channel and an open direct conversation; the composer shows the target author and excerpt with a cancel control. Sending includes the target id and clears the reply state after acceptance; a rejected send keeps the draft/reply for retry. Switching channel, server or open conversation clears an unsent reply so it cannot be sent somewhere else; archived channels stay read-only for sending.
- [ ] Messages with reply previews render the quoted target above the message in text channels and direct conversations; clicking the quote scrolls/highlights the target when it is already in the loaded history and otherwise leaves the quote in place. Messages without a preview render normally, including replies whose target expired.
- [ ] The text-channel composer has an active-member mention picker excluding the current member. Selecting a member adds a removable mention chip and readable `@DisplayName` text, up to 16 IDs; removing the chip removes the ID, and typing text alone never creates a mention. Switching channel/server clears pending mention chips; sending includes only explicit chips. Direct-message composers have no mention picker or mention metadata.
- [ ] Text-channel rows show unread markers and a distinct mention marker (icon/text, not color alone) from profile-local read cursors keyed by origin and channel, plus server latest/activity metadata. Selecting a channel and loading its latest history, or receiving live messages while selected, advances the read cursor; unselected channels accumulate unread, and an unread mention for the current member shows the mention marker instead of the ordinary unread dot. Own messages never create markers. Direct-message unread dots keep their existing behavior.
- [ ] Read cursors persist across restart and stay isolated per server origin; reconnect activity catches up, opening a channel clears its marker, and archived channels can be read and cleared.
- [ ] Client state/widget tests cover reply start/cancel/channel-or-conversation switch/quote rendering in both text channels and direct messages, mention picker/chip limit/removal/typing, selected-only read advancement, background mention precedence, own-message exclusion, persistence, origin isolation and direct-message unread compatibility.
