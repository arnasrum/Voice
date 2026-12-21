# 06: Verify server accounts

**What to build:** Run the 0.4 acceptance scenarios end-to-end (server API + desktop + host CLI) and record what passed and any limits. Do not mark 0.4 verified for scenarios that went untested.

**Blocked by:** 01, 02, 03, 04, 05.

**Status:** ready-for-agent

Spec: [0.4 acceptance scenarios](../spec.md#acceptance-scenarios).

- [ ] New member signs up with invite + password, then signs in on a second installation without an invite; bad/used invites and rejected signups behave per spec.
- [ ] Existing member upgrades in place and signs in elsewhere with the same authorship; a matching display name alone grants nothing.
- [ ] Reset flow: wrong-account, expired, replaced, and reused tokens rejected; successful reset revokes sessions and the old password.
- [ ] CLI-only-admin bootstrap and locked-out-admin recovery exercised; in-app admin section visibility checked for admin vs member.
- [ ] Record outcomes and platform limits in this ticket before calling 0.4 ready.
