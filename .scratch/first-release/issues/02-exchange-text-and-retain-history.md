# 02: Exchange text and retain history

**What to build:** Members plan games in independently named text channels. They can read and write without joining a text channel, and can catch up on retained history when they return.

**Blocked by:** [01](01-host-and-join-by-invite.md).

**Status:** ready-for-agent

Spec: [First release](../spec.md#release-acceptance-criteria), criterion 2.

- [x] Host commands create, rename, archive, and restore text channels. Archive hides a channel from active use; members can still read retained history in the archive view but cannot send until it is restored.
- [x] Two members exchange plain text through the client over WebSocket without joining a text channel. Messages update live in the addressed channel only. Reusing a removed member's display name does not change the author of old messages.
- [x] After a server restart and client relaunch, returning and newly admitted members can read retained history. PostgreSQL holds history by default without automatic deletion; an opt-in host retention window applies to active and archived channels. Document backing up the server database.
- [x] A rejection is shown as failed; a missing confirmation is shown as unconfirmed. On reconnect, the client checks history without automatically resending. A successful manual retry of the same send results in one stored message whether or not the original send reached storage.
- [x] Only active members can read or send. Text traffic is encrypted in transit.

## Verification

- Apple Silicon macOS and x86-64 Linux clients exchanged live messages over WSS against a Compose server with PostgreSQL and a local TLS CA. Exercised channel isolation, rename, read-only archive, restore, older history, restart, rejoining with a reused name, and membership removal.
- Dropped one send before storage and dropped another send's confirmation after storage. Verified manual retry and reconnect reconciliation produced exactly one stored message each. A server rejection appeared as failed.
- Verified default history preservation, expiration in open active and archived conversations, duplicate-free confirmation after expiration, and database backup and restore.
