# 03: Upgrade an existing membership in place

**What to build:** A member still signed in on an existing client can add a username and password to their current membership from that server's membership settings, without a new invite. The account keeps the membership identity, display name, and authorship of past messages. Entering a matching display name never grants access to another member's identity. Per spec decision, a member who loses their only signed-in client before upgrading has no recovery path in 0.4 (host removes the membership; they rejoin as a new identity).

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [0.4](../spec.md#server-accounts).

- [ ] A signed-in device session can set username/password on its own membership; the same membership id and display name are retained.
- [ ] After upgrading, the member can sign in on a second installation with the new credentials and sees the same authorship on past messages.
- [ ] Upgrade rejects usernames already taken on this server and does not disturb other memberships.
- [ ] Membership settings entry point is reachable from the selected server without leaving the app or re-entering the server address.
- [ ] Tests cover: upgrade preserves membership id/authorship; second-installation sign-in after upgrade; duplicate username rejected.
