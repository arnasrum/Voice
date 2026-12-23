# 02: Markdown message rendering

**What to build:** Render text-message and direct-message bodies as formatted
Markdown while keeping the stored message body, validation, link previews and
safe-link behavior unchanged.

Spec: [Conversation UX follow-up](../spec.md).

- [x] Server message bodies in channels and DMs render Markdown presentation:
      paragraphs and line breaks, headings, bold, italic, strikethrough, inline
      code, fenced code blocks, blockquotes, bullet/ordered lists, and rules.
- [x] Bare HTTP(S) URLs and Markdown links remain clickable and open only safe
      HTTP(S) destinations; unsafe schemes and HTML-like markup are not treated
      as clickable destinations. Existing preview cards still render below the
      body and only open on click.
- [x] Raw message body bytes in local pending/confirmed data remain unchanged;
      rendering is client-side only. Malformed or deeply nested Markdown falls
      back to readable text without panicking.
- [x] Add parser/rendering tests covering formatting, links, unsafe schemes,
      fenced code, nested/loosely marked lists and plain fallback; keep existing
      link and preview-card tests green.

## Verification (2026-12-23)

- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` — clean.
- `env -u DATABASE_URL cargo test --locked --workspace` — **125 client + 50 server tests passed**.
- Parser tests cover CommonMark bold/italic/strikethrough/code/links/headings, ordered and nested lists, loose-list continuation indentation, list items beginning with quotes/headings/code blocks, fenced code, nested quotes, rules, raw HTML, malformed input and plain-text fallback. A rendered GPUI test verifies a Markdown link opens its destination only on click; existing rendered bare-link and preview-card tests remain green.
- Independent review findings fixed: bare URLs are autolinked across inline formatting/entity splits, loose-list continuation indentation and block-led list markers are preserved, nested quote borders and rules-in-quotes render with depth, and the unsafe-scheme assertion now checks the exact label span.
- Live screenshot `/tmp/ui-ticket02.png` verified the client with Markdown rendering enabled; server-backed messages in the dev profile displayed normally, while formatted test content is covered by parser/rendered tests (no new markdown message was injected into the user's dev channel).
