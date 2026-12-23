# 07: Admin channel management

**What to build:** Let server admins list, create, rename, archive and restore
text and voice channels from Settings, backed by admin-authorized HTTP
endpoints and live updates for connected members. See the
[polish spec](../spec.md).

**Blocked by:** 06.

**Status:** ready-for-agent

- [ ] Add admin-only server endpoints to list all channels (active and
      archived) and create, rename, archive and restore channels. Use the same
      name validation as the CLI (1–64 characters, control characters
      rejected) and require admin authorization on every request; non-admins
      get 403 and unchanged state. Keep host CLI commands working.
- [ ] Broadcast channel changes to connected members so sidebars and channel
      lists update live without a restart; archiving a voice channel ends its
      active voice sessions, and archiving a text channel keeps history
      readable and blocked for sends as today; restoring never auto-joins or
      auto-selects a channel.
- [ ] Add the Settings → Server → Channels admin section: list active and
      archived channels by kind, create with name and kind, rename, archive
      with confirmation, and restore. Show validation and request errors
      inline, keep controls disabled while a request is in flight, and keep
      every action keyboard accessible.
- [ ] Ensure non-admins see no channel-management controls and that admin
      revocation hides them on the next home refresh as with existing admin
      controls.
- [ ] Add server and client tests for authorization, validation, archive/restore
      effects and live updates; verify the admin flow live on macOS and record
      limits.
