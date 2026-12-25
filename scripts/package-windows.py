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

from release_metadata import release_version

WINDOWS_TARGET = "x86_64-pc-windows-msvc"


def parse_args() -> argparse.Namespace:
    root = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", help="Existing voice-client.exe; builds a release binary when omitted")
    parser.add_argument("--mpv-dll", default=os.environ.get("MPV_DLL", ""))
    parser.add_argument("--output", default="dist")
    parser.add_argument("--version", default="")
    parser.add_argument(
        "--installer",
        action="store_true",
        help="Also create an NSIS setup .exe (requires makensis)",
    )
    parser.add_argument("--makensis", default=os.environ.get("MAKENSIS", ""))
    args = parser.parse_args()
    expected_version = release_version(root)
    args.version = args.version or expected_version
    if args.version != expected_version:
        raise SystemExit(
            f"Version {args.version} does not match release version {expected_version}."
        )
    os.environ["VOICE_APP_VERSION"] = args.version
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


def find_makensis(value: str) -> Path:
    if value:
        path = Path(value)
    else:
        found = shutil.which("makensis")
        if found:
            path = Path(found)
        else:
            candidates = [
                Path(os.environ.get("ProgramFiles(x86)", "")) / "NSIS" / "makensis.exe",
                Path(os.environ.get("ProgramFiles", "")) / "NSIS" / "makensis.exe",
            ]
            path = next((item for item in candidates if item.is_file()), candidates[0])
    if not path.is_file():
        raise SystemExit("makensis is required for --installer (install NSIS).")
    return path


def build_installer(
    output: Path, binary: Path, mpv_dll: Path, version: str, makensis: Path
) -> Path:
    installer = output / f"Voice-{version}-windows-x64-setup.exe"
    script = output / f"Voice-{version}-windows-x64-setup.nsi"
    source_dir = output / f"Voice-{version}-windows-x64-setup"
    source_dir.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(binary, source_dir / "voice-client.exe")
    shutil.copyfile(mpv_dll, source_dir / mpv_dll.name)
    binary_arg = (source_dir / "voice-client.exe").resolve()
    mpv_arg = (source_dir / mpv_dll.name).resolve()
    icon = Path(__file__).resolve().parent.parent / "crates/client/assets/app-icon.ico"
    if not icon.is_file():
        raise SystemExit(f"App icon not found: {icon}")

    def nsis_path(path: Path) -> str:
        return str(path).replace('"', "")

    icon_arg = nsis_path(icon)
    script.write_text(
        f"""Unicode True
Name "Voice"
OutFile "{nsis_path(installer.resolve())}"
InstallDir "$LOCALAPPDATA\\Programs\\Voice"
InstallDirRegKey HKCU "Software\\Voice" "InstallDir"
RequestExecutionLevel user
!define MUI_ICON "{icon_arg}"
!define MUI_UNICON "{icon_arg}"
IconFile "{icon_arg}"
UninstallIconFile "{icon_arg}"
!include "MUI2.nsh"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Install"
  SetOutPath "$INSTDIR"
  File "{nsis_path(binary_arg)}"
  File "{nsis_path(mpv_arg)}"
  CreateShortcut "$DESKTOP\\Voice.lnk" "$INSTDIR\\voice-client.exe"
  CreateDirectory "$SMPROGRAMS\\Voice"
  CreateShortcut "$SMPROGRAMS\\Voice\\Voice.lnk" "$INSTDIR\\voice-client.exe"
  CreateShortcut "$SMPROGRAMS\\Voice\\Uninstall Voice.lnk" "$INSTDIR\\uninstall.exe"
  WriteUninstaller "$INSTDIR\\uninstall.exe"
  WriteRegStr HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Voice" "DisplayName" "Voice"
  WriteRegStr HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Voice" "DisplayVersion" "{version}"
  WriteRegStr HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Voice" "Publisher" "Voice"
  WriteRegStr HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Voice" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Voice" "DisplayIcon" "$INSTDIR\\voice-client.exe"
  WriteRegStr HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Voice" "UninstallString" '"$INSTDIR\\uninstall.exe"'
  WriteRegStr HKCU "Software\\Voice" "InstallDir" "$INSTDIR"
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\\voice-client.exe"
  Delete "$INSTDIR\\{mpv_dll.name}"
  Delete "$INSTDIR\\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$DESKTOP\\Voice.lnk"
  Delete "$SMPROGRAMS\\Voice\\Voice.lnk"
  Delete "$SMPROGRAMS\\Voice\\Uninstall Voice.lnk"
  RMDir "$SMPROGRAMS\\Voice"
  DeleteRegKey HKCU "Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\Voice"
  DeleteRegKey HKCU "Software\\Voice"
SectionEnd
"""
    )
    installer.unlink(missing_ok=True)
    result = subprocess.run([str(makensis), "-V2", str(script)], check=False)
    script.unlink(missing_ok=True)
    shutil.rmtree(source_dir, ignore_errors=True)
    if result.returncode != 0 or not installer.is_file() or installer.stat().st_size == 0:
        raise SystemExit(f"makensis failed to create {installer}")
    print(f"Created {installer}")
    return installer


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
    if args.installer:
        build_installer(
            output, binary, mpv_dll, args.version, find_makensis(args.makensis)
        )


if __name__ == "__main__":
    main()
