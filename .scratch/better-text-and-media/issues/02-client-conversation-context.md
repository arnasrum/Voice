# 02: Client replies, mentions and unread markers

**What to build:** Add reply composition and reply context to text channels
and direct-message conversations, a channel member mention picker/chip flow,
and persisted per-channel unread/mention markers to the GPUI desktop client.
See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [x] A message action starts a reply in both a text channel and an open direct conversation; the composer shows the target author and excerpt with a cancel control. Sending includes the target id and clears the reply state after acceptance; a rejected send keeps the draft/reply for retry. Switching channel, server or open conversation clears an unsent reply so it cannot be sent somewhere else; archived channels stay read-only for sending.
- [x] Messages with reply previews render the quoted target above the message in text channels and direct conversations; clicking the quote scrolls/highlights the target when it is already in the loaded history and otherwise leaves the quote in place. Messages without a preview render normally, including replies whose target expired.
- [x] The text-channel composer has an active-member mention picker excluding the current member. Selecting a member adds a removable mention chip and readable `@DisplayName` text, up to 16 IDs; removing the chip removes the ID, and typing text alone never creates a mention. Switching channel/server clears pending mention chips; sending includes only explicit chips. Direct-message composers have no mention picker or mention metadata.
- [x] Text-channel rows show unread markers and a distinct mention marker (icon/text, not color alone) from profile-local read cursors keyed by origin and channel, plus server latest/activity metadata. Selecting a channel and loading its latest history, or receiving live messages while selected, advances the read cursor; unselected channels accumulate unread, and an unread mention for the current member shows the mention marker instead of the ordinary unread dot. Own messages never create markers. Direct-message unread dots keep their existing behavior.
- [x] Read cursors persist across restart and stay isolated per server origin; reconnect activity catches up, opening a channel clears its marker, and archived channels can be read and cleared.
- [x] Client state/widget tests cover reply start/cancel/channel-or-conversation switch/quote rendering in both text channels and direct messages, mention picker/chip limit/removal/typing, selected-only read advancement, background mention precedence, own-message exclusion, persistence, origin isolation and direct-message unread compatibility.

## Implementation notes

- `PendingSend`/`DirectPending` retain reply target ids (and channel mentions) across rejected-send retries. `PendingReply`, `MentionChip`, `MessageRowSnapshot`, `reply_quote_text`, and `composer_extras` implement the composer bar, chips/picker, quote display, and scoped clear-on-switch behavior.
- Read cursors live in profile `channel-reads.json` keyed by origin + channel. `ChannelSummaries` snapshots and body-free `ChannelActivity` update per-channel marker state; `channel_marker` prioritizes mention over unread; selecting/loading latest history, selected live messages, own accepted messages, re-click reload, and leave-DM reload advance the cursor. Background servers/channels and DM views do not advance cursors.
- Server-side text selection is cleared when leaving a server or entering DM view (`ClearSelection`); only the visible channel view reads latest history, and returning/re-clicking/leaving DM view reloads latest history. Quote clicks target `ScrollAnchor` for loaded messages and `highlight_message`; unloaded targets leave the quote static.

## Verification

- `cargo fmt --all -- --check` clean
- `cargo check --workspace --all-targets` 0 warnings
- `cargo test --locked --workspace` → **74 client + 29 server tests pass**
- New client tests cover reply/mention send+retry and view-switch clearing in channels and DMs, mention picker self-filter/cap/remove/send metadata/no-chip typing, archived send blocking, reply quote data/expired fallback, summary-driven markers/read precedence/persistence/reload/origin isolation, background History read isolation, selection ClearSelection/Read command flows, re-click reload, and DM-view/no-open-DM read guards.
- Live GPUI smoke (Apple Silicon macOS, dev stack rebuilt with migration 0011): screenshot `/tmp/ticket02-client.png` shows the narrow-layout reply quote, per-message Reply actions, composer `@` button, Random unread `•`, and Zeta mention `@` badge with General selected. OS input automation was not used to click Reply or open the mention picker in the live window; those interactions are covered by state tests. Wide sidebar visual capture was not repeated; it shares the same marker badge helper.
- Independent review found selection/read-state gaps and test gaps; fixed with selection clearing, guarded read advancement, and added tests. Recheck found the DM-list-view read guard gap; fixed (`!dm_view` guard) with a regression test, final suite passes.
