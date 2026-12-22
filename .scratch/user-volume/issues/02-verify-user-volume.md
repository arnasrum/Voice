# 02: Verify per-user volume

**What to build:** Two-client listening verification of per-user gains and
record outcomes and limits.

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Per-user volume](../spec.md).

- [ ] With two clients in one call, lowering one participant to 0 silences only them at the receiver; raising another to 2.0 audibly increases their level; reset restores 1.0.
- [ ] Gains survive receiver restart/rejoin for the same member on the same server and do not leak to another server or member.
- [ ] Record outcomes in this ticket, including platforms actually exercised.
