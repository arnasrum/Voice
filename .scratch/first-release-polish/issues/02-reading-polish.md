# 02: Reading polish

**What to build:** Give conversations a Slack/Discord-like reading rhythm:
grouped messages, local timestamps, day separators, an unread divider,
jump-to-present, and clear empty/loading/offline states. See the
[polish spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

- [ ] Group consecutive messages from the same member within about five
      minutes (and not across a day boundary, reply context, or pending/failed
      state) so the author and timestamp appear once per group while profile
      popup, context menu, edit and reply behavior stay available.
- [ ] Show timestamps in local time with a readable short form; full date/time
      is available on hover/focus and in the accessible label. Add day
      separators (Today / Yesterday / localized date) between days.
- [ ] When a conversation opens with unread messages, show a "New" divider
      before the first unread message using the server read marker; keep it
      anchored for that visit as reading advances, and do not show it when the
      conversation was already read.
- [ ] Add a jump-to-present control when scrolled away from the newest message
      (showing newly arrived count where practical); keep the existing rule
      that new messages only auto-scroll when already at the bottom.
- [ ] Show a clear load-older control when history remains, and distinct
      empty, loading, offline and send-disabled states in the conversation pane
      that do not rely on color alone.
- [ ] Update/add rendered client tests for grouping, day separators, unread
      divider, scroll behavior and timestamps; record checks and macOS limits.
