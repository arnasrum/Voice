# 02: Reading polish

**What to build:** Give conversations a Slack/Discord-like reading rhythm:
grouped messages, local timestamps, day separators, an unread divider,
jump-to-present, and clear empty/loading/offline states. See the
[polish spec](../spec.md).

**Blocked by:** 01.

**Status:** done

- [x] Group consecutive messages from the same member within about five
      minutes (and not across a day boundary, reply context, or pending/failed
      state) so the author and timestamp appear once per group while profile
      popup, context menu, edit and reply behavior stay available.
- [x] Show timestamps in local time with a readable short form; full date/time
      is available on hover/focus and in the accessible label. Add day
      separators (Today / Yesterday / localized date) between days.
- [x] When a conversation opens with unread messages, show a "New" divider
      before the first unread message using the server read marker; keep it
      anchored for that visit as reading advances, and do not show it when the
      conversation was already read.
- [x] Add a jump-to-present control when scrolled away from the newest message
      (showing newly arrived count where practical); keep the existing rule
      that new messages only auto-scroll when already at the bottom.
- [x] Show a clear load-older control when history remains, and distinct
      empty, loading, offline and send-disabled states in the conversation pane
      that do not rely on color alone.
- [x] Update/add rendered client tests for grouping, day separators, unread
      divider, scroll behavior and timestamps; record checks and macOS limits.

## Implementation notes

- `row_presentations` groups by author, previous-message gap (5 minutes), local
  day, and reply context; continuation rows keep context-menu/edit/reply access
  and the group-start row keeps the profile popup and avatar.
- Timestamps are formatted per message with the local UTC offset at that
  timestamp (`time` `local-offset` feature); group-start timestamps are
  focusable with a full-date tooltip and accessible label, and day separators
  render before each local day.
- `Conversation` and `DirectChat` capture the server read marker at visit start
  before history loads, anchor `unread_divider` on the first non-own message
  above it, and ignore later summary advances for the rest of that visit.
- Channel/DM scroll panes track bottom state, show `Jump to present` (with an
  unseen count while away), and only auto-scroll incoming messages while at the
  bottom. Jump-to-present sets the scroll offset immediately and scrolls to the
  real bottom on paint.
- Empty/loading states use labelled state blocks; offline notices and disabled
  send controls carry text/accessible labels (`Send (offline)` / unavailable
  reason) rather than relying on muted colors.
- `TimelineViewport` rows wrap day separators and the unread divider so the
  message anchor/restore geometry still matches one tracked row per message.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  warning in unrelated `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — 165 tests passed, including new
  timestamp/day-label, unread-capture/anchoring, DM marker refresh, rendered
  channel and DM grouping/separators/divider, and jump-to-present/auto-scroll
  tests.
- Rendered tests run in GPUI `VisualTestContext` on Apple Silicon macOS and
  cover grouping, day separators, unread dividers, scroll preservation, and
  jump-to-present with unseen counts. Limit: live-window keyboard/mouse
  interaction and visual screenshot comparison were not manually repeated in
  this pass; hover/focus timestamp behavior is covered by the focusable
  accessible timestamp element and pure formatting tests.
- Independent review found three P2 issues (DST offset sampling, stale
  `jump_pending` after programmatic scroll, and stale DM read marker refresh
  after reconnect); all three were fixed and covered by the updated tests.
