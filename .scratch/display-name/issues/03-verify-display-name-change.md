# 03: Verify display-name changes

**What to build:** End-to-end verification of self-service display-name
changes with two clients and record outcomes and limits.

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [Display name changes](../spec.md).

- [x] A member renames themselves from Account settings; their past messages, message list, members list, and a second client's roster all show the new name after refresh/push.
- [x] Renaming to another active member's name is rejected inline; renaming to the same name succeeds; empty/over-long/control-character names are rejected.
- [x] Sessions and other server memberships keep working; a removed member gets the rejection.
- [x] Record outcomes in this ticket, including platforms actually exercised.

## Verification outcomes (macOS / Apple Silicon, local debug server + fresh Postgres, two WebSocket text clients)

- Live HTTP/WS run: Alice and Bob text sessions connected; Bob read General, Alice sent a message pre-rename (old name on both live event and history); Alice/Bob opened/reused one DM conversation with an old-name DM. `PATCH /v1/account/display-name` renamed Alice (trimmed new name); response Home/member list carried the new name with the same membership id and username. Bob's `/v1/home` refresh showed the new name in the member roster; Bob's `read` history and `direct_list`/`direct_read` showed the new name on past text and DM author rows and DM list member. Alice's existing text WebSocket stayed connected and sent a post-rename message with the new name; Bob's live event showed the new name.
- API validation: empty/over-long/control names -> 400; Bob's name (and case variant) -> 409 "already in use"; Alice's own normalized name with whitespace -> 200 no-op. Carol removed via `member remove` -> PATCH returns 410 and `/v1/home` returns 410.
- Voice roster: server now calls `Rooms::rename(membership_id, new_name)` on successful rename, publishing a presence update; unit test verifies active presence snapshot changes and publishes (same server, macOS only). A live in-call re-join/multi-client voice check was not automated.
- GPUI Account path: field, validation/error state, worker command emission, and live state update are covered by client state tests (`display_name_*`) and a live Account screenshot; interactive keyboard/click rename in the GPUI window was not automated on this machine (no Accessibility input), so the live rename above used the same HTTP endpoint/token flow the Account Save action calls.
- Other-server membership isolation was exercised by client state test (`display_name_change_is_scoped_to_its_server`) and server update keyed by membership id; no second live server was stood up for this check. All client 56 + server 24 tests pass; fmt/check clean.
