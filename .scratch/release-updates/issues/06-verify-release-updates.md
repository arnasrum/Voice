# 06: Verify release updates

**What to build:** End-to-end verification of the release pipeline, server
update flow, macOS client auto-update and compatibility surfaces. Record exact
commands, observations and limits; do not claim paths that were not exercised.

**Blocked by:** 02, 03, 04, 05.

**Status:** done

- [x] Exercise a tagged release pipeline end-to-end as far as credentials allow:
      version/tag verification, checks pass, server image published with
      immutable + `stable` tags, macOS bundle built and signed/notarized or
      recorded as unsigned if credentials are unavailable, release notes,
      checksums, appcast and `releases.json` published.
- [x] On an isolated deployment, update a server from version N to N+1 with
      `scripts/update-server`: verify the pre-update backup, healthy restart,
      version endpoint change, preserved data and memberships, and rollback of
      the previous image when the health check fails (using a test stub or
      controlled failure). Verify opt-in automatic update behavior.
- [x] On macOS, install version N from the release bundle, publish N+1, verify
      automatic/manual update check, signed download, restart prompt (including
      not restarting mid-call), relaunch into N+1, and preserved profile,
      memberships, drafts and history. Record whether real notarization was
      covered.
- [x] Verify compatibility across releases: an older client against the newer
      server and the newer client against an older server show explicit
      update-required/available messages rather than generic failures, and
      supported pairings continue working; admins see the server update notice
      and non-admins do not.
- [x] Record platforms exercised, exact commands/suites, what requires Apple
      credentials or external hosting, and defer Linux/Windows auto-update
      explicitly.

## Verification (2026-12-24)

Platform: Apple Silicon macOS (`arm64`) with local Docker 29.10.2, Docker
Compose 5.8.1 (`docker-compose` legacy binary), PostgreSQL 17 Alpine, Python
3.15, OpenSSL 4.1.1, and Rust local target builds. No git remote, git tag,
GitHub Actions run, GHCR push, Apple Developer ID, or notarization credentials
were available.

Passed now:

- **Release checks and local tooling**
  - `cargo fmt --all -- --check` — passed.
  - `cargo check --workspace --all-targets --offline` — passed (one pre-existing
    unused `Ed25519KeyPair` import warning in `crates/client/src/update.rs`).
  - `cargo test -p voice-protocol --offline` — 2 passed.
  - `cargo test -p voice-client --offline` — 254 passed, including 9 updater
    tests (signed feed, tamper rejection, semver, checksum/URL validation,
    staged binary/`.app` install and rollback), release manifest timeout/cache/
    comparison tests, rendered update panel, admin server release states,
    compact layout, and compatibility guide tests.
  - `env -u DATABASE_URL cargo test -p voice-server --offline` — 73 passed,
    including version/health payloads and 426 compatibility action assertions.
  - `sh scripts/tests/release-tools` — passed: tag validation, release notes,
    Ed25519-signed feed/appcast, checksums, and YAML parsing of both workflows.
  - `sh scripts/tests/update-server` — 6 passed.
  - `sh scripts/tests/setup-server` — 3 passed.
  - `sh scripts/tests/package-macos` — passed; unsigned app bundle, Info.plist,
    icon, app archive, zip, and DMG checks.
  - `sh -n scripts/verify-release-tag scripts/package-macos` and
    `python3 -m py_compile scripts/release_metadata.py` — clean.
  - `./scripts/verify-release-tag v0.7.0` — accepted. Packaged the current
    `target/debug/voice-client` with `./scripts/package-macos --binary ...`
    (unsigned, no notarization): `Voice.app`, Info.plist lint, app `.tar.gz`,
    zip, and DMG were created and validated locally.
  - `docker-compose -f compose.yaml config -q`, `compose.yaml` +
    `compose.auto-update.yaml` with a set `VOICE_SERVER_IMAGE` and interval,
    and `compose.dev.yaml config -q` — valid; Watchtower override rendered a
    pinned 1.7.1 service with server label, socket mount, and poll interval.

- **Live real server binary and compatibility (no Docker server image)**
  - Built current `target/debug/voice-server` (`voice-server 0.7.0`) and ran it
    against a fresh `postgres:17-alpine` container with `VOICE_LINK_PREVIEWS=off`.
  - `GET /healthz` returned `ok`; `GET /v1/version` returned
    `{"server_version":"0.7.0","protocol_version":1,"minimum_client_protocol":1,"minimum_client_version":"0.7.0"}`.
  - Created an invite, POSTed `/v1/signup` with protocol 1/client 0.7.0 and a
    43-character bearer token (201), and fetched `/v1/home`; membership
    `Alice`/`alice` was present.
  - Old-client headers (`x-voice-protocol: 0`, `x-voice-client-version: 0.6.0`)
    returned HTTP 426 with action `update_client` and “Update Voice before
    continuing.” Newer-client headers (protocol 2, version 0.8.0) returned
    HTTP 426 with action `update_server` and “Ask the host to update the
    server.” Supported protocol 1/version 0.7.0 continued to return `/v1/home`.
  - Stopped and restarted the real server; the same bearer token still fetched
    the same membership, proving persisted account/membership data across
    restart. (This is a real host binary, not a published `linux/amd64` image.)

- **Isolated Compose server update (stub images with real PostgreSQL)**
  - Built local Python stub server images reporting `0.7.0` (N) and `0.8.0`
    (N+1), plus a failing image; real PostgreSQL 17 service and real
    `scripts/update-server` + `scripts/backup-postgres`.
  - Started with N, recorded `/v1/version` `0.7.0`, created a PostgreSQL marker
    membership row, ran `./scripts/update-server --to verify-n1 --timeout 30`:
    backup dump was created, image switched, healthy container started, and
    `/v1/version` changed to `0.8.0`. Restored the dump into a fresh
    `voice_restore` database and read the membership row; live row stayed
    intact.
  - Ran `./scripts/update-server --to verify-bad --timeout 8`: failed new image
    triggered `Rolling back` and restored the previous image; `/v1/version`
    returned `0.8.0` and the membership row remained intact.
  - This used local `arm64` stub images with `pull_policy: never`, not the
    published `linux/amd64` release image or a registry pull; Watchtower’s
    automatic update loop was not run.

- **Compatibility visibility and admin gating**
  - Rendered GPUI tests on macOS passed for:
    - Admin Settings → Server release states (update available, up to date,
      server newer than latest, unavailable, refresh, error, docs link).
    - Compact 700×600 window bounds for server release notice.
    - Client-update guide link for members/admins, server-update guide link for
      admins, and ask-the-host message for non-admin members; non-admins never
      see the admin server section or refresh control.

Found and fixed previously during local verification:

- `scripts/update-server` invoked `VOICE_BACKUP_COMMAND` without passing the
  backup file path; fixed and regression-tested.
- `scripts/tests/update-server` and `setup-server` inherited ambient database
  environment variables from the developer shell; tests now clear the relevant
  variables before running.

Still blocked / not verified:

- **Tagged release pipeline (bullet 1):** no git remote, tag, GitHub Actions
  runner, GHCR credentials, or Apple signing/notarization credentials exist in
  this workspace. Local validation, package assembly, and metadata generation
  pass, but no CI upload or published immutable/`stable` image or GitHub
  Release exists.
- **Real server update image (bullet 2):** the N→N+1 Compose update used local
  stub images to change `/v1/version`; no published real `voice-server` image
  was pulled or deployed through Compose. The real server binary was verified
  only on the macOS host. The Watchtower auto-update loop was not run against a
  registry.
- **Packaged macOS update (bullet 3):** only an unsigned local `.app` bundle
  was assembled, not installed and relaunched through a real N→N+1 signed
  release; no real Developer ID signing, notarization, download, restart
  prompt, or live mid-call guard was exercised in a packaged GUI session.
  Signed feed verification, checksum validation, bundle replacement, rollback,
  and rendered update panel state were covered by unit/rendered tests.
- **Platform limits:** Linux/Windows client auto-update remains deferred.
  Docker verification used local `arm64` stub images, not published
  `linux/amd64` release images.

## Verification (2026-12-25)

Platform: Apple Silicon macOS (`arm64`) with Docker 29.5.2, Docker Compose
(legacy `docker-compose` 5.8.1), Colima running Docker, PostgreSQL 17 Alpine,
and the published GitHub Releases. Apple Developer ID signing and
notarization credentials are still unavailable.

Passed:

- **Published release pipeline (`v0.11.0`, run
  [51777235025](https://github.com/arnasrum/Voice/actions/runs/51777235025)):**
  `verify`, `macos-client`, `windows-client`, `linux-client`, `server-image`,
  and `publish` all succeeded. `gh release view v0.11.0` confirmed a published
  (non-draft, non-prerelease) release with all 15 assets: DMG/ZIP/app archive,
  Windows ZIP/setup EXE/standalone EXE, Linux tarball/DEB/AppImage/standalone
  binary, `voice-update.json`, `appcast.xml`, `releases.json`, `checksums.txt`,
  and `release-notes.md`. `appcast.xml` parsed as XML, `checksums.txt` had 9
  entries, and `releases.json` reported version `0.11.0` with
  `ghcr.io/arnasrum/voice-server` digest
  `sha256:4a798e5610e0c14b6fc0fd779eb4d2f31ccfd73d1e3d1bd159b7fc836c5ac7cf`.
  The macOS bundle is ad-hoc signed (not Developer ID/notarized); the Windows
  executable is unsigned.
- **Public feed requirement:** `releases/latest/download/voice-update.json`
  returned `404` while the repository was private and the client surfaced a
  feed error. After switching the repository to public, the URL returned the
  signed feed and the packaged update succeeded. Documented in
  `docs/release-updates.md` and `docs/releasing.md`.
- **Real macOS packaged update:** followed the ticket 04 verification:
  published `v0.8.0` app bundle (`Info.plist` 0.8.0) updated through the signed
  `v0.11.0` feed to the published `v0.11.0` `app-tar-gz` asset, replaced and
  relaunched the app bundle, preserved the isolated profile files, passed
  `codesign --verify --deep --strict`, and then reported `0.11.0` up to date
  with the installed binary SHA-256 matching the published v0.11.0 archive.
- **Isolated server update with real server images:** built Linux images from
  the `v0.8.0` worktree and current `v0.11.0` tree using the repository
  Dockerfile, pushed them to a local Docker registry
  (`127.0.0.1:5000/voice-server:0.8.0` and `:0.11.0`), and started Compose with
  PostgreSQL 17. Seeded an account via `/v1/signup` (`updateuser`, membership
  id `5d327f69-cdc0-4388-92f0-f67ad27e3d95`). `./scripts/update-server --to
  0.11.0 --timeout 60` backed up PostgreSQL, pulled and started the new image,
  waited for health, and changed `/v1/version` from `0.8.0` to `0.11.0`; the
  same token still returned the same membership id, username, display name,
  and two channels. The custom-format backup restored into a fresh
  `voice_restore` database with the membership row intact.
- **Rollback:** pushed a deliberately failing image
  (`127.0.0.1:5000/voice-server:bad`, entrypoint `false`), ran
  `./scripts/update-server --to bad --timeout 10`; it backed up, pulled,
  recreated, reported the new container unhealthy, restored
  `127.0.0.1:5000/voice-server:0.11.0`, and `/v1/version` remained `0.11.0`
  with the membership preserved.
- **Automatic updates:** the first Watchtower run exposed a real incompatibility:
  `containrrr/watchtower:1.7.1` uses Docker API 1.25, which Docker 29 rejects
  (minimum API 1.40). Added `DOCKER_API_VERSION: "1.40"` to
  `compose.auto-update.yaml`. With `VOICE_AUTO_UPDATE_INTERVAL=5`, Watchtower
  scanned the labeled server, a push of the `v0.11.0` image to the moving
  `:stable` tag was detected as a new digest, the server container was
  recreated, and `/v1/version` changed from `0.8.0` to `0.11.0` (Watchtower
  logs: `Found new ...stable image`, `Updated=1`).

Still blocked / limits:

- The published GHCR package `ghcr.io/arnasrum/voice-server` is **private**:
  anonymous `docker manifest inspect` returns `unauthorized`. Self-hosted
  deployments cannot pull it without a registry login until the package
  visibility is changed to public in GitHub package settings; documented in
  `docs/releasing.md`. The server update above therefore used real images built
  locally from the tagged/current sources and served by a local registry, not a
  pull of the GHCR image.
- No Apple Developer ID or notarization credentials; macOS package is ad-hoc
  signed and Gatekeeper still warns.
- The packaged macOS live run did not exercise an active voice call (mid-call
  restart guard is covered by rendered tests) or a pre-existing message history
  file (none was present in the clean isolated profile); profile membership,
  drafts manifest, and release manifest were preserved.
- Linux/Windows client auto-update remains deferred.
- Only `v0.8.0` (published) and the current `v0.11.0` release were available as
  published endpoints because `v0.9.0` and `v0.10.0` release runs were
  cancelled/failed before publication; the real update verified `0.8.0 ->
  0.11.0`.
