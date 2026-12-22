# 07: Verify better text and media

**What to build:** Exercise 0.3 end-to-end against the dev server with real
GPUI clients and record outcomes and platform/network limits. Do not mark
verified for paths that were not actually exercised.

**Blocked by:** 01, 02, 03, 04, 05, 06.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [ ] Replies: with two members, a reply renders the target author/excerpt in both clients, clicking a loaded target jumps to it, and a reply to a message whose target later expires/removes still renders as an ordinary message after reload without retaining the target body.
- [ ] Mentions/unread: a message in an unselected channel shows an unread marker; a message mentioning the other member shows the distinct mention marker; opening/selecting clears both; live selected messages do not mark unread; own messages never mark; markers survive restart and do not collide across two server origins.
- [ ] Attachments: an image upload renders inline on the other client, an attachments-only message works, audio plays inline only after an explicit click and stops other audio, video opens the OS player only after an explicit click, and no media autoplays. Cross-member auth, archived-channel rejection, configured file/storage limits, pending expiry and retention deleting blobs/freeing storage are exercised (server tests plus live flow where possible).
- [ ] Link previews: a message with a public reachable page displays a destination-domain/title preview card; a message with no preview shows a usable clickable link; the client makes no external request merely by opening the chat; blocked/private redirects and disabled `VOICE_LINK_PREVIEWS=off` suppress previews; links/cards open only on explicit click. If no public network page is reachable, record that limit and verify with the mocked fetcher/server tests plus a local client-network observation.
- [ ] Record exact commands/suites, checks, screenshots/observations and platforms actually exercised in this ticket. Leave the ticket incomplete with the blocking reason for any unverified acceptance item; do not mark untested modes verified.
