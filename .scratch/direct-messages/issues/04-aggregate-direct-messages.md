# 04: Aggregate direct messages across servers with a server filter

**What to build:** One Direct Messages list in the GPUI client that
aggregates conversations from every joined server, labels each row with
its server, and lets the listener filter to one server. See the
[spec](../spec.md).

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [Direct messages](../spec.md).

- [x] The sidebar/narrow DM section lists conversations from all joined servers, each row showing the other member, last-message preview, unread dot, and the server it belongs to; rows are ordered by last activity across servers.
- [x] Filter chips offer All plus one chip per joined server; selecting a server filter shows only that server's DM conversations (All restores every server).
- [x] Opening a conversation from another server switches the selected server and opens that server's DM pane with drafts/composer intact; existing-pair navigation and unread semantics are unchanged.
- [x] Connected servers' conversation lists are polled even when another server is selected, so unread dots and previews stay current across servers; opening/viewing a conversation still only marks read on the selected server.
- [x] Tests cover cross-server row merging/filtering, cross-server open switching server + requesting history, and polling all connected servers; existing DM tests stay green.

## Implementation notes

- `aggregate_direct_rows(servers, thumbnails, dm_reads, filter)` merges every server's `direct.conversations`, computes unread per server key, adds `server_index`/`server_label`, and sorts by last-message timestamp descending. The filter is a single `dm_filter: Option<Origin>` (`None` = All; stale filter origins fall back to All).
- Wide sidebar and narrow DM section render this aggregate list plus filter chips (`All` + one per server); row clicks call `open_aggregate_dm(server_index, conversation_id)` which switches server first (draft save/restore) then opens the DM. The `New` picker continues to create DMs on the selected server using its member roster.
- Polling: `Connected` and the 2 s tick now issue `DirectList` for every connected server (open-conversation `DirectRead` polling remains selected-server only); `DirectConversations`/`DirectHistory` still only advance read markers for the selected server.
- Verification: `cargo fmt --all -- --check` clean; `cargo check --workspace --all-targets` 0 warnings; `cargo test --locked --workspace` → 50 client (9 DM tests, including aggregate rows/filter, cross-server open + all-server poll) + 21 server pass. No two-server live screenshot was captured; the aggregation logic and UI code paths are covered by state tests and the existing single-server live DM verification in ticket 03.
