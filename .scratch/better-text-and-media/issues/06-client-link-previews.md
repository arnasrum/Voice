# 06: Client link previews and safe links

**What to build:** Render link preview cards from server-provided metadata and
make plain `http`/`https` URLs in text-channel and direct-message bodies
explicitly clickable, ensuring opening a chat never contacts external hosts
from the client. See the [spec](../spec.md).

**Blocked by:** 05.

**Status:** ready-for-agent

Spec: [Better text and media](../spec.md).

- [x] Message bodies in text channels and direct conversations render plain text with explicit `http`/`https` URLs as clickable links (trailing sentence punctuation excluded from the URL); non-http schemes, HTML-like text and malformed URLs are never turned into links or executed. Clicking a link opens it in the operating system browser only on that user gesture.
- [x] When a text-channel or direct message carries server preview metadata, render a card showing the destination domain and title (with safe text rendering and bounded lengths), alongside/supporting the clickable link. Clicking the card opens the same destination on an explicit gesture. Messages with no preview still show the usable plain link; card clicks never make an automatic background request.
- [x] Opening a text channel, opening a direct conversation, loading history, selecting a message or displaying a preview causes zero requests to external destination sites from the client; it only reads already-loaded message/preview metadata and authenticated attachment URLs from the message's own server. Preview update events update the existing channel message's card without scroll jumps or duplicate cards; direct previews appear from history/direct-list metadata; expiry/removal drops the card.
- [x] Client tests cover URL extraction/trailing punctuation/unsupported schemes in text and direct messages, fragment rendering without raw HTML, explicit open action only, preview card rendering and update/duplicate handling, no-preview fallback and no automatic external network request when opening a channel or direct conversation.
