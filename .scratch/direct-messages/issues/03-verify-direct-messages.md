# 03: Verify direct messages

**What to build:** End-to-end DM verification with two clients and record
outcomes and limits.

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [Direct messages](../spec.md).

- [x] Two clients exchange DMs: both see the same thread, a third member on the same server sees no DM content or previews anywhere.
- [x] Reopening the same pair reuses one conversation; unread dots appear/clear as specified.
- [x] Removed-member behavior exercised (history readable by remaining side, sending rejected).
- [x] Record outcomes in this ticket, including platforms actually exercised.

## Verification record

Platform: Apple Silicon macOS with the dev Compose stack (Caddy TLS + Postgres + rebuilt `voice-dev-server` from current DM code). Live protocol clients were raw WebSocket clients (Node) plus the GPUI desktop client for the UI states.

- **Pair exchange + privacy:** Alice opened a DM with Bob and Bob opened the pair from his side; both got the same conversation ID. Alice sent "secret hello", Bob read it and replied "secret reply", Alice read both messages in order. Both `direct_list` responses carried the matching last-message preview. Third member Eve's `direct_list` had no AB conversation or preview text; Eve's `direct_read`/`direct_send` on AB were rejected with the identical "This direct-message conversation is unavailable." (no admin bypass). Eve opening a DM with Alice created a separate conversation; Alice saw both of her own conversations only and Eve saw only hers.
- **Pair reuse:** Opening Bob→Alice again returned the existing AB conversation; Alice's list contained exactly one AB row; self-open was rejected ("You cannot start a direct-message conversation with yourself.").
- **Removed member:** Removing Bob via the server CLI left Alice's AB conversation listed with its `available=false`, last-message preview intact, and both history messages readable; Alice's send was rejected with "This member is no longer available, so you can't send direct messages."; reopening a DM with Bob was rejected ("No active member has that ID."). Bob's credential returned HTTP 410 on `/v1/home` and its text WebSocket upgrade errored (no session). Eve still saw only her own AE conversation (no AB content).
- **UI (GPUI desktop client, Alice profile):** side bar/wide window rendered DIRECT MESSAGES with Eve and Bob rows (avatars, previews, Bob marked unavailable) and the open DM pane for Eve with message history and composer; a fresh profile without read markers showed unread dots on both DM rows in the narrow layout (screenshot `/tmp/dm03-unread.png`), and opening/viewing conversations wrote `dm-reads.json` read timestamps and cleared the dots. No live click-through of the member picker/MEMBERS roster was automated (click injection unavailable); those paths are covered by client state tests and the wide sidebar render in the screenshot.
- **Limits:** verified on macOS only; dev server image rebuilt for DM code and dev-stack test memberships removed after verification. Speaking/voice paths untouched.
