# 04: Typing indicators

**What to build:** Show who is typing in a text channel or direct conversation
using ephemeral WebSocket events; never store typing state and never leak it
outside the addressed conversation. See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [x] Add a text WebSocket typing operation for channels and DMs. The server
      validates active membership and channel/conversation access, rate-limits
      or coalesces repeats, and broadcasts to authorized participants only
      (not archived channels, removed memberships or nonparticipants).
- [x] Typing state expires automatically (about five seconds), is cleared by
      the sender's message send, disconnect, channel switch or removal, and is
      never persisted in PostgreSQL or included in history/home payloads.
- [x] Client sends typing updates while the composer is non-empty in the
      selected conversation (throttled), and shows "N is typing…" / "Several
      people are typing…" with an accessible label near the conversation's
      bottom; the sender never sees their own indicator and it clears when the
      message arrives, conversation switches, or connection drops.
- [x] Add server tests for authorization, expiry, coalescing and no
      persistence, plus client state/render tests for show, timeout and
      clearing conditions; record checks and macOS limits.

## Implementation notes

- Protocol adds `TextRequest::Typing` / `DirectTyping` (with a `typing` flag)
  and `TextEvent::Typing` / `DirectTyping` / `TypingAccepted`. Rejected typing
  authorization is a best-effort no-op returning `TypingAccepted` so ephemeral
  typing failures never consume client `Expected` request entries.
- `TextState` holds typing entries only in memory keyed by member ID with a
  5-second TTL; same-target repeats inside a 750 ms coalescing window extend
  expiry without re-broadcasting. A periodic server task emits stops on expiry.
  Sends, selection clearing, disconnects, admin membership removal and expired
  entries clear state and broadcast stops.
- Server validates active membership and non-archived text channel / active DM
  participation on both the sender request and each recipient delivery before
  sending an event. Sender sessions are skipped; nonparticipants, archived
  channels and removed memberships never receive typing events.
- Client observes composer content, sends throttled `Typing` / `DirectTyping`
  updates every two seconds while non-empty in the selected conversation, and
  sends false on empty content, conversation switches, or disconnect cleanup.
  Peer state is per selected server conversation with a 5-second local deadline,
  cleared on message arrival, conversation switch, disconnect, and periodic
  tick expiry. Own events are ignored.
- Both channel and DM panes render `typing-indicator` with
  `Role::Status`/`aria_label` and "Name is typing…" or
  "Several people are typing…" near the composer.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  warning in unrelated `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — 171 tests passed, including typing
  status expiry/labels, throttled channel/DM sends, empty/switch/disconnect
  clearing, selected-only event handling, own-event suppression, and rendered
  typing indicator show/clear.
- Temporary PostgreSQL 17 test container (`DATABASE_URL=...`, tests run with
  `--test-threads=1`): `cargo test -p voice-server --offline` — 65 tests passed,
  including typing state coalescing/expiry/clearing, authorization for archived
  channels/nonparticipants/removed members, no history persistence, and
  WebSocket participant filtering and stop broadcasts.
- Limits: rendered client tests ran on Apple Silicon macOS; no live GUI
  screenshot/manual keyboard check. Typing events are ephemeral in-process
  state (not synchronized across multiple server replicas; this self-hosted
  server runs one process). Independent review found one P1 (rejected typing
  requests could consume unrelated client expected requests); fixed by making
  authorization rejection a `TypingAccepted` no-op and verified in recheck.
