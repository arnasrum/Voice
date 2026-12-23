# 09: Composer autocomplete and persisted drafts

**What to build:** Inline Slack/Discord-style autocomplete for mentions and
emotes while typing, and drafts that survive app restart per conversation. See
the [polish spec](../spec.md).

**Blocked by:** 08.

**Status:** ready-for-agent

- [ ] Typing `@` in the composer opens a filtered member picker anchored to
      the composer; arrows/Tab move, Enter/Tab select, Esc closes, and mouse
      select inserts the existing mention chip/token semantics and mentions
      payload. Filtering updates as the query changes and does not trigger in
      the middle of unrelated text or when no members match.
- [ ] Typing `:` opens a filtered picker of the current server's custom emotes
      and built-in Unicode emoji; selecting a custom emote inserts `:name: `
      and selecting a built-in emoji inserts its glyph, matching the existing
      emote picker behavior. Unknown names do not pop up unrelated entries and
      the picker never opens in archived/offline/read-only composers.
- [ ] Keep the toolbar mention/emote buttons working and share the same
      selection/keyboard behavior; indicators do not rely on color alone and
      expose accessible labels.
- [ ] Persist per-origin, per-channel and per-DM composer drafts to the
      profile directory (debounced, atomic writes), restore them on reopen and
      conversation switch, clear only after a confirmed send or explicit
      discard, and remove drafts for servers/channels/conversations that no
      longer exist. Do not store attachment bytes in drafts unless a ticket
      explicitly supports it.
- [ ] Add client parser/state/render tests for trigger detection, filtering,
      selection, Esc, draft persistence/cleanup and restoration; verify live on
      macOS and record limits.
