# 01: Host a server and join by invite

**What to build:** A host runs the Rust server on a Linux VPS, issues an invite per friend, and controls admission without an account operated by the project. Friends join from the native Rust desktop client.

**Blocked by:** None (can start immediately).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), criterion 1.

- [x] Document Compose on a Linux VPS, host-provisioned PostgreSQL, DNS and required ports, and automatic publicly trusted certificate issuance and renewal. Client builds on Apple Silicon macOS and x86-64 Linux verify the hostname normally.
- [x] Two client installations use separate valid invites to join the same server and see its initial text and voice channels. Reopening either client lets that membership return without another invite; a new installation needs a new invite.
- [x] Host commands issue single-use invites with a 24-hour default and configurable expiry, revoke unused invites, and remove memberships. Invalid, expired, revoked, or redeemed invites cannot admit a client; the server address alone does not grant access.
- [x] Display names are unique among active memberships. Removing a membership prevents access and frees its display name without transferring its identity to a new membership.
- [x] Joining works over HTTPS without a project-operated account, directory, or service.

## Verification

- Built and drove the native client on Apple Silicon macOS and x86-64 Linux against the same Compose server and PostgreSQL database. Both platforms joined and restored memberships over HTTPS.
- Exercised wrong-hostname and untrusted-certificate rejection, unauthenticated access, invite expiry/revocation/reuse, concurrent redemption, display-name conflicts and reuse after removal, profile locking, and recovery after the join response was dropped.
- Validated the production Caddy configuration. Desktop smoke tests used a local CA; public certificate issuance and renewal were not exercised.
