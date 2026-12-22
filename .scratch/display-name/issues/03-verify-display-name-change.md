# 03: Verify display-name changes

**What to build:** End-to-end verification of self-service display-name
changes with two clients and record outcomes and limits.

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [Display name changes](../spec.md).

- [ ] A member renames themselves from Account settings; their past messages, message list, members list, and a second client's roster all show the new name after refresh/push.
- [ ] Renaming to another active member's name is rejected inline; renaming to the same name succeeds; empty/over-long/control-character names are rejected.
- [ ] Sessions and other server memberships keep working; a removed member gets the rejection.
- [ ] Record outcomes in this ticket, including platforms actually exercised.
