# 02: CI release pipeline and artifacts

**What to build:** A tag-driven CI pipeline that checks the tree, publishes the
server image, builds and signs the macOS client app, and publishes release
notes, checksums, the Sparkle appcast and the release manifest. See the
[release updates spec](../spec.md).

**Blocked by:** 01.

**Status:** done

- [x] Add CI checks for pushes/PRs (`cargo fmt --all -- --check`,
      `cargo check --workspace --all-targets`, workspace tests with the
      existing env-guarded database tests). Release workflow triggers on a
      `vX.Y.Z` tag, verifies the tag matches the workspace version, and fails
      clearly on mismatch.
- [x] Build and publish the server image to GHCR as immutable `X.Y.Z` plus
      moving `stable` (linux/amd64) with build metadata labels; never overwrite
      an existing immutable version tag silently.
- [x] Build the macOS aarch64 release client, assemble a valid `.app` bundle
      (`Contents/MacOS`, `Info.plist` with bundle id, short version, build
      number, minimum system version and update-feed keys, icon and any needed
      resources), codesign with Developer ID and hardened runtime, notarize and
      staple, then zip/dmg it. Provide local helper scripts that work unsigned
      without credentials and sign/notarize when credentials are supplied.
- [x] Generate and publish release notes, SHA-256 checksums, EdDSA-signed
      Sparkle `appcast.xml`, and `releases.json` (latest server and client
      versions, artifact URLs, checksums, minimum compatibility, release date)
      at stable HTTPS URLs via the GitHub Release. Document required CI secrets
      in `docs/releasing.md`; secrets are never committed.
- [x] Add tests/checks for version/tag validation and manifest/appcast
      generation, and verify a dry run or unsigned local package build plus
      workflow syntax; record which signed/notarized steps require Apple
      credentials and what was actually exercised.

## Implementation notes

- `.github/workflows/ci.yml` runs on pushes/PRs with Linux native build
  dependencies, a PostgreSQL 17 service for the existing env-guarded database
  tests, `cargo fmt --all -- --check`, `cargo check --workspace --all-targets
  --locked`, and `cargo test --workspace --locked`.
- `.github/workflows/release.yml` triggers on `v*` tags, verifies the tag
  against the workspace version, runs the tree checks, builds the
  `linux/amd64` server image to GHCR as immutable `X.Y.Z` plus moving `stable`
  with OCI labels while refusing to overwrite an existing immutable tag,
  builds/packages the macOS arm64 client, and publishes the signed feed,
  appcast, manifest, checksums, notes, and client artifacts through a GitHub
  Release.
- `scripts/verify-release-tag` validates stable `X.Y.Z` versions and exact
  `vX.Y.Z` tag matches with clear errors. `scripts/package-macos` builds or
  packages an existing binary into `Voice.app` with full Info.plist metadata,
  generated AppIcon.icns, update archive/zip/DMG, and optional Developer ID
  signing plus notarization/staple when credentials are supplied. It works
  unsigned without credentials.
- `scripts/release_metadata.py` uses Python stdlib plus OpenSSL 3+ Ed25519
  signing to produce `voice-update.json`, signed Sparkle `appcast.xml`,
  `releases.json`, `checksums.txt`, and `release-notes.md`.
- `docs/releasing.md` documents tag flow, required GitHub variables/secrets,
  local dry-run commands, artifact URLs, and credential limits.

## Verification (2026-12-24)

- `sh scripts/tests/release-tools` — passed: version/tag validation, metadata
  generation, Ed25519 feed signature verification, EdDSA appcast enclosure
  signature verification, checksum matching, release notes, and Ruby YAML
  parsing of both workflow files.
- `sh scripts/tests/package-macos` — passed on Apple Silicon macOS: unsigned
  local package created `Voice.app`, valid staged Info.plist keys, AppIcon.icns,
  app `.tar.gz`, zip and DMG; archive contains one `Voice.app`; unsigned
  bundle remained unsigned.
- `sh -n` on release shell scripts, `python3 -m py_compile
  scripts/release_metadata.py`, `cargo fmt --all -- --check`, and `cargo check
  --workspace --all-targets --offline` — passed (one pre-existing unused-import
  warning in `crates/client/src/update.rs`).
- Limits: GitHub Actions, GHCR publishing, real Apple Developer ID signing,
  notarization, and a published release feed could not be exercised without a
  remote repository/registry and Apple credentials. Workflow YAML was parsed
  locally but not executed on GitHub runners; Linux native dependency resolution
  and the macOS arm64 runner label remain CI-environment checks.
