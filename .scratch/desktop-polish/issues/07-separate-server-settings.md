# 07: Separate server settings from app settings

**What to build:** Stop mixing server-scoped administration with app-wide
settings in one flat tab set. Global Settings should contain only shared
preferences; server administration gets its own clearly scoped surface. See
the [polish spec](../spec.md).

**Blocked by:** none.

**Status:** done

- [ ] Keep the global Settings dialog focused on application-wide sections:
      Account, Audio, Notifications and Shortcuts. Remove the admin Server tab
      from that shared navigation so server-specific controls are not visually
      or mentally grouped with this device/profile settings.
- [ ] Move the existing server administration content (server update/version
      panel, members/membership admin, server appearance/icon, attachment
      limits, custom emotes, channel management) into a dedicated **Server
      settings** surface scoped to the selected server. Open it from an
      obvious server-scoped entry point (for example a server header/context
      menu/action or server sidebar action), show the selected server's name
      and icon in a server-scoped header with Back/Close, and clearly indicate
      it applies only to that server. Admins see the entry; non-admins do not.
- [ ] Preserve all existing server-admin behavior, permissions, IDs where
      practical or update affected tests deliberately, focus trapping/restore,
      and compact-width layout. Switching servers or closing the surface must
      not leave stale server admin state or leak it into global Settings.
- [ ] Update rendered tests for the new information architecture: global
      Settings never shows a Server tab; admin server settings open from the
      server-scoped entry with the right server context and return cleanly;
      non-admin access stays hidden; existing admin actions still work.

## Note

This ticket can be implemented alongside ticket 04's join/account visibility
or after it, but should keep the navigation/layout conventions introduced by
that redesign.
