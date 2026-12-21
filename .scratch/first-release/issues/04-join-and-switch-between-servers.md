# 04: Join and switch between servers

**What to build:** A member joins a second independently hosted server from the same client without giving up the first. They can always tell which server they are using.

**Blocked by:** [01](01-host-and-join-by-invite.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), membership and switching in criterion 4.

- [x] One client installation uses separate invites to join two independently running servers. Joining either one does not replace the other membership or combine identities.
- [x] The client shows both servers, clearly identifies the selected server, and shows its own text and voice channel lists.
- [x] After closing and reopening the client, both servers are available, and the member can return to each without obtaining another invite.

## Verification

- The Apple Silicon macOS and x86-64 Linux desktop clients each joined two isolated Compose servers with separate invites and display names. Switching showed the selected server’s text and voice channels. Both memberships worked after quitting and reopening without new invites.
- On macOS, an existing single-server profile kept its membership when upgraded. The client posted to one server while staying in voice on the other. Joining a different call switched voice; revoking and replacing a membership did not affect the other server’s call.
- Exercised a failed restore shared with the join form, recovery of a saved credential after a temporary outage, and migration of a legacy credential that was never admitted. Profile tests covered legacy loading, round-trip persistence, and rejection of duplicate origins.
