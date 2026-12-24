#!/usr/bin/env python3
"""Package the Windows x64 Voice client for release.

Creates the standalone executable used by the update feed and a user-facing
zip containing the executable and libmpv DLL.
"""

from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import zipfile
from pathlib import Path

from release_metadata import workspace_version

WINDOWS_TARGET = "x86_64-pc-windows-msvc"


def parse_args() -> argparse.Namespace:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", help="Existing voice-client.exe; builds a release binary when omitted")
    parser.add_argument("--mpv-dll", default=os.environ.get("MPV_DLL", ""))
    parser.add_argument("--output", default="dist")
    parser.add_argument("--version", default="")
    args = parser.parse_args()
    args.version = args.version or workspace_version(root)
    if args.version != workspace_version(root):
        raise SystemExit(
            f"Version {args.version} does not match workspace version {workspace_version(root)}."
        )
    parts = args.version.split(".")
    if len(parts) != 3 or any(not part.isdigit() for part in parts):
        raise SystemExit(f"Version {args.version} is not stable X.Y.Z format.")
    if not args.mpv_dll and os.environ.get("MPV_LIB_DIR"):
        args.mpv_dll = str(Path(os.environ["MPV_LIB_DIR"]) / "libmpv-2.dll")
    if not args.mpv_dll:
        raise SystemExit("Pass --mpv-dll, or set MPV_DLL or MPV_LIB_DIR.")
    return args


def find_binary(root: Path, binary: str | None) -> Path:
    if binary:
        path = Path(binary).resolve()
    elif os.name == "nt":
        subprocess.run(
            ["cargo", "build", "--locked", "--release", "-p", "voice-client"],
            cwd=root,
            check=True,
        )
        path = root / "target" / "release" / "voice-client.exe"
    else:
        raise SystemExit("Pass --binary when packaging from a host other than Windows.")
    if not path.is_file():
        raise SystemExit(f"Client binary not found: {path}")
    return path


def main() -> None:
    args = parse_args()
    root = Path(__file__).resolve().parent.parent
    binary = find_binary(root, args.binary)
    mpv_dll = Path(args.mpv_dll).resolve()
    if not mpv_dll.is_file():
        raise SystemExit(f"libmpv DLL not found: {mpv_dll}")
    if mpv_dll.suffix.lower() != ".dll":
        raise SystemExit(f"libmpv runtime must be a DLL: {mpv_dll}")

    output = Path(args.output).resolve()
    output.mkdir(parents=True, exist_ok=True)
    asset = output / f"voice-client-{WINDOWS_TARGET}.exe"
    archive = output / f"Voice-{args.version}-windows-x64.zip"
    shutil.copyfile(binary, asset)
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as bundle:
        bundle.write(binary, "voice-client.exe")
        bundle.write(mpv_dll, mpv_dll.name)
    print(f"Created {asset}")
    print(f"Created {archive}")


if __name__ == "__main__":
    main()
