# 03: Verify direct messages

**What to build:** End-to-end DM verification with two clients and record
outcomes and limits.

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [Direct messages](../spec.md).

- [ ] Two clients exchange DMs: both see the same thread, a third member on the same server sees no DM content or previews anywhere.
- [ ] Reopening the same pair reuses one conversation; unread dots appear/clear as specified.
- [ ] Removed-member behavior exercised (history readable by remaining side, sending rejected).
- [ ] Record outcomes in this ticket, including platforms actually exercised.
