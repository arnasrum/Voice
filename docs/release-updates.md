# Release updates

Server updates are described in [self-hosting](self-hosting.md#update-the-server).
This page covers release version compatibility, the desktop client update feed
and how to publish a release that clients can install. Tagged CI publishing,
local packaging helpers, and required repository secrets are documented in
[releasing](releasing.md).

## Version and compatibility

The workspace release version is the `[workspace.package]` version in
`Cargo.toml`; release builds override the compiled version with
`VOICE_APP_VERSION`, and `scripts/dev-client` defaults it to the latest release
tag for local client builds. A server built from this workspace
serves unauthenticated `GET /v1/version` with its server version, protocol
version, minimum client protocol/version, and optional build identifier;
`GET /healthz` remains a minimal liveness probe. Authenticated API requests and
text/voice WebSocket upgrades carry `x-voice-protocol` and
`x-voice-client-version` headers. Compatible versions continue; unsupported
pairings return HTTP 426 with the versions involved and an update instruction
instead of a generic network or authentication error.

Set `VOICE_BUILD_SHA` (or `VOICE_BUILD_ID`) at build time to bake an optional
build identifier into the server and client binaries for support diagnostics.
Settings → Account → About shows the client version, selected server version
and build identifier when present.

## Server update visibility

The client fetches the small unsigned `releases.json` manifest from the sibling
`releases.json` URL of `VOICE_UPDATE_URL` (for example
`releases/latest/download/releases.json`) with a 5-second timeout and a
512 KiB cap. Debug builds may override it with `VOICE_RELEASES_URL`. The URL
must be HTTPS without credentials, and only a `User-Agent` header is sent;
no profile or document content is included.

The result is cached in the profile as `release-manifest.json`, loaded on
startup without blocking the window, and refreshed once in the background.
A failed refresh keeps the cached manifest and shows the error; **Refresh
release manifest** in Settings → Server retries it. Non-admins never see the
admin-only server release section.

Administrators see the selected server's `/v1/version` alongside the latest
published server version, clearly labelled **Update available**, **Up to date**,
**newer than the latest published release**, or **Server version unavailable**.
When an update is available, a button opens the server update instructions
(`docs/self-hosting.md → Update the server`) when the manifest comes from a
GitHub repository.

Unsupported version pairings show an actionable update screen: members get a
client-update instruction and guide link, while administrators get a
server-update instruction and guide link; non-admin members are told to ask the
host to update the server. The client never applies server updates itself.

## Enabling client updates

Release builds read `VOICE_UPDATE_URL` and `VOICE_UPDATE_PUBLIC_KEY` at compile
time. Debug builds also accept those variables at runtime so the check can be
exercised locally:

```sh
VOICE_UPDATE_URL='https://github.com/owner/voice/releases/latest/download/voice-update.json' \
VOICE_UPDATE_PUBLIC_KEY='<64 hex characters>' \
cargo build --locked --release -p voice-client
```

Set `VOICE_BUILD_SHA=$(git rev-parse --short HEAD)` in release builds to
include the source revision in version diagnostics.

- `VOICE_UPDATE_URL` must be an HTTPS URL without credentials.
- `VOICE_UPDATE_PUBLIC_KEY` is the 32-byte Ed25519 public key as 64 hex
  characters. The matching private key signs the feed and belongs only in CI
  secrets or a release key kept offline.
- Without both values the client shows the version and says updates are not
  configured for that build; it never contacts an update URL.

The client checks on startup and offers **Check for updates** in Settings →
Account → Application updates. When a newer version is available it downloads
the platform asset in the background, verifies its SHA-256 checksum, and shows
**Restart to update**. The restart button is disabled during a voice call;
after a restart the previous executable or app bundle is left beside the new
one until the next launch cleans it up. The profile, memberships, drafts and
history are not touched.

## Feed format

The feed is a JSON envelope whose payload is base64-encoded UTF-8 JSON and
whose signature is a base64 Ed25519 signature over the decoded payload bytes:

```json
{
  "payload": "<base64 of the payload below>",
  "signature": "<base64 Ed25519 signature of payload bytes>"
}
```

The payload:

```json
{
  "client": {
    "version": "0.7.1",
    "notes": "What changed in this release.",
    "assets": {
      "aarch64-apple-darwin": {
        "url": "https://github.com/owner/voice/releases/download/v0.7.1/voice-client-aarch64-apple-darwin",
        "sha256": "<64 hex characters>",
        "format": "binary"
      },
      "x86_64-pc-windows-msvc": {
        "url": "https://github.com/owner/voice/releases/download/v0.7.1/voice-client-x86_64-pc-windows-msvc.exe",
        "sha256": "<64 hex characters>",
        "format": "binary"
      },
      "x86_64-unknown-linux-gnu": {
        "url": "https://github.com/owner/voice/releases/download/v0.7.1/voice-client-x86_64-unknown-linux-gnu",
        "sha256": "<64 hex characters>",
        "format": "binary"
      }
    }
  }
}
```

- Asset keys are Rust target triples: `aarch64-apple-darwin`,
  `x86_64-apple-darwin`, `x86_64-unknown-linux-gnu`,
  `aarch64-unknown-linux-gnu`, `x86_64-pc-windows-msvc`, and
  `aarch64-pc-windows-msvc`.
- `format` is `binary` for a standalone executable (replaces the running
  executable; Windows requires the `.exe` binary and keeps `libmpv-2.dll`
  beside it) or `app-tar-gz` for a macOS
  `.app` archive (the archive must contain exactly one `.app` directory with
  `Contents/MacOS/<executable>`; the whole bundle is replaced on restart).
- `url` must be HTTPS without credentials; `sha256` is checked on download and
  again before install.
- Versions are stable `MAJOR.MINOR.PATCH`; prereleases and versions not newer
  than the running client are ignored.
- Sparkle compares the app's `CFBundleVersion` with the appcast
  `sparkle:version`. Release CI sets both to the same GitHub run number
  (`package-macos --build-number` and `release_metadata.py --build-number`).
  Local packaging defaults both to the release version, so pass the same
  `--build-number` to both helpers when testing updates.
- The feed URL may be a GitHub release asset such as
  `releases/latest/download/voice-update.json`; it is fetched once per check
  and the signature is verified before any version content is trusted.
  The feed and every asset URLs must be reachable without authentication:
  GitHub release downloads return 404 to unauthenticated clients for private
  repositories, so use a public repository or a public release mirror.

To publish a feed, build the client with the update variables, hash the binary
or `.app` archive, write the payload, sign the exact payload bytes with the
Ed25519 release key, and upload the envelope plus the asset to the release.
Keep the private key out of the repository and CI logs.

## Current limits

- macOS is the verified update path. Windows x64 and x86_64 Linux release
  artifacts can be built and published, but native Windows and Linux GUI and
  update execution have not been verified.
- The Linux release is built against a Debian 12 (glibc 2.36) baseline with
  static libvpx, targeting Debian 12+, Ubuntu 24.04+, and Arch Linux. Ubuntu
  22.04 is not supported because it lacks libmpv 2.x.
- The updater verifies the Ed25519 feed signature and the asset SHA-256 but
  does not replace an operating-system code-signing/notarization identity.
  Without Apple Developer ID and notarization credentials, the packaged macOS
  app is ad-hoc signed so its metadata and resources are valid, but Gatekeeper
  still warns on download. Sign and notarize the packaged macOS app, and sign
  the Windows executable, before shipping broader builds.
