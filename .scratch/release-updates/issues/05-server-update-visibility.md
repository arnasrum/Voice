# 05: Server update visibility for admins

**What to build:** Show admins when their server is behind the latest release
and make client/server compatibility messages actionable, without letting the
client update the server. See the [release updates spec](../spec.md).

**Blocked by:** 01, 02, and 0.6 first-release-polish ticket 06 (Settings
information architecture).

**Status:** ready-for-agent

- [ ] Fetch and cache `releases.json` from its stable HTTPS URL with a short
      timeout and graceful offline/failure behavior; never block startup or
      send document content outside the update check. Provide a refresh action
      in Settings.
- [ ] In the admin-only Settings → Server area, show the selected server's
      version from `/v1/version` against the latest published server release
      and display an "Update available" notice with the version and a concise
      pointer to the self-hosting update instructions when newer. Hide this
      from non-admins and mark unavailable/older servers clearly.
- [ ] Surface unsupported client/server compatibility as an actionable message
      for both admins (server needs update) and members (client needs update),
      linking to the relevant update instructions without pretending to update
      automatically.
- [ ] Keep version/update notices readable in compact windows and across
      default/light/saturated themes, with accessible labels and no
      color-only state.
- [ ] Add client tests for manifest fetch/cache/timeout, newer/current/older
      comparisons, admin-only visibility and mismatch messages; verify live on
      macOS against a local manifest/server and record limits.
