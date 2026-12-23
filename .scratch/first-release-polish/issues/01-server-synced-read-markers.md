# 01: Server-synced read markers and unread counts

**What to build:** Store each membership's read position for text channels and
direct conversations on the server, return unread and mention counts with
channel summaries and direct conversations, and let installations of the same
membership stay in sync. See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Persist per-membership read positions for text channels and direct
      conversations (new migration), advanced only when the referenced message
      belongs to that channel/conversation and the membership is active;
      removed memberships and other members' markers are never readable or
      writable.
- [ ] Protocol and text WebSocket accept mark-read operations for channels and
      DMs (including explicit rewind for mark-unread), broadcast updated
      summaries to the membership's other active sessions, and keep markers
      consistent with retention/deleted messages.
- [ ] `Home`/channel summaries and direct-conversation payloads expose the
      caller's read position plus unread and mention counts (own messages
      excluded; mention counts respect existing mention tracking).
- [ ] Client uses server markers as the source of truth for sidebar/DM markers
      and unread state; existing local `channel-reads.json` / `dm-reads.json`
      markers are migrated once by advancing server state where the server has
      none, then local files are no longer the source of truth. Opening or
      viewing a channel/DM advances the marker as today, without marking while
      another conversation is selected or offline.
- [ ] Add server store/API/WebSocket tests (including two sessions of one
      membership and cross-member isolation) and client state tests; record
      checks and platform limits.
