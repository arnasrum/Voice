# 09: Composer autocomplete and persisted drafts

**What to build:** Inline Slack/Discord-style autocomplete for mentions and
emotes while typing, and drafts that survive app restart per conversation. See
the [polish spec](../spec.md).

**Blocked by:** 08.

**Status:** done

- [x] Typing `@` in the composer opens a filtered member picker anchored to
      the composer; arrows/Tab move, Enter/Tab select, Esc closes, and mouse
      select inserts the existing mention chip/token semantics and mentions
      payload. Filtering updates as the query changes and does not trigger in
      the middle of unrelated text or when no members match.
- [x] Typing `:` opens a filtered picker of the current server's custom emotes
      and built-in Unicode emoji; selecting a custom emote inserts `:name: `
      and selecting a built-in emoji inserts its glyph, matching the existing
      emote picker behavior. Unknown names do not pop up unrelated entries and
      the picker never opens in archived/offline/read-only composers.
- [x] Keep the toolbar mention/emote buttons working and share the same
      selection/keyboard behavior; indicators do not rely on color alone and
      expose accessible labels.
- [x] Persist per-origin, per-channel and per-DM composer drafts to the
      profile directory (debounced, atomic writes), restore them on reopen and
      conversation switch, clear only after a confirmed send or explicit
      discard, and remove drafts for servers/channels/conversations that no
      longer exist. Do not store attachment bytes in drafts unless a ticket
      explicitly supports it.
- [x] Add client parser/state/render tests for trigger detection, filtering,
      selection, Esc, draft persistence/cleanup and restoration; verify live on
      macOS and record limits.

## Implementation notes

- `gpui_shell/composer.rs` contains pure trigger parsing/filtering and draft
  persistence helpers. Trigger detection requires a word boundary and cursor at
  the end of the token; mentions exclude self, and emote autocomplete matches
  custom/server/builtin names only (keyword-only matches are excluded for
  inline completion).
- Inline picker state lives on `ShellState` and renders directly above the
  channel/DM composer with `aria_label`, selected `›` marker, accent border and
  selection fill. Composer key capture handles Up/Down/Shift+Tab movement,
  Enter/Tab selection, and Escape close before the text input consumes keys.
  Toolbar mention/emote buttons and insertion helpers remain wired, and
  toolbar mention options are focusable buttons with Enter/Space activation.
- `drafts.json` stores per-origin/channel and per-origin/DM text drafts using
  the existing draft keys, written with a 0600 temp file + sync + atomic persist
  after a 400 ms debounce. Drafts update on the 100 ms tick, restore on channel/
  DM/server switches and restart, prune on authoritative channel/direct/server
  updates, and are guarded so non-selected servers, DM view transitions, and
  removed conversations do not drop or resurrect stale drafts.
- Confirmed sends (`Accepted`, `DirectAccepted`, `Reconciled`) clear the matching
  persisted draft immediately. Pending sends retain one latest body per draft
  key; rejected sends drop their pending draft tracking, and explicit clearing
  overrides pending bodies. Attachment bytes are never stored in drafts.
- Independent review findings were resolved: non-selected server and DM-view
  draft loss, rejected pending-draft resurrection, stale inline popup after
  disconnect/archive changes, stale mention chips on replacement and double
  spacing after replacement before existing whitespace.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  warning in unrelated `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — **193 passed**, including new
  parser/filter unit tests and rendered/state tests for inline mention/emote
  filtering, Enter/Tab/Esc/click selection, mention payload and chip reconcile,
  offline/archived gating, disconnect clearing, toolbar mention selection,
  debounced atomic persistence, restart restore, server/DM view switching,
  stale channel/DM/server cleanup, confirmed-send clearing, explicit discard,
  and rejected-send pending draft handling.
- `cargo build -p voice-client --offline` — passed.
- Live macOS smoke: fixed client launched with a fresh temp profile
  (`target/debug/voice-client --profile <tmp>`, process remained alive for the
  2 s smoke window). Interactive live mention/emote typing and draft-file checks
  were not driven through the real window because the fixture profile/invite is
  no longer available and OS keyboard automation is not granted; those
  interactions are covered by GPUI rendered tests. Linux/Windows live checks
  remain deferred.
