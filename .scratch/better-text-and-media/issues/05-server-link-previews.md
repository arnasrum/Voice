# 05: Server link previews

**What to build:** Let the server safely fetch one preview after a text-channel
or direct message is accepted, store its destination domain and title, and
deliver it in history/live responses without making reader clients contact
external sites. See the [spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [ ] After a text-channel or direct message with a body is committed, the server extracts the first `http`/`https` URL and (when previews are enabled) performs at most one asynchronous fetch, so sending never waits on external network I/O. A successful HTML response with a non-empty title stores the final destination domain, title and source URL/row keyed to the message; no images/descriptions/other page content are stored. Message acceptance is unchanged when fetching is disabled or fails.
- [ ] Preview fetching is restricted to public internet destinations: only http/https, no userinfo, reject loopback/private/link-local/multicast/metadata addresses (IPv4 and IPv6), re-check every redirect up to three, cap the response at 64 KiB, time out within three seconds, accept only HTML, and never follow to a blocked address. Tests use an injected/mock fetcher and cover each rejection plus redirect limits, timeout, oversized body and non-HTML.
- [ ] Title extraction strips markup and control characters, decodes entities, collapses whitespace and caps at 200 characters; final domain comes from the last allowed redirect (or original host). Missing title, failed fetch, blocked URL or non-HTML leaves the message without a preview; the link text in the message is unchanged.
- [ ] Text-channel history/read responses and direct history/direct-list last-message payloads include optional preview metadata. A completed channel preview is pushed to active readers currently selecting that channel without reordering or blocking the message; no new live direct-message push is added in this slice, so direct previews appear on the next history/list load. Retention deletes previews with their messages; a preview completing after message expiry/removal is discarded. Preview updates never leak to removed members, nonparticipants or other channels/conversations.
- [ ] `VOICE_LINK_PREVIEWS=off` disables all outbound preview fetching and storage for channels and direct messages (default on); document it in `docs/self-hosting.md`. Server tests cover URL extraction (first URL, punctuation), disabled mode, database persistence/retention for both message kinds, selected-channel update delivery, direct participant authorization, no cross-conversation leak and no fetch for attachment-only messages.
