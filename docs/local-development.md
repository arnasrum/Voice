# Test Voice locally

Install Docker Compose and Rust. For the desktop build, install `opus`, `pkg-config`, and `libvpx` on macOS (for example, `brew install opus pkg-config libvpx mpv`), or `libopus-dev`, `libasound2-dev`, `libpipewire-0.3-dev`, `libvpx-dev`, and `pkg-config` on Debian or Ubuntu. macOS may ask for microphone permission the first time you unmute.

The desktop client uses GPUI, which compiles Metal shaders on macOS and additionally requires the Metal Toolchain component: `xcodebuild -downloadComponent MetalToolchain` (about 840 MB, one time). If `xcode-select -p` points at Command Line Tools, builds need `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer`; `scripts/dev-client` sets this automatically when `metal` is missing from the selected developer dir. Plain `cargo build`/`cargo run` outside the script needs the variable exported manually in that case.

On Debian or Ubuntu, install the Linux desktop build dependencies (Wayland, X11, ALSA, DBus, fontconfig, Opus, libmpv, PipeWire, and libvpx):

```sh
sudo apt-get install -y build-essential clang cmake pkg-config \
  libasound2-dev libclang-dev libdbus-1-dev libfontconfig1-dev \
  libfreetype6-dev libmpv-dev libopus-dev libpipewire-0.3-dev \
  libvpx-dev libwayland-dev libx11-dev libx11-xcb-dev libxcb1-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev \
  libxkbcommon-dev libxkbcommon-x11-dev libxrandr-dev libxi-dev \
  libxcursor-dev libxinerama-dev libvulkan-dev
```

The Linux client requires a current stable Rust toolchain (GPUI's macros use an API that landed after Rust 1.96) and a Wayland or X11 session. Its runtime also needs the usual desktop libraries (`libwayland-client`, `libxkbcommon`, an OpenGL/Vulkan driver, `xdg-open`, and `libmpv.so.2`) plus a working XDG notification service for desktop notifications.

Linux screen sharing uses the `org.freedesktop.portal.ScreenCast` desktop portal and PipeWire, and encodes VP8 with libvpx. The runtime needs `pipewire`, a session manager such as `wireplumber`, `xdg-desktop-portal`, and a ScreenCast-capable portal backend for the desktop (for example `xdg-desktop-portal-gnome`, `xdg-desktop-portal-kde`, or `xdg-desktop-portal-wlr` on wlroots Wayland desktops). The sender requests only shared-memory frames (MemFd/MemPtr); a compositor or portal backend that offers only DMA-BUF frames reports an unsupported-buffer error instead of sharing. On Wayland and X11 desktops, pick the source in the portal dialog; canceling or denying it starts no capture. Linux Wayland and X11 verification on the release matrix is still pending, so the README continues to advertise macOS screen sharing only.

To package an x86_64 Linux release binary:

```sh
python3 scripts/package-linux --output dist
```

This runs `cargo build --locked --release -p voice-client` when `--binary` is omitted and creates `dist/Voice-<version>-linux-x64.tar.gz` (containing `voice-client`) plus the standalone update asset `dist/voice-client-x86_64-unknown-linux-gnu`. The packaged binary links to system libraries, so Linux users need the runtime counterparts of the build dependencies above, including libmpv, libopus, libpipewire-0.3, libvpx, and the desktop Wayland/X11/Vulkan libraries.

On Windows, install the Rust stable **MSVC** toolchain, Visual Studio Build Tools with Desktop development with C++, and CMake. Voice links dynamically to libmpv. Fetch the pinned 64-bit libmpv development package and prepare its import library with:

```powershell
 .\scripts\get-windows-mpv.ps1 -Destination C:\dev\mpv
 $env:MPV_LIB_DIR = 'C:\dev\mpv'
 $env:MPV_DLL = 'C:\dev\mpv\libmpv-2.dll'
 .\scripts\get-windows-libvpx.ps1
 ```

If your CMake is 4.x, also set `$env:CMAKE_POLICY_VERSION_MINIMUM = "3.5"` in that PowerShell session; the bundled Opus dependency in `audiopus_sys` still declares a pre-3.5 minimum.

The script downloads the package, verifies its SHA-256, and copies `libmpv.dll.a` to `mpv.lib` for the MSVC linker. Keep `libmpv-2.dll` beside `voice-client.exe` (or on `PATH`) when running. GPUI uses Direct3D 11, and credentials use Windows Credential Manager.

Windows screen sharing captures with Windows Graphics Capture and encodes VP8 with libvpx. `get-windows-libvpx.ps1` installs `libvpx:x64-windows-static-md` with a standalone classic-mode vcpkg (add it to `PATH` or set `VCPKG_ROOT`) and sets `VPX_INCLUDE_DIR` and `VPX_LIB_DIR` for the current terminal; the client statically links libvpx, so the packaged zip still only adds `libmpv-2.dll`. Windows capture and the native Graphics Capture picker are implemented but not yet natively verified; see the screen-sharing release-verification ticket.

```powershell
cargo build --locked --release -p voice-client
.\target\release\voice-client.exe
python scripts/package-windows.py --binary target\release\voice-client.exe --output dist
```

The packaged zip contains `voice-client.exe` and `libmpv-2.dll`; the standalone `voice-client-x86_64-pc-windows-msvc.exe` is the update-feed asset. Windows CI builds and links the client; native Windows runtime, signing, and installer testing remain pending. Report platform failures with the build output.

Inline MP4 playback and watching screen shares use libmpv 2.x (mpv 0.35 or
later) and its bundled FFmpeg VP8 decoder: install `mpv` with Homebrew on macOS,
or `libmpv-dev` on Debian or Ubuntu. Keep the shared library installed at
runtime.

Sharing a screen or window is implemented for macOS and Linux: macOS uses
ScreenCaptureKit and Linux uses the ScreenCast desktop portal with PipeWire;
both encode VP8 through libvpx. macOS asks for Screen & System Audio Recording
permission the first time you share; grant it in System Settings → Privacy &
Security if sharing reports that it is blocked. Windows publishing is not
available yet.

From the repository root:

```sh
docker compose -f compose.dev.yaml up --build --wait
docker compose -f compose.dev.yaml exec -T server voice-server invite create
./scripts/dev-client
```

In the desktop client, enter `https://localhost:8443`, the invite's `code`, and a display name. Select a text channel to test messaging, or join a voice channel and unmute to speak. The stack includes PostgreSQL and Caddy; it needs no `.env`, domain, or public certificate. HTTPS (TCP 8443) and voice (UDP 8444) are bound to loopback only. The launcher trusts Caddy's development CA for the client process only and uses `.dev/client` instead of your regular profile.

To join another server from this client, choose **Add server** and enter that server’s address and invite. Use the server list to switch chats. The client keeps both memberships; switching chats does not move an active voice call. If a server goes offline, the client marks it in the server list and reconnects text automatically. If a voice session drops, join it again when the server returns; it starts muted.

For a second client, create another invite with the command above, then open a separate profile:

```sh
./scripts/dev-client --profile .dev/client-b
```

Use a different display name. When testing voice between two clients on the same machine, use headphones or keep all but one microphone muted to avoid feedback. Test data and the local CA survive `docker compose -f compose.dev.yaml down`; run `up --build --wait` again to resume. Use the [self-hosting guide](self-hosting.md) for public deployments.

In **Settings → Audio**, **Noise suppression** starts off and can be changed during a call. To compare it outside a call, start the microphone test, record a three-second sample, then play it with and without suppression. The sample stays in memory and is discarded when the test closes. Use headphones for this check: an unmuted microphone on another client can still pick up sound from your speakers.
