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
-- [x] Record platforms exercised, exact commands/suites, what requires Apple
      credentials or external hosting, and defer Linux/Windows auto-update
      explicitly.

## Verification (2026-12-24, partial)

Platform: Apple Silicon macOS (`arm64`) with local Docker 29.10.2 and Docker
Compose 5.8.1. No GitHub Actions run, git tag, release remote, Apple Developer
ID, or notarization credentials were available. No live macOS `.app` bundle was
installed or restarted.

Passed now:

- `cargo test -p voice-client update::tests --offline` — 6 tests passed:
  Ed25519 feed verification/tamper rejection, semver selection, asset URL and
  checksum validation, staged binary install/restart cleanup, and `.app`
  tar.gz install plus bad-archive rollback.
- `cargo test -p voice-client rendered_settings_update_panel_offers_check_and_restart --offline`
  — passed; Settings shows the configured update panel and restart action.
- `sh scripts/tests/update-server` — all 6 cases passed: stable update with
  backup, custom `VOICE_BACKUP_COMMAND` receives the backup path, explicit
  version pin, unhealthy-container rollback, backup-failure abort before
  pull/restart, and `--no-backup`.
- `sh scripts/tests/setup-server` — all 3 cases passed: fresh local-PostgreSQL
  setup, rerun idempotence, and external database with `--no-firewall`.
- `sh -n scripts/update-server scripts/setup-server scripts/backup-postgres` —
  clean.
- `docker-compose -f compose.yaml config -q`, the same with
  `-f compose.auto-update.yaml` (`VOICE_SERVER_IMAGE` set,
  `VOICE_AUTO_UPDATE_INTERVAL=3600`), and
  `docker-compose -f compose.dev.yaml config -q` — valid. The auto-update
  config renders the Watchtower 1.7.1 service with the server label, socket
  mount, and poll interval.
- Isolated local Compose update with real PostgreSQL backup/restore and
  rollback: a temporary deployment used local dummy server images (`alpine`
  and `redis`, `pull_policy: never`) because no published server release image
  or version endpoint exists. Running the real `scripts/update-server` and
  `scripts/backup-postgres` created a dump, switched the running server
  image, restored the dump into a fresh database and read back the marker row,
  preserved the marker row in the live database, then rolled back to the
  previous image after `--to verify-bad` started an image that exited. The
  marker row remained intact. This exercises the real Compose backup/update/
  rollback path, but not a real `voice-server` release or version endpoint.

Found and fixed during verification:

- `scripts/update-server` invoked `VOICE_BACKUP_COMMAND` without appending the
  backup file argument, so `scripts/backup-postgres` failed with “usage:
  scripts/backup-postgres <file>”. It now runs
  `sh -c "$backup_command \"$1\"" sh "$backup_file"` and has a regression case
  in `scripts/tests/update-server`.

Still blocked / not verified:

- **Tagged release pipeline (bullet 1):** no `.github/workflows`, release
  packaging/appcast scripts, `docs/releasing.md`, git tag/remote, or release
  credentials exist; workspace version is still `0.1.0`. Ticket 02 still needs
  implementation and external CI credentials.
- **Version/compatibility surfaces (bullets 2 and 4):** `/v1/version` and
  `/healthz` compatibility metadata, protocol handshake, `releases.json`,
  admin-only server update notices, and cross-release update-required/
  update-available messages are not implemented (`/healthz` is the only
  release route currently present). Ticket 01 and ticket 05 remain open, so
  version endpoint change and cross-version behavior could not be exercised.
- **macOS packaged client update (bullet 3):** no `.app` release bundle,
  signed/notarized pipeline, or published N+1 release feed exists. Only unit
  and rendered coverage above ran; no install, signed download, relaunch into
  N+1, or real notarization was exercised.
- **Automatic server updates:** Watchtower configuration was validated, but
  the Watchtower container/update pull loop was not run against a registry; no
  live automatic-update behavior is claimed.
- **Platform limits:** Linux and Windows client auto-update remain deferred;
  Docker release image architecture was exercised locally as `linux/arm64`
  with dummy images, not the published `linux/amd64` server image.
