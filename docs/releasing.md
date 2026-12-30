# Releasing Voice

Local builds use the version in the root `Cargo.toml` under `[workspace.package]`,
or the latest reachable `vX.Y.Z` release tag when it is newer (automatic
releases tag without rewriting `Cargo.toml`). Release builds override the
compiled client and server version with `VOICE_APP_VERSION`; the release tag
must be `vX.Y.Z` and supplies that version. `scripts/verify-release-tag` prints
the effective local release version and validates a matching local tag:

```sh
version=$(./scripts/verify-release-tag --print-version)
./scripts/verify-release-tag "v$version"
```

## Releases from `main`

Pushing to `main` runs `.github/workflows/release.yml`. `scripts/next-version`
derives the next version from the conventional commits since the most recent
`vX.Y.Z` tag:

| Commit | Bump |
| --- | --- |
| `type!: ...` or a `BREAKING CHANGE:` / `BREAKING-CHANGE:` footer | major |
| `feat: ...` or `feat(scope): ...` | minor |
| `fix: ...`, `fix(scope): ...`, `perf: ...` | patch |
| anything else (`docs`, `chore`, `ci`, ...) | no release |

When no commit calls for a release, the workflow exits before building. Otherwise
it checks the workspace, builds the server image and all client packages with
`VOICE_APP_VERSION` set to the next version, and only after every build succeeds
creates the `vX.Y.Z` tag on the pushed commit and publishes the GitHub Release.
No bot commit is pushed and `Cargo.toml` on `main` is not rewritten. Local source
builds fall back to `Cargo.toml`; set `VOICE_APP_VERSION` to the latest release
version (for example `VOICE_APP_VERSION=$(git describe --tags --abbrev=0 --match
'v*' | sed 's/^v//') cargo build ...`) when testing a locally built client
against a released server. `scripts/dev-client` and the local packaging helpers
do this automatically.

Before the first automatic release, push a baseline tag for the current
version:

```sh
git tag v0.7.0
git push origin v0.7.0
```

Until such a tag exists, the Release workflow skips instead of failing. That
push also starts a normal `0.7.0` tagged release. If a run fails before the tag
is created, re-run the **Release** workflow manually on `main`. If it fails
after the tag is created, use **Re-run failed jobs** on that workflow run;
dispatching on `main` is then a no-op because no commits are pending.

## CI checks

`.github/workflows/ci.yml` runs on pushes and pull requests. It installs the
Linux native build dependencies, starts PostgreSQL 17 with the `voice` database
for the existing environment-guarded server tests, and runs:

```sh
cargo fmt --all -- --check
cargo check --workspace --all-targets --locked
cargo test --workspace --locked
```

A `scripts` job runs every `scripts/tests/*` suite (deployment, backup, update,
release metadata, and packaging helpers) and validates `docker compose config`
with dummy environment values, including the fixed Compose project name.
A separate `windows-check` job fetches the pinned libmpv development package,
prepares its import library, installs static libvpx with vcpkg, and links the
Windows client on `windows-latest`.
A `linux-client` release job runs in a Debian 12 (bookworm) container on the
pinned `ubuntu-24.04` host runner, statically links libvpx, checks the result
is compatible with the Debian 12 glibc baseline, packages the tar.gz and
standalone update binary, and uploads them for the release. This produces one
binary compatible with Debian 12+, Ubuntu 24.04+, and Arch Linux. Pin the
base explicitly: `ubuntu-latest` moved to Ubuntu 26.04, which produces
binaries requiring glibc 2.43 and a newer libvpx. The packaged binary requires
the runtime libraries documented in
[local development](local-development.md#linux-runtime-packages).
Ubuntu 22.04 is not supported because it lacks libmpv 2.x.

## Tagged releases

Pushing a `vX.Y.Z` tag also starts `.github/workflows/release.yml` for manual
tagged releases:

1. **version** validates the `vX.Y.Z` tag name and uses it as the release version.
2. **verify** runs formatting, checks, and the workspace tests with
   `VOICE_APP_VERSION` set to the release version.
3. **server-image** builds the `linux/amd64` server image and pushes it by
   digest without moving release tags. **publish** later refuses to overwrite
   an existing immutable `X.Y.Z` tag and promotes the image to both `X.Y.Z` and
   moving `stable` tags in GHCR with OCI version, revision, source, and title
   labels.
4. **macos-client** builds the Apple Silicon client, packages `Voice.app`,
   ad-hoc signs locally or Developer ID signs/notarizes when Apple credentials
   are configured, and uploads the app archive, zip, and DMG.
5. **windows-client** builds and links the Windows x64 client with the pinned
   libmpv package, creates the NSIS setup executable, and uploads the
   standalone update executable, user zip, and installer.
6. **linux-client** builds the x86_64 Linux client in the Debian 12 container,
   packages the tarball, `.deb`, and AppImage, and uploads all three plus the
   standalone update executable.
7. **publish** generates release notes, `checksums.txt`, Ed25519-signed
   `voice-update.json`, EdDSA-signed Sparkle `appcast.xml`, and `releases.json`,
   creates the `vX.Y.Z` tag on the commit if it is missing, promotes the server
   image tags, then creates the GitHub Release with all artifacts.

The release feed and manifest are published at stable URLs:

- `https://github.com/OWNER/REPO/releases/latest/download/voice-update.json`
- `https://github.com/OWNER/REPO/releases/latest/download/appcast.xml`
- `https://github.com/OWNER/REPO/releases/latest/download/releases.json`

These URLs, and the per-asset release download URLs in the feed, must be
reachable without authentication. GitHub returns 404 for release downloads
from private repositories; keep the repository public or mirror the feed and
release assets on a public HTTPS host.

Immutable artifact URLs use
`https://github.com/OWNER/REPO/releases/download/vX.Y.Z/<artifact>`.

### Required repository configuration

Never commit keys or certificates. Configure these in GitHub repository
settings:

| Name | Kind | Required | Purpose |
| --- | --- | --- | --- |
| `VOICE_UPDATE_PUBLIC_KEY` | Variable | Yes | 64 hex characters (32-byte Ed25519 public key) compiled into release clients (macOS and Windows) and written to build metadata |
| `VOICE_UPDATE_SIGNING_KEY` | Secret | Yes | Ed25519 private key in PEM form used to sign `voice-update.json` and `appcast.xml` |
| `MACOS_SIGNING_CERTIFICATE_P12` | Secret | Apple signing only | Base64-encoded Developer ID Application `.p12` certificate |
| `MACOS_SIGNING_CERTIFICATE_PASSWORD` | Secret | Apple signing only | Password for the `.p12` |
| `MACOS_SIGNING_IDENTITY` | Secret | Apple signing only | Developer ID Application identity name for `codesign` |
| `MACOS_PROVISIONING_PROFILE_BASE64` | Secret | Biometric keychain only | Base64-encoded Developer ID provisioning profile for `local.voice.desktop` with Keychain Sharing enabled. The release build embeds it and signs with keychain entitlements so credentials use the Touch ID–protected data-protection keychain. Without it, macOS falls back to the legacy keychain (no biometric prompt). |
| `MACOS_NOTARY_PROFILE` **or** `MACOS_NOTARY_APPLE_ID` + `MACOS_NOTARY_TEAM_ID` + `MACOS_NOTARY_PASSWORD` | Secrets | Apple notarization only | `notarytool` credentials |

`VOICE_UPDATE_PUBLIC_KEY` and `VOICE_UPDATE_SIGNING_KEY` are required for a
tagged release. If Apple signing/notarization secrets are absent, the macOS
job ad-hoc signs the app bundle and logs that Developer ID signing and
notarization were skipped. Ad-hoc signing seals app metadata and resources so
the package is valid, but Gatekeeper still warns on download; configure the
Apple secrets for production builds.
The macOS job expects an arm64 runner (`macos-15`) and fails clearly otherwise.
Windows packages are currently unsigned; code signing is still pending.
The GitHub package registry must allow the workflow token to publish
`ghcr.io/<owner>/voice-server`. Set the published GHCR package's visibility to
**public** once (Package settings → Change visibility) so self-hosted
deployments can pull `:stable` or immutable version tags without a registry
login; GitHub does not make the package public automatically just because the
repository is public.

## Local packaging and dry run

The local helpers work without Apple credentials. Without
`MACOS_SIGNING_IDENTITY` (or `--identity`), `package-macos` ad-hoc signs the
completed app bundle so its metadata and resources are sealed, but does not
notarize it. Developer ID signing occurs when `MACOS_SIGNING_IDENTITY` (or
`--identity`) is set, and notarization only when one of the notarization
credential sets is present. For Touch ID–protected credentials, also pass
`--provisioning-profile PATH` (or set `MACOS_PROVISIONING_PROFILE`) to
`package-macos`: it embeds `Contents/embedded.provisionprofile` and signs with
`com.apple.application-identifier` + `com.apple.developer.team-identifier` +
`keychain-access-groups` entitlements derived from the profile, which must be
registered for `local.voice.desktop` with Keychain Sharing enabled. Without
the profile, signing succeeds but credential reads use the legacy file-based
keychain. Developer ID signed builds also claim
`com.apple.security.cs.disable-library-validation` so the hardened runtime
loads the Homebrew-linked `libmpv`/`libvpx` dylibs. Local package without Apple credentials:

```sh
./scripts/package-macos \
  --binary target/debug/voice-client \
  --output dist \
  --build-number 1 \
  --update-url https://github.com/owner/voice/releases/latest/download/voice-update.json \
  --update-public-key '<64 hex characters>' \
  --appcast-url https://github.com/owner/voice/releases/latest/download/appcast.xml
```

Without `--binary`, the helper builds
`cargo build --locked --release -p voice-client` on an Apple Silicon Mac. It
creates `dist/Voice.app` with `Contents/MacOS/voice-client`,
`Contents/Info.plist`, `Contents/PkgInfo`, `Contents/Resources/AppIcon.icns`,
and the generated update archive `voice-client-aarch64-apple-darwin.app.tar.gz`,
`Voice-<version>.zip`, and `Voice-<version>.dmg`. The generated `Info.plist`
sets bundle id, short version, build number, minimum system version, icon, and
`SUFeedURL`/`SUPublicEDKey` update-feed keys. `--build-number` defaults to the
release version locally; pass the same value to `release_metadata.py
--build-number` when generating an appcast for that build (release CI uses the
GitHub run number for both).

To package an existing Linux build (or build one on Linux):

```sh
python3 scripts/package-linux --binary target/release/voice-client --output dist
# or, on Linux, build and package in one step:
python3 scripts/package-linux --output dist
```

This creates `dist/Voice-<version>-linux-x64.tar.gz` (containing `voice-client`)
and the standalone update asset
`dist/voice-client-x86_64-unknown-linux-gnu`.

To package an existing Windows build:

```powershell
python scripts/package-windows.py `
  --binary target\release\voice-client.exe `
  --mpv-dll C:\dev\mpv\libmpv-2.dll `
  --output dist
```

This creates `dist/Voice-<version>-windows-x64.zip` (client plus
`libmpv-2.dll`) and the standalone update asset
`dist/voice-client-x86_64-pc-windows-msvc.exe`. The update asset is a bare
executable, so the release feed can deliver it as `format: "binary"`.

To generate signed metadata locally with a temporary key:

```sh
openssl genpkey -algorithm ED25519 -out /tmp/voice-update-test.pem
printf -- '- Local test release\n' > /tmp/voice-release-notes.md
python3 scripts/release_metadata.py \
  --version "$(./scripts/verify-release-tag --print-version)" \
  --build-number 1 \
  --repo owner/voice \
  --client-asset dist/voice-client-aarch64-apple-darwin.app.tar.gz \
  --client-dmg "dist/Voice-$(./scripts/verify-release-tag --print-version).dmg" \
  --windows-asset dist/voice-client-x86_64-pc-windows-msvc.exe \
  --windows-zip "dist/Voice-$(./scripts/verify-release-tag --print-version)-windows-x64.zip" \
  --linux-asset dist/voice-client-x86_64-unknown-linux-gnu \
  --linux-zip "dist/Voice-$(./scripts/verify-release-tag --print-version)-linux-x64.tar.gz" \
  --server-digest sha256:<digest> \
  --notes-file /tmp/voice-release-notes.md \
  --signing-key /tmp/voice-update-test.pem \
  --output dist
```

`scripts/release_metadata.py` writes:

- `voice-update.json` — base64 payload + Ed25519 signature envelope consumed by
  the client updater (see [release updates](release-updates.md)).
- `appcast.xml` — Sparkle RSS feed with an EdDSA signature over the DMG
  enclosure, build number (`sparkle:version`, defaulting to the release version
  or `--build-number`), and minimum system version `13.0`.
- `releases.json` — latest client/server versions, immutable server image tag
  and digest, artifact URLs and SHA-256 checksums, minimum compatibility
  values, and release timestamp.
- `checksums.txt` — SHA-256 checksums of the macOS, Windows, and Linux client artifacts.
- `release-notes.md` — release notes with download links and checksums.

The script uses OpenSSL 3+ `pkeyutl -rawin` Ed25519 signing and Python's
standard library only.

## Limits

- Client packages exist for Apple Silicon macOS, Windows x64, and x86_64
  Linux; macOS is the verified update path, while Windows and Linux native
  update execution has not yet been verified on those desktops.
- Real Developer ID signing, Windows code signing, notarization, and GHCR
  publishing require credentials not available in the repository; local checks
  cover ad-hoc-signed packaging, metadata generation, tag validation, and workflow
  syntax.
