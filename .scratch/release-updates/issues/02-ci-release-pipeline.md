# 02: CI release pipeline and artifacts

**What to build:** A tag-driven CI pipeline that checks the tree, publishes the
server image, builds and signs the macOS client app, and publishes release
notes, checksums, the Sparkle appcast and the release manifest. See the
[release updates spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

- [ ] Add CI checks for pushes/PRs (`cargo fmt --all -- --check`,
      `cargo check --workspace --all-targets`, workspace tests with the
      existing env-guarded database tests). Release workflow triggers on a
      `vX.Y.Z` tag, verifies the tag matches the workspace version, and fails
      clearly on mismatch.
- [ ] Build and publish the server image to GHCR as immutable `X.Y.Z` plus
      moving `stable` (linux/amd64) with build metadata labels; never overwrite
      an existing immutable version tag silently.
- [ ] Build the macOS aarch64 release client, assemble a valid `.app` bundle
      (`Contents/MacOS`, `Info.plist` with bundle id, short version, build
      number, minimum system version and update-feed keys, icon and any needed
      resources), codesign with Developer ID and hardened runtime, notarize and
      staple, then zip/dmg it. Provide local helper scripts that work unsigned
      without credentials and sign/notarize when credentials are supplied.
- [ ] Generate and publish release notes, SHA-256 checksums, EdDSA-signed
      Sparkle `appcast.xml`, and `releases.json` (latest server and client
      versions, artifact URLs, checksums, minimum compatibility, release date)
      at stable HTTPS URLs via the GitHub Release. Document required CI secrets
      in `docs/releasing.md`; secrets are never committed.
- [ ] Add tests/checks for version/tag validation and manifest/appcast
      generation, and verify a dry run or unsigned local package build plus
      workflow syntax; record which signed/notarized steps require Apple
      credentials and what was actually exercised.
