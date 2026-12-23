# 06: Settings information architecture

**What to build:** Replace the two-tab Settings page with a grouped settings
dialog with left navigation, separating account, audio, notification and
server-admin surfaces. See the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Settings opens as a grouped dialog with left navigation: Account
      (membership, display name, member thumbnail, remember-me, sign-in and
      password/upgrade, sign out), Audio, Notifications (filled in by 05), and
      Server (visible only to that server's admins: members, channels, server
      appearance, attachment limits, custom emotes). Non-admins see no Server
      section.
- [ ] Preserve every existing control, id, label, action and state transition
      from the current Account/Audio tabs; state survives section switches, and
      the dialog's Esc/close behavior is predictable and restores focus to the
      opener.
- [ ] Use the design-token surfaces, spacing, section labels and button styles;
      show per-section success/error notices near the affected controls rather
      than across unrelated sections, and confirm destructive actions
      consistently.
- [ ] Keep the dialog keyboard navigable and usable in the compact window
      width (navigation collapses or scrolls without hiding controls).
- [ ] Update existing settings tests to the new structure without dropping
      coverage; capture live macOS screenshots and record limits.
