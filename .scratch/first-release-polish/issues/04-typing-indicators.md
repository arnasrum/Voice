# 04: Typing indicators

**What to build:** Show who is typing in a text channel or direct conversation
using ephemeral WebSocket events; never store typing state and never leak it
outside the addressed conversation. See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Add a text WebSocket typing operation for channels and DMs. The server
      validates active membership and channel/conversation access, rate-limits
      or coalesces repeats, and broadcasts to authorized participants only
      (not archived channels, removed memberships or nonparticipants).
- [ ] Typing state expires automatically (about five seconds), is cleared by
      the sender's message send, disconnect, channel switch or removal, and is
      never persisted in PostgreSQL or included in history/home payloads.
- [ ] Client sends typing updates while the composer is non-empty in the
      selected conversation (throttled), and shows "N is typing…" / "Several
      people are typing…" with an accessible label near the conversation's
      bottom; the sender never sees their own indicator and it clears when the
      message arrives, conversation switches, or connection drops.
- [ ] Add server tests for authorization, expiry, coalescing and no
      persistence, plus client state/render tests for show, timeout and
      clearing conditions; record checks and macOS limits.
