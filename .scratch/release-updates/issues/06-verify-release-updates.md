# 06: Verify release updates

**What to build:** End-to-end verification of the release pipeline, server
update flow, macOS client auto-update and compatibility surfaces. Record exact
commands, observations and limits; do not claim paths that were not exercised.

**Blocked by:** 02, 03, 04, 05.

**Status:** ready-for-agent

- [ ] Exercise a tagged release pipeline end-to-end as far as credentials allow:
      version/tag verification, checks pass, server image published with
      immutable + `stable` tags, macOS bundle built and signed/notarized or
      recorded as unsigned if credentials are unavailable, release notes,
      checksums, appcast and `releases.json` published.
- [ ] On an isolated deployment, update a server from version N to N+1 with
      `scripts/update-server`: verify the pre-update backup, healthy restart,
      version endpoint change, preserved data and memberships, and rollback of
      the previous image when the health check fails (using a test stub or
      controlled failure). Verify opt-in automatic update behavior.
- [ ] On macOS, install version N from the release bundle, publish N+1, verify
      automatic/manual update check, signed download, restart prompt (including
      not restarting mid-call), relaunch into N+1, and preserved profile,
      memberships, drafts and history. Record whether real notarization was
      covered.
- [ ] Verify compatibility across releases: an older client against the newer
      server and the newer client against an older server show explicit
      update-required/available messages rather than generic failures, and
      supported pairings continue working; admins see the server update
      notice and non-admins do not.
- [ ] Record platforms exercised, exact commands/suites, what requires Apple
      credentials or external hosting, and defer Linux/Windows auto-update
      explicitly.
