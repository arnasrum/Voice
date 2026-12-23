# 06: Settings information architecture

**What to build:** Replace the two-tab Settings page with a grouped settings
dialog with left navigation, separating account, audio, notification and
server-admin surfaces. See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [x] Settings opens as a grouped dialog with left navigation: Account
      (membership, display name, member thumbnail, remember-me, sign-in and
      password/upgrade, sign out), Audio, Notifications (filled in by 05), and
      Server (visible only to that server's admins: members, channels, server
      appearance, attachment limits, custom emotes). Non-admins see no Server
      section.
- [x] Preserve every existing control, id, label, action and state transition
      from the current Account/Audio tabs; state survives section switches, and
      the dialog's Esc/close behavior is predictable and restores focus to the
      opener.
- [x] Use the design-token surfaces, spacing, section labels and button styles;
      show per-section success/error notices near the affected controls rather
      than across unrelated sections, and confirm destructive actions
      consistently.
- [x] Keep the dialog keyboard navigable and usable in the compact window
      width (navigation collapses or scrolls without hiding controls).
- [x] Update existing settings tests to the new structure without dropping
      coverage; capture live macOS screenshots and record limits.

## Implementation notes

- Settings is now a centered modal dialog over the shell with a header, Close
  button, scrollable body, wide left navigation, and wrapping top navigation
  below the 760 px compact breakpoint. Account, Audio, Notifications, and
  admin-only Server sections are separate panels with tokenized cards, section
  labels, focusable buttons, and local notices.
- Existing account, appearance, attachment, emote, audio, and update controls
  keep their ids, labels, and actions. The membership list remains in Account;
  admin appearance, limits, emotes, channels, and members live under Server and
  never render for non-admins (including when an admin is revoked while the
  dialog is open). Channels currently list the local server channels as the
  Server IA surface; management controls remain ticket 07's scope.
- Account adds a confirmed local sign-out flow backed by a new worker
  `SignOut` command: the current server's remembered credential is cleared from
  the OS store/plain-text fallback, active text/voice/home work stops, the
  profile persists the server as signed out, and Account offers Sign in again.
  Member removal, custom emote deletion, and sign-out all require explicit
  second-click confirmation.
- Notices render in their owning card (avatar, server icon/theme, attachment
  limits, custom emotes, members, audio, update) instead of at the top of
  Account. Escape, Close, and backdrop click close the dialog; focus returns to
  the opener (or the composer when opened without one). Tab moves from the
  dialog into focusable controls and stays keyboard-activatable.

## Verification (2026-12-23)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed (one pre-existing
  warning in unrelated `crates/client/src/update.rs`).
- `cargo test -p voice-client --offline` — **178 passed**, including new
  rendered tests for section grouping and admin visibility, state retention
  across section switches, localized notices, wide left-nav and compact
  top-nav bounds, sign-out confirmation/pending/errors/command emission, admin
  member removal confirmation, Escape/Close focus restoration, and Tab/
  Shift+Tab containment inside the dialog; plus worker tests proving sign-out
  deletes the stored credential and persists the signed-out membership, and
  that a failed profile save rolls back the token and credential warning
  without disconnecting the still-signed-in server.
- Live macOS (Apple Silicon) screenshots captured and inspected:
  `/tmp/voice-settings-account.png`, `/tmp/voice-settings-server.png` (fresh
  profile), and `/tmp/voice-settings-audio.png`. The live window was 732×917
  logical px because the OmniWM tiling environment caps it below the 760 px
  breakpoint, so the captures exercised the compact top navigation and
  scrolling surfaces. Wide left-nav layout, keyboard focus/Tab behavior, and
  confirmations were verified with rendered GPUI tests at 1100×750.
- Independent review found two P2 issues: failed sign-out persistence tore down
  the live session before rollback, and Tab/Shift+Tab could leave the modal.
  Fixed by persisting before worker teardown (with rollback + corrected
  credential reply), adding a focus trap while Settings is open, clearing
  in-flight sign-out state and stale appearance notices, and adding regression
  tests. The wide-rail opener remains outside the existing tab order to avoid
  changing the shell's established focus order; the compact opener is focused
  on click and the dialog itself is keyboard-contained.
- Limits: no OS pointer/keyboard automation was available for the live window,
  so live visual review covered the default Account/Audio and admin Server top
  folds; lower card folds were reached in rendered tests and the admin emote
  flow remains covered by existing state/rendered tests. Notifications is an
  IA placeholder until ticket 05; channel management controls are ticket 07.
