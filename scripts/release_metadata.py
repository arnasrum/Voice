#!/usr/bin/env python3
"""Generate signed Voice release metadata and update feeds.

Outputs: voice-update.json, appcast.xml, releases.json, checksums.txt, and
release-notes.md. Uses OpenSSL 3+ for Ed25519 signing so no Python packages are
needed.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import subprocess
import sys
import tempfile
from datetime import datetime, timezone
from email.utils import format_datetime
from html import escape
from pathlib import Path


def workspace_version(root: Path) -> str:
    section = False
    for raw in (root / "Cargo.toml").read_text().splitlines():
        line = raw.strip()
        if line.startswith("["):
            section = line == "[workspace.package]"
            continue
        if section and line.startswith("version"):
            return line.split("=", 1)[1].strip().strip('"')
    raise SystemExit("Could not find [workspace.package] version in Cargo.toml.")


def release_version(root: Path) -> str:
    override = os.environ.get("VOICE_APP_VERSION")
    if override:
        return override
    workspace = workspace_version(root)
    try:
        result = subprocess.run(
            ["git", "-C", str(root), "tag", "--merged", "HEAD", "--list", "v*",
             "--sort=-version:refname"],
            capture_output=True,
            text=True,
        )
    except OSError:
        return workspace
    for line in result.stdout.splitlines():
        tag = line.strip()
        if re.fullmatch(r"v\d+\.\d+\.\d+", tag):
            latest = tag[1:]
            break
    else:
        return workspace
    # Automatic releases tag without rewriting Cargo.toml; prefer whichever is newer.
    if re.fullmatch(r"\d+\.\d+\.\d+", workspace) and tuple(
        map(int, latest.split("."))
    ) > tuple(map(int, workspace.split("."))):
        return latest
    return workspace


def parse_args() -> argparse.Namespace:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--version", default="")
    parser.add_argument("--build-number", default="")
    parser.add_argument("--repo", default=os.environ.get("GITHUB_REPOSITORY", ""))
    parser.add_argument("--tag", default="")
    parser.add_argument("--output", default="dist")
    parser.add_argument("--client-asset", required=True)
    parser.add_argument("--client-dmg", required=True)
    parser.add_argument("--windows-asset", default="")
    parser.add_argument("--windows-zip", default="")
    parser.add_argument("--windows-installer", default="")
    parser.add_argument("--linux-asset", default="")
    parser.add_argument("--linux-zip", default="")
    parser.add_argument("--linux-deb", default="")
    parser.add_argument("--linux-appimage", default="")
    parser.add_argument("--server-image", default="")
    parser.add_argument("--server-digest", default="")
    parser.add_argument("--notes-file", default="")
    parser.add_argument("--signing-key", default="")
    parser.add_argument("--date", default="")
    parser.add_argument("--minimum-client-protocol", type=int, default=1)
    parser.add_argument("--minimum-client-version", default="")
    parser.add_argument("--minimum-server-protocol", type=int, default=1)
    parser.add_argument("--minimum-server-version", default="")
    parser.add_argument("--appcast-minimum-system-version", default="13.0")
    args = parser.parse_args()

    expected_version = release_version(root)
    args.version = args.version or expected_version
    if args.version != expected_version:
        raise SystemExit(
            f"Version {args.version} does not match release version "
            f"{expected_version}."
        )
    parts = args.version.split(".")
    if len(parts) != 3 or any(not part.isdigit() for part in parts):
        raise SystemExit(f"Version {args.version} is not stable X.Y.Z format.")
    args.build_number = args.build_number or args.version
    if not re.fullmatch(r"[0-9]+(?:\.[0-9]+)*", args.build_number):
        raise SystemExit(
            f"Build number {args.build_number} must contain only digits and dots."
        )
    if not args.repo or "/" not in args.repo:
        raise SystemExit("Pass --repo owner/name or set GITHUB_REPOSITORY.")
    args.tag = args.tag or f"v{args.version}"
    if args.tag != f"v{args.version}":
        raise SystemExit(f"Tag {args.tag} does not match version {args.version}.")
    if not args.minimum_client_version:
        args.minimum_client_version = args.version
    if not args.minimum_server_version:
        args.minimum_server_version = args.version
    if not args.server_image:
        owner = args.repo.split("/", 1)[0].lower()
        args.server_image = f"ghcr.io/{owner}/voice-server"
    if not args.signing_key:
        raise SystemExit("Pass --signing-key with the Ed25519 PEM private key.")
    if not Path(args.signing_key).is_file():
        raise SystemExit(f"Signing key not found: {args.signing_key}")
    if not Path(args.client_asset).is_file():
        raise SystemExit(f"Client asset not found: {args.client_asset}")
    if not Path(args.client_dmg).is_file():
        raise SystemExit(f"Client DMG not found: {args.client_dmg}")
    if bool(args.windows_asset) != bool(args.windows_zip):
        raise SystemExit("--windows-asset and --windows-zip must be provided together.")
    if args.windows_asset and not Path(args.windows_asset).is_file():
        raise SystemExit(f"Windows client asset not found: {args.windows_asset}")
    if args.windows_zip and not Path(args.windows_zip).is_file():
        raise SystemExit(f"Windows client archive not found: {args.windows_zip}")
    if bool(args.linux_asset) != bool(args.linux_zip):
        raise SystemExit("--linux-asset and --linux-zip must be provided together.")
    if args.linux_asset and not Path(args.linux_asset).is_file():
        raise SystemExit(f"Linux client asset not found: {args.linux_asset}")
    if args.linux_zip and not Path(args.linux_zip).is_file():
        raise SystemExit(f"Linux client archive not found: {args.linux_zip}")
    if args.windows_installer and not args.windows_asset:
        raise SystemExit("--windows-installer requires --windows-asset and --windows-zip.")
    if args.linux_deb and not args.linux_asset:
        raise SystemExit("--linux-deb requires --linux-asset and --linux-zip.")
    if args.linux_appimage and not args.linux_asset:
        raise SystemExit("--linux-appimage requires --linux-asset and --linux-zip.")
    if args.windows_installer and not Path(args.windows_installer).is_file():
        raise SystemExit(f"Windows installer not found: {args.windows_installer}")
    if args.linux_deb and not Path(args.linux_deb).is_file():
        raise SystemExit(f"Linux .deb not found: {args.linux_deb}")
    if args.linux_appimage and not Path(args.linux_appimage).is_file():
        raise SystemExit(f"Linux AppImage not found: {args.linux_appimage}")
    if args.date:
        try:
            args.released = datetime.fromisoformat(args.date.replace("Z", "+00:00"))
        except ValueError as error:
            raise SystemExit(f"Invalid --date: {error}") from error
        if args.released.tzinfo is None:
            args.released = args.released.replace(tzinfo=timezone.utc)
    else:
        args.released = datetime.now(timezone.utc).replace(microsecond=0)
    return args


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def ed25519_sign(data: bytes, key_path: Path) -> bytes:
    with tempfile.NamedTemporaryFile() as source:
        source.write(data)
        source.flush()
        result = subprocess.run(
            [
                "openssl",
                "pkeyutl",
                "-sign",
                "-rawin",
                "-inkey",
                str(key_path),
                "-in",
                source.name,
            ],
            check=False,
            capture_output=True,
        )
    if result.returncode != 0:
        detail = result.stderr.decode(errors="replace").strip()
        raise SystemExit(f"OpenSSL could not sign release metadata: {detail}")
    return result.stdout


def main() -> None:
    args = parse_args()
    output = Path(args.output)
    output.mkdir(parents=True, exist_ok=True)
    client_asset = Path(args.client_asset)
    client_dmg = Path(args.client_dmg)
    key_path = Path(args.signing_key)
    repo = args.repo
    tag = args.tag
    release_base = f"https://github.com/{repo}/releases/download/{tag}"
    latest_base = f"https://github.com/{repo}/releases/latest/download"

    notes = ""
    if args.notes_file:
        notes = Path(args.notes_file).read_text().strip()
    released_iso = args.released.astimezone(timezone.utc).replace(microsecond=0).isoformat().replace(
        "+00:00", "Z"
    )
    asset_name = "voice-client-aarch64-apple-darwin.app.tar.gz"
    dmg_name = f"Voice-{args.version}.dmg"
    if client_asset.name != asset_name:
        raise SystemExit(f"Client asset must be named {asset_name}.")
    if client_dmg.name != dmg_name:
        raise SystemExit(f"Client DMG must be named {dmg_name}.")
    asset_url = f"{release_base}/{asset_name}"
    dmg_url = f"{release_base}/{dmg_name}"
    asset_sha = sha256_file(client_asset)
    dmg_sha = sha256_file(client_dmg)
    dmg_size = client_dmg.stat().st_size

    windows_asset_name = "voice-client-x86_64-pc-windows-msvc.exe"
    windows_zip_name = f"Voice-{args.version}-windows-x64.zip"
    windows_asset = Path(args.windows_asset) if args.windows_asset else None
    windows_zip = Path(args.windows_zip) if args.windows_zip else None
    windows_installer = (
        Path(args.windows_installer) if args.windows_installer else None
    )
    linux_deb = Path(args.linux_deb) if args.linux_deb else None
    linux_appimage = Path(args.linux_appimage) if args.linux_appimage else None
    if windows_asset is not None:
        if windows_asset.name != windows_asset_name:
            raise SystemExit(f"Windows client asset must be named {windows_asset_name}.")
        if windows_zip.name != windows_zip_name:
            raise SystemExit(f"Windows client archive must be named {windows_zip_name}.")
        windows_asset_url = f"{release_base}/{windows_asset_name}"
        windows_zip_url = f"{release_base}/{windows_zip_name}"
        windows_asset_sha = sha256_file(windows_asset)
        windows_zip_sha = sha256_file(windows_zip)
        windows_zip_size = windows_zip.stat().st_size
        windows_installer_name = f"Voice-{args.version}-windows-x64-setup.exe"
        if windows_installer is not None:
            if windows_installer.name != windows_installer_name:
                raise SystemExit(
                    f"Windows installer must be named {windows_installer_name}."
                )
            windows_installer_url = f"{release_base}/{windows_installer_name}"
            windows_installer_sha = sha256_file(windows_installer)
            windows_installer_size = windows_installer.stat().st_size
    linux_asset_name = "voice-client-x86_64-unknown-linux-gnu"
    linux_zip_name = f"Voice-{args.version}-linux-x64.tar.gz"
    linux_asset = Path(args.linux_asset) if args.linux_asset else None
    linux_zip = Path(args.linux_zip) if args.linux_zip else None
    if linux_asset is not None:
        if linux_asset.name != linux_asset_name:
            raise SystemExit(f"Linux client asset must be named {linux_asset_name}.")
        if linux_zip.name != linux_zip_name:
            raise SystemExit(f"Linux client archive must be named {linux_zip_name}.")
        linux_asset_url = f"{release_base}/{linux_asset_name}"
        linux_zip_url = f"{release_base}/{linux_zip_name}"
        linux_asset_sha = sha256_file(linux_asset)
        linux_zip_sha = sha256_file(linux_zip)
        linux_zip_size = linux_zip.stat().st_size
        linux_deb_name = f"Voice-{args.version}-linux-amd64.deb"
        linux_appimage_name = f"Voice-{args.version}-linux-x86_64.AppImage"
        if linux_deb is not None:
            if linux_deb.name != linux_deb_name:
                raise SystemExit(f"Linux .deb must be named {linux_deb_name}.")
            linux_deb_url = f"{release_base}/{linux_deb_name}"
            linux_deb_sha = sha256_file(linux_deb)
            linux_deb_size = linux_deb.stat().st_size
        if linux_appimage is not None:
            if linux_appimage.name != linux_appimage_name:
                raise SystemExit(
                    f"Linux AppImage must be named {linux_appimage_name}."
                )
            linux_appimage_url = f"{release_base}/{linux_appimage_name}"
            linux_appimage_sha = sha256_file(linux_appimage)
            linux_appimage_size = linux_appimage.stat().st_size
    checksum_lines = [
        f"{asset_sha}  {asset_name}",
        f"{dmg_sha}  {dmg_name}",
    ]
    if windows_asset is not None:
        checksum_lines.extend(
            [
                f"{windows_asset_sha}  {windows_asset_name}",
                f"{windows_zip_sha}  {windows_zip_name}",
            ]
        )
        if windows_installer is not None:
            checksum_lines.append(
                f"{windows_installer_sha}  {windows_installer_name}"
            )
    if linux_asset is not None:
        checksum_lines.extend(
            [
                f"{linux_asset_sha}  {linux_asset_name}",
                f"{linux_zip_sha}  {linux_zip_name}",
            ]
        )
        if linux_deb is not None:
            checksum_lines.append(f"{linux_deb_sha}  {linux_deb_name}")
        if linux_appimage is not None:
            checksum_lines.append(
                f"{linux_appimage_sha}  {linux_appimage_name}"
            )
    checksums = "\n".join(checksum_lines) + "\n"
    (output / "checksums.txt").write_text(checksums)

    assets_payload = {
        "aarch64-apple-darwin": {
            "url": asset_url,
            "sha256": asset_sha,
            "format": "app-tar-gz",
        }
    }
    if windows_asset is not None:
        assets_payload["x86_64-pc-windows-msvc"] = {
            "url": windows_asset_url,
            "sha256": windows_asset_sha,
            "format": "binary",
        }
    if linux_asset is not None:
        assets_payload["x86_64-unknown-linux-gnu"] = {
            "url": linux_asset_url,
            "sha256": linux_asset_sha,
            "format": "binary",
        }
    payload = {
        "client": {
            "version": args.version,
            "notes": notes,
            "assets": assets_payload,
        }
    }
    payload_bytes = json.dumps(payload, separators=(",", ":"), ensure_ascii=False).encode()
    signature = ed25519_sign(payload_bytes, key_path)
    feed = {
        "payload": base64.b64encode(payload_bytes).decode(),
        "signature": base64.b64encode(signature).decode(),
    }
    (output / "voice-update.json").write_text(json.dumps(feed, indent=2) + "\n")

    dmg_signature = base64.b64encode(ed25519_sign(client_dmg.read_bytes(), key_path)).decode()
    pub_date = format_datetime(args.released.astimezone(timezone.utc), usegmt=True)
    description = escape(notes) if notes else escape(f"Voice {args.version}")
    appcast = f"""<?xml version="1.0" encoding="utf-8"?>
<rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
  <channel>
    <title>Voice Releases</title>
    <link>{escape(latest_base)}/appcast.xml</link>
    <description>Voice desktop app releases</description>
    <language>en</language>
    <item>
      <title>Voice {escape(args.version)}</title>
      <pubDate>{pub_date}</pubDate>
      <sparkle:version>{escape(args.build_number)}</sparkle:version>
      <sparkle:shortVersionString>{escape(args.version)}</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>{escape(args.appcast_minimum_system_version)}</sparkle:minimumSystemVersion>
      <description>{description}</description>
      <enclosure url="{escape(dmg_url)}" sparkle:version="{escape(args.build_number)}" sparkle:shortVersionString="{escape(args.version)}" sparkle:minimumSystemVersion="{escape(args.appcast_minimum_system_version)}" sparkle:edSignature="{dmg_signature}" length="{dmg_size}" type="application/octet-stream"/>
    </item>
  </channel>
</rss>
"""
    (output / "appcast.xml").write_text(appcast)

    windows_download = ""
    if windows_asset is not None:
        if windows_installer is not None:
            windows_download += (
                f"\n- [Windows x64 installer EXE]({windows_installer_url})"
            )
        windows_download += f"\n- [Windows x64 ZIP]({windows_zip_url})"
    linux_download = ""
    if linux_asset is not None:
        if linux_deb is not None:
            linux_download += f"\n- [Linux Debian package]({linux_deb_url})"
        if linux_appimage is not None:
            linux_download += f"\n- [Linux AppImage]({linux_appimage_url})"
        linux_download += f"\n- [Linux x64 tarball]({linux_zip_url})"
    release_notes = f"""# Voice {args.version}

Released {released_iso}

{notes if notes else f"Voice {args.version}."}

## Downloads

- [macOS (Apple Silicon) DMG]({dmg_url})
- [macOS app archive]({asset_url}){windows_download}{linux_download}
- Server image: `{args.server_image}:{args.version}` (also `:stable`)

## Checksums

```
{checksums}```
"""
    (output / "release-notes.md").write_text(release_notes)

    assets_manifest = {
        "aarch64-apple-darwin": {
            "url": asset_url,
            "sha256": asset_sha,
            "format": "app-tar-gz",
            "dmg": {
                "url": dmg_url,
                "sha256": dmg_sha,
                "size_bytes": dmg_size,
            },
        }
    }
    if windows_asset is not None:
        assets_manifest["x86_64-pc-windows-msvc"] = {
            "url": windows_asset_url,
            "sha256": windows_asset_sha,
            "format": "binary",
            "zip": {
                "url": windows_zip_url,
                "sha256": windows_zip_sha,
                "size_bytes": windows_zip_size,
            },
        }
        if windows_installer is not None:
            assets_manifest["x86_64-pc-windows-msvc"]["installer"] = {
                "url": windows_installer_url,
                "sha256": windows_installer_sha,
                "size_bytes": windows_installer_size,
            }
    if linux_asset is not None:
        assets_manifest["x86_64-unknown-linux-gnu"] = {
            "url": linux_asset_url,
            "sha256": linux_asset_sha,
            "format": "binary",
            "tar_gz": {
                "url": linux_zip_url,
                "sha256": linux_zip_sha,
                "size_bytes": linux_zip_size,
            },
        }
        if linux_deb is not None:
            assets_manifest["x86_64-unknown-linux-gnu"]["deb"] = {
                "url": linux_deb_url,
                "sha256": linux_deb_sha,
                "size_bytes": linux_deb_size,
            }
        if linux_appimage is not None:
            assets_manifest["x86_64-unknown-linux-gnu"]["appimage"] = {
                "url": linux_appimage_url,
                "sha256": linux_appimage_sha,
                "size_bytes": linux_appimage_size,
            }
    manifest = {
        "version": args.version,
        "tag": tag,
        "released_at": released_iso,
        "release_url": f"https://github.com/{repo}/releases/tag/{tag}",
        "update": {
            "feed_url": f"{latest_base}/voice-update.json",
            "appcast_url": f"{latest_base}/appcast.xml",
            "manifest_url": f"{latest_base}/releases.json",
        },
        "server": {
            "version": args.version,
            "image": args.server_image,
            "immutable_tag": args.version,
            "stable_tag": "stable",
            "digest": args.server_digest or None,
            "minimum_client_protocol": args.minimum_client_protocol,
            "minimum_client_version": args.minimum_client_version,
        },
        "client": {
            "version": args.version,
            "minimum_server_protocol": args.minimum_server_protocol,
            "minimum_server_version": args.minimum_server_version,
            "assets": assets_manifest,
        },
    }
    (output / "releases.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(f"Wrote release metadata for Voice {args.version} to {output}")


if __name__ == "__main__":
    main()
