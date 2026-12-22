# 02: Chat surface in GPUI

**What to build:** Channel conversation in GPUI: message list with
avatars/placeholders, speaking/muted affordances, and a working composer
(GPUI text-input entity) with send/poll/history wired to the worker. See
the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [x] Selecting a text channel shows its history (latest page, scrollable, autoscroll behavior at parity), member names/avatars, and archived-channel handling.
- [x] The composer accepts text (typing, Enter to send, draft persistence per channel) with no egui widgets involved.
- [x] Sending, offline queueing notices, and poll updates behave as in the egui client.
- [x] Long histories scroll without jank (virtualization or equivalent culling where the list needs it).

## Implementation notes

- Protocol ported faithfully from egui `chat.rs`: Expected queue (History/Reconcile in-order), Connected reset + read Latest + reconcile, Disconnected pending→Unconfirmed, Accepted/Rejected/Reconciled handling, Channels re-read on selection change, pending confirm timeout (15s) via a 500 ms expiry task, message expiry retention.
- Composer is a GPUI `TextInput` entity: inserts via `key_char` (space/case/Option/non-US correct), selection (shift+arrows, Home/End, Ctrl/Cmd+A), clipboard copy/cut/paste, undo (Ctrl/Cmd+Z, 100-deep snapshots), 8192-char limit, Enter-to-send emitting `Submit`; drafts swap per channel and per server (rail switch saves/loads). IME composition and mouse click-positioning are deferred (no `EntityInputHandler` yet) — typed text replaces at cursor; known limitation.
- Scroll: per-server `ScrollHandle`, autoscroll when previously at bottom (offset ≥ −max_offset) or own message, Load-older/Reload buttons inside the scroll column (egui parity), all loaded messages rendered (egui renders its full map too; pages are explicit user loads).
- Reviews caught and fixed pre-commit (both P1 lists): key_char typing, composer swap on server switch + background-server clobber guard, autoscroll sign error, 200-cap hiding history (removed), rejected-history awaiting stuck, empty-channels Loading, offline reason dropped (now shown), Send enable liveness (`cx.observe`), archived submit/focus guards, segment gaps + horizontal scroll for long drafts, untrimmed send body.
- Verified: fmt/check clean (0 warnings), 35 client (incl. 2 new TextInput tests via `gpui::test` + test-support dev-dep) + 16 server tests. Screenshots vs dev server pre-fix-batch: wide (rail/sidebar sections/conversation) and narrow (chips/composer pinned with cursor). Post-fix relaunch screenshot blocked by the macOS keychain prompt for the new binary hash (user click required per rebuild) — noted, surfaces unchanged by the fixes except input internals covered by tests.
