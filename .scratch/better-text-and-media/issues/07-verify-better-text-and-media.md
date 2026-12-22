# 07: Verify better text and media

**What to build:** Exercise 0.3 end-to-end against the dev server with real
GPUI clients, covering text channels and direct messages, and record outcomes
and platform/network limits. Do not mark verified for paths that were not
actually exercised.

**Blocked by:** 01, 02, 03, 04, 05, 06.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [ ] Replies: with two members, a reply in a text channel and a reply in their direct conversation render the target author/excerpt in both clients, clicking a loaded target jumps to it, and a reply whose target later expires/removes still renders as an ordinary message after reload without retaining the target body.
- [ ] Mentions/unread: a message in an unselected channel shows an unread marker; a message mentioning the other member shows the distinct mention marker; opening/selecting clears both; live selected messages do not mark unread; own messages never mark; markers survive restart and do not collide across two server origins. Direct messages keep their existing unread dot and have no mention controls.
- [ ] Attachments: image uploads render inline in both text channels and direct conversations, attachments-only messages work (with a direct-list attachment label), audio plays inline only after an explicit click and stops other audio, video opens the OS player only after an explicit click, and no media autoplays. Cross-member/channel access and DM participant-only access, archived-channel rejection, configured file/storage limits, pending expiry and retention deleting blobs/freeing storage are exercised (server tests plus live flow where possible).
- [ ] Link previews: messages with a public reachable page in a text channel and a direct conversation display destination-domain/title preview cards; a message with no preview shows a usable clickable link; the client makes no external request merely by opening the channel or direct conversation; blocked/private redirects and disabled `VOICE_LINK_PREVIEWS=off` suppress previews for both; links/cards open only on explicit click. If no public network page is reachable, record that limit and verify with the mocked fetcher/server tests plus a local client-network observation.
- [ ] Record exact commands/suites, checks, screenshots/observations and platforms actually exercised in this ticket. Leave the ticket incomplete with the blocking reason for any unverified acceptance item; do not mark untested modes verified.
