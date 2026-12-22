# 01: Direct-message conversations on the server

**What to build:** Server-side one-to-one conversations: create/reuse by
pair, list with previews, send and read messages — participants only,
admins included in "nobody else". See the [spec](../spec.md).

**Blocked by:** none beyond shipped 0.2 text channels and 0.4 memberships.

**Status:** ready-for-agent

Spec: [Direct messages](../spec.md).

- [x] Creating/opening a conversation with a member returns the existing conversation for that pair instead of duplicating it; self-conversations are rejected.
- [x] Either participant can send and read messages (latest-page history like channels); a third member — including a server admin — gets the same rejection as a non-participant on every DM endpoint.
- [x] The conversation list for a member includes only their conversations, with the other member's display identity and last-message preview/timestamp.
- [x] A removed member loses access (404/403 as with other removed-member paths); the remaining participant keeps readable history but sending is rejected.
- [x] Server tests cover pair uniqueness, participant-only read/send, admin-no-bypass, removed-member behavior, and list scoping.

## Implementation notes

- **Protocol** (`voice-protocol`): added `DirectConversation` (`id`, other `member: Membership`, `available`, `last_message: Option<DirectMessage>`) and `DirectMessage`; `TextRequest` variants `DirectOpen { member_id }`, `DirectList`, `DirectRead { conversation_id, before }`, `DirectSend { conversation_id, send_id, body }`; `TextEvent` variants `DirectConversation`, `DirectConversations`, `DirectHistory`, `DirectAccepted`. All ride the existing `/v1/text` WebSocket as the spec's polled delivery path (no new transport/HTTP endpoints); `TextRequest::Reconcile` also reconciles direct send receipts. Client-side handling is ticket 02 (new events are ignored for now).
- **Schema** (`migrations/0010_direct_messages.sql`): `direct_conversations` with ordered `member_low < member_high` pair + unique index (plus `member_high` index for list OR scans), `direct_messages`, and `direct_send_receipts` for idempotent sends; indexes for history/retention. DM messages follow text retention (history/list filter + `prune_text` deletes old DMs).
- **Store** (`store/dm.rs`): `open_direct_conversation` rejects self/invalid/removed target and uses `ON CONFLICT DO UPDATE ... RETURNING id` so both directions reuse one row; `direct_conversations` lists only the caller's conversations with the other membership identity/avatar, `available` flag, and latest unexpired message; `direct_history` uses 50-message pages with `before` cursor and indistinguishable rejection for missing/non-participant/third-party (no admin bypass); `send_direct` validates the same body rules as text, checks/records receipts idempotently, locks both memberships in UUID order so reciprocal sends cannot deadlock, rejects when the other participant was removed, and keeps history readable. Removed callers get `MembershipRemoved` on every operation.
- **Handler** (`http/text.rs`): maps the four new requests to the store and returns the new events or `Rejected`/session end.
- **Reviews fixed pre-commit**: reciprocal-send deadlock (sorted membership locks), added `member_high` list index, removed redundant participant lookup.
- **Verified**: `cargo fmt --all -- --check` clean; `cargo check --workspace --all-targets` 0 warnings; `cargo test --locked --workspace` without DB — 41 client + 21 server pass (DB tests skip); with fresh Postgres (`DATABASE_URL`) — all 21 server tests incl. 4 new store tests (pair uniqueness/self, participant/admin/list scoping/idempotency/pagination, removed-member behavior, reciprocal concurrent sends) and the text-handler test (DirectOpen/List/Send/Read + admin/outsider rejection + MembershipRemoved) & migration 0010 pass. Live WebSocket smoke against a local debug server: pair reuse both directions, self rejection, send/read/list preview, admin and outsider identical rejections, removed participant -> remaining list `available=false`/history readable/send rejected, removed member session ends with `membership_removed`.
