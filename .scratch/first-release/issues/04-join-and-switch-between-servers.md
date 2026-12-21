# 04: Join and switch between servers

**What to build:** A member joins a second independently hosted server from the same client without giving up the first. They can always tell which server they are using.

**Blocked by:** [01](01-host-and-join-by-invite.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), membership and switching in criterion 4.

- [ ] One client installation uses separate invites to join two independently running servers. Joining either one does not replace the other membership or combine identities.
- [ ] The client shows both servers, clearly identifies the selected server, and shows its own text and voice channel lists.
- [ ] After closing and reopening the client, both servers are available, and the member can return to each without obtaining another invite.
