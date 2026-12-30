# Voice

Voice is a self-hosted desktop app for text chat, direct messages, and voice calls. You can join multiple independent servers from one client. Your account is specific to each server; there is no global Voice account.

## Get the desktop client

If a packaged build is available, install it. On Apple Silicon Macs, open the `.dmg` and drag `Voice.app` into Applications. macOS packages are ad-hoc signed but not yet notarized; if macOS warns on first launch, right-click `Voice.app` and choose **Open** (or allow it in **System Settings → Privacy & Security**). On Windows, run `Voice-<version>-windows-x64-setup.exe`, or extract `Voice-<version>-windows-x64.zip` and run `voice-client.exe` (keep `libmpv-2.dll` beside it). On Debian or Ubuntu x86_64, install `Voice-<version>-linux-amd64.deb` with `sudo apt install ./Voice-<version>-linux-amd64.deb`. On x86_64 Debian 12+, Ubuntu 24.04+, and Arch Linux, you can instead install the [Linux runtime packages](docs/local-development.md#linux-runtime-packages) and run `Voice-<version>-linux-x86_64.AppImage` (make it executable; on Arch install `fuse2` if it does not mount), or extract `Voice-<version>-linux-x64.tar.gz` and run `./voice-client`. Otherwise, build from this checkout on Apple Silicon macOS, Linux, or Windows. Install a current stable Rust toolchain and the [native build dependencies](docs/local-development.md) first, including the Metal Toolchain on macOS and libmpv on Windows.

```sh
cargo build --locked --release -p voice-client
./target/release/voice-client
```

If you don't have a server yet, [try one locally](#try-voice-on-your-machine) or [host one for your group](#host-a-server-for-your-group).

## Join a server

1. Ask your host for the server's HTTPS address and an invite code. An invite is single-use and normally expires after 24 hours.
2. Open Voice. If you already belong to a server, click **+** to add another.
3. Choose **Use invite**, enter the server address and invite code, then choose a display name, username, and password. Click **Join server**. Your display name is what other members see; your username is what you use to sign in.
4. If you already have an account on that server, choose **Sign in** instead. If you forgot the password, ask a server administrator for a reset token, then choose **Reset** on the join screen.

## Chat and call

- **Text channels:** Select a channel to read and send messages. Press **Enter** to send or **Shift+Enter** for a new line. Use the paperclip to attach a file or right-click a message for actions such as **Reply**.
- **Direct messages:** Click the **Voice** logo, then open an existing conversation or select **New** and pick a member. Direct messages belong to the server you share with that member.
- **Default theme:** Open **Settings → Account → Appearance** to choose System (follows your OS appearance), Light, or Dark. A server's custom theme overrides your default while that server is selected.
- **Voice channels:** Select a voice channel to join. You start muted; click the microphone to speak. The headphones button turns incoming audio off or back on, and the hang-up button leaves the call. If the microphone stops working, you can still listen; mute and unmute to retry it. A brief network interruption can recover without rejoining. Right-click a participant to adjust their volume. Switching text channels or servers doesn't move your active call.
- **Screen sharing:** In a call, use the screen control in the call strip to share your screen or a window; the arrow beside it opens or closes the picker and can change the shared source. Use the Screens and Windows tabs in the picker to switch source types. Click the stop-sharing icon to end it; the first share may ask for screen recording permission. Other members see who is sharing and can click the watch icon to view it in the main pane, double-click the video or use the fullscreen button to go fullscreen, and adjust the shared system audio with the volume slider. On a congested connection, video may slow down or pause to give voice more room. Sharing and watching continue while you switch channels or servers.
- **Server address:** Open **Settings → Account** or **Server settings** to see and change the current server URL. Changing it signs the server out on this device so you can sign in again at the new address; leave an active voice call first.
- **Audio settings:** Open **Settings → Audio** to pick a microphone and playback device, test them locally, or enable noise suppression. Choose Standard (light on CPU) or Enhanced (removes clicks and background noise more thoroughly) processing. The call strip also has device pickers. If you change devices mid-call, **leave and rejoin** to use the new selection.
- **Push-to-talk:** Turn it on in **Settings → Audio**. Unmute to keep the microphone ready, then hold the configured key to speak. Voice sends microphone audio only while you hold the key; mute again to close the microphone. Change mute, deafen, and push-to-talk bindings under **Voice shortcuts** on the same page. Voice shortcuts are app-local and don't fire while you're typing or while a modal is open.
- **Leaving a server:** Open **Settings → Account → Servers**, choose **Leave server** beside that server, and confirm. This removes your membership on the server, clears its saved sign-in on this device, and leaves any call and direct-message view for it. A signed-out server can instead be removed from this device. Rejoining later needs a new invite.

### Default shortcuts

| Action | macOS | Linux | Windows |
| --- | --- | --- | --- |
| Switch servers, channels, or direct messages | `Cmd+K` | `Ctrl+K` | `Ctrl+K` |
| Open Settings | `Cmd+,` | `Ctrl+,` | `Ctrl+,` |
| Toggle microphone mute | `Cmd+Shift+M` | `Ctrl+Shift+M` | `Ctrl+Shift+M` |
| Toggle deafen | `Cmd+Shift+D` | `Ctrl+Shift+D` | `Ctrl+Shift+D` |
| Talk when push-to-talk is enabled | Hold `V` | Hold `V` | Hold `V` |
| Move forward or backward through form controls | `Tab` / `Shift+Tab` | `Tab` / `Shift+Tab` | `Tab` / `Shift+Tab` |

The magnifying glass in the conversation header also opens the quick switcher. **Settings → Shortcuts** shows the current bindings.

## Try Voice on your machine

The local stack runs the server, PostgreSQL, and Caddy on your machine. It doesn't need a domain or a public certificate. Install Docker Compose and the [client build dependencies](docs/local-development.md).

From the repository root:

```sh
docker compose -f compose.dev.yaml up --build --wait
docker compose -f compose.dev.yaml exec -T server voice-server invite create
./scripts/dev-client
```

Join `https://localhost:8443` using the `code` field from the invite output. Try **General** under both text channels and voice channels. The launcher uses a separate development profile and trusts the local CA in addition to the system roots for the client process.

To test with two members, create another invite with the same command and run `./scripts/dev-client --profile .dev/client-b`. Choose a different username and display name. Use headphones or leave one mic muted to avoid feedback. Stop the stack with `docker compose -f compose.dev.yaml down`; this keeps the database and local CA for next time.

## Host a server for your group

On a fresh Linux VPS, point a public hostname at the server and allow TCP **80 and 443** and UDP **8444**. From the checkout on that VPS, run:

```sh
sudo ./scripts/setup-server --hostname voice.example.com
```

Replace `voice.example.com` with your hostname. The setup starts the stack and prints the first invite code for a new server. Administrators can open **Server settings → Invites** to create a single-use code with a chosen expiry and copy it. To create an invite from the host CLI instead, run this from the deployment directory:

```sh
docker compose run --rm --no-deps server invite create
```

Share the HTTPS address and each invite's `code` privately. Administrators open **Server settings** from the server header to create invite codes and manage members, channels, appearance, attachment limits, and emotes. The separate **Settings** gear is for preferences on this client.

For backups, updates, external PostgreSQL, and firewall troubleshooting, see [Self-hosting](docs/self-hosting.md). If text works but voice doesn't, check that the server's advertised UDP media port is reachable. If nobody can hear you, check that you're unmuted, that Voice has microphone permission, and that the correct input was selected before joining.

For building and testing from source, see [Local development](docs/local-development.md). For version compatibility and update behavior, see [Release updates](docs/release-updates.md).

## License

Voice is licensed under the [MIT License](LICENSE).
