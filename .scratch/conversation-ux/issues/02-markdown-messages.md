# 02: Markdown message rendering

**What to build:** Render text-message and direct-message bodies as formatted
Markdown while keeping the stored message body, validation, link previews and
safe-link behavior unchanged.

Spec: [Conversation UX follow-up](../spec.md).

- [ ] Server message bodies in channels and DMs render Markdown presentation:
      paragraphs and line breaks, headings, bold, italic, strikethrough, inline
      code, fenced code blocks, blockquotes, bullet/ordered lists, and rules.
- [ ] Bare HTTP(S) URLs and Markdown links remain clickable and open only safe
      HTTP(S) destinations; unsafe schemes and HTML-like markup are not treated
      as clickable destinations. Existing preview cards still render below the
      body and only open on click.
- [ ] Raw message body bytes in local pending/confirmed data remain unchanged;
      rendering is client-side only. Malformed or deeply nested Markdown falls
      back to readable text without panicking.
- [ ] Add parser/rendering tests covering formatting, links, unsafe schemes,
      fenced code, nested/loosely marked lists and plain fallback; keep existing
      link and preview-card tests green.
