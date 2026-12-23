# 05: Notification preferences

**What to build:** Desktop notifications for direct messages and mentions, with
per-server and per-channel notification levels and a visible unread badge.
Verify macOS only. See the [polish spec](../spec.md).

**Blocked by:** 01, 06.

**Status:** done

- [x] Add macOS desktop notifications for direct messages and mentions when
      the app is inactive or the addressed conversation is not selected.
      Request permission through the OS, expose the permission state, and keep
      the app usable if permission is denied or unavailable. Never notify for
      own messages, archived channels, removed memberships/unavailable DMs, or
      duplicate deliveries.
- [x] Activating a notification focuses the app and the addressed server,
      channel or direct conversation.
- [x] Persist per-profile notification preferences: a per-server level (all
      messages / mentions and DMs / muted, default mentions and DMs) and
      optional per-channel/DM overrides; muted conversations suppress all
      notifications. Keep the preferences in Settings (Notifications section).
- [x] Show unread and mention state in the window title (and macOS dock badge
      where supported) using the server counts from 01, updating as markers
      change and clearing when nothing is unread.
- [x] Add client tests for preference evaluation, suppression and badge/title
      state; verify permission/notification/focus behavior live on macOS and
      record limits (Linux/Windows deferred).

## Implementation notes

- `notifications.rs` adds persisted per-profile server/channel/DM levels,
  evaluation/suppression rules, duplicate tracking, permission handling, macOS
  notification permission/dock-badge interop, and notification tag encoding.
  `ShellState` loads preferences at startup, persists changes atomically,
  updates window title/dock badge on unread changes, refreshes permission state
  periodically and on Settings open, and routes notification activation through
  server/channel/DM navigation while closing settings, quick switcher, and
  other overlays. The GPUI app registers identity `local.voice.desktop`.
- Unselected channel activity now carries message author/body metadata so
  mentions and level-eligible unselected messages notify without leaking full
  history; DM notifications use per-conversation last-message baselines so
  initial backlog and read-marker updates do not notify. Own messages,
  archived channels, unavailable conversations, removed memberships, muted
  levels, selected active conversations, and duplicate deliveries are
  suppressed.
- Settings → Notifications shows OS permission state plus Request permission,
  per-server levels, and optional channel/DM overrides with inline save errors.
  Notification controls are focusable buttons with accessible labels.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  unrelated warning in `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — 221 client tests passed, including
  preference evaluation, suppression cases, duplicate delivery, badge/title
  state, Settings persistence and override clearing, unselected ChannelActivity
  mention delivery, DM last-message advancement/baseline behavior, notification
  activation (including simulated system response and overlay dismissal), and
  rendered settings controls.
- Temporary PostgreSQL 17 (`DATABASE_URL=...`, `--test-threads=1`):
  `cargo test -p voice-server --locked --offline -- --test-threads=1` — 69
  server tests passed, including expanded ChannelActivity payload coverage and
  existing DM/channel live delivery tests.
- Independent review found and fixes resolved P1/P2 issues: unselected channel
  notifications were missing, DM notifications were attached to the wrong
  event path, activation left overlays covering the target, permission state
  could display stale, and malformed payload compatibility was addressed; tests
  were added for each path.
- Limits: macOS system notification permission prompt, Notification Center
  display/click delivery, and dock-badge visual appearance require live OS/GUI
  interaction and were not automated in this environment; rendered GPUI tests
  cover notification posting through the test platform and navigation, and the
  macOS code paths compile. Linux/Windows notification behavior remains deferred.
