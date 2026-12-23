# 05: Notification preferences

**What to build:** Desktop notifications for direct messages and mentions, with
per-server and per-channel notification levels and a visible unread badge.
Verify macOS only. See the [polish spec](../spec.md).

**Blocked by:** 01, 06.

**Status:** ready-for-agent

- [ ] Add macOS desktop notifications for direct messages and mentions when
      the app is inactive or the addressed conversation is not selected.
      Request permission through the OS, expose the permission state, and keep
      the app usable if permission is denied or unavailable. Never notify for
      own messages, archived channels, removed memberships/unavailable DMs, or
      duplicate deliveries.
- [ ] Activating a notification focuses the app and the addressed server,
      channel or direct conversation.
- [ ] Persist per-profile notification preferences: a per-server level (all
      messages / mentions and DMs / muted, default mentions and DMs) and
      optional per-channel/DM overrides; muted conversations suppress all
      notifications. Keep the preferences in Settings (Notifications section).
- [ ] Show unread and mention state in the window title (and macOS dock badge
      where supported) using the server counts from 01, updating as markers
      change and clearing when nothing is unread.
- [ ] Add client tests for preference evaluation, suppression and badge/title
      state; verify permission/notification/focus behavior live on macOS and
      record limits (Linux/Windows deferred).
