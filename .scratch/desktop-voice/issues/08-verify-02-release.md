# 08: Verify the 0.2 desktop and voice release

**What to build:** Run the integrated release acceptance flows against the shipped desktop clients and isolated self-hosted servers. Record what passed and any platform limits before calling 0.2 ready.

**Blocked by:** [04](04-show-speaking-activity.md), [07](07-reduce-steady-microphone-noise.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), criteria 1–5.

- [ ] Exercise the layout, roster, device selection, local tests, and suppression together on Apple Silicon macOS and x86-64 Linux, including keyboard navigation, narrow windows, a known audio signal, and real microphone and speaker operation.
- [ ] With two independent Compose servers, prove that text, roster, speaking state, and media are scoped to the correct server and channel. Switching text views leaves the call intact and room handoff ends the previous call.
- [ ] Stop one server during a call on the other, then restore it. Verify text reconnects, interrupted sends do not look accepted, stale presence is not shown as current, and dropped voice requires an explicit muted rejoin. Block voice UDP while leaving HTTPS available and verify text still works without a relay.
- [x] Record outcomes against the five release criteria. Do not mark the release verified if a required scenario or release target went untested.

## Verification

Status remains `ready-for-agent`: 0.2 is **not** marked verified. Outcomes by spec criterion:

1. **Layout and navigation — partially verified.** Apple Silicon macOS: layout, narrow windows, keyboard focus, composer visibility, and pending/failed/unconfirmed distinction verified in ticket 02; today the composer stayed visible and usable while browsing the second server during a call. x86-64 Linux: `cargo check --target x86_64-unknown-linux-gnu` passes for protocol, server, and client, but no Linux machine with a display, microphone, or speakers was available, so the hardware run remains outstanding.
2. **Presence, roster, and speaking — partially verified.** Two independent Compose servers on macOS (separate databases, ports 8443/8445, separate CAs): text and presence browsing are scoped to the selected server, explicit voice join starts muted, switching text/servers leaves the call intact, and stopping one server shows its presence as unavailable while the other server's call continues. Roster updates on join/leave/mute/switch/archive/removal and same-server speaking for the correct member were verified in tickets 03–04. Receiver-side media and speaking isolation across the two servers was **not** proven in this pass (single receiving client; per ticket 04 the speaking indicator alone is not proof of received audio), so the two-server checkbox above stays open.
3. **Device selection and recovery — partially verified.** macOS (tickets 05–06): inputs/outputs selectable independently including system default, choices persist across restarts and apply on the next join, tests stay local, and the in-use devices are shown. Only the machine's available devices could be exercised, and the missing-device/denied-permission surface paths are implemented but were not driven live; explicit muted rejoin after recovery follows the implemented flow. No Linux run.
4. **Real audio and preserved first-release behavior — partially verified.** Real microphone/speaker operation with known signals on macOS across tickets 04–07; today text isolation between servers, text auto-reconnect after server restore, no stale presence (tile "Off", "Presence unavailable", read-only cached history with sends disabled), and an uninterrupted surviving call. Dropped voice requiring explicit muted rejoin was verified in earlier tickets. Blocking voice UDP while HTTPS stays available was not run in this pass, and there was no Linux audio run.
5. **Suppression comparison — partially verified.** Automated steady-noise attenuation and toggle-continuity tests pass; the local same-sample comparison ran live on macOS and the user confirmed it works in a noisy room (ticket 07). Formal quiet-speech intelligibility and live-latency listening checks and the receiver-side muted-toggle audio check remain open, as does any Linux run.

Checks run this pass: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (no warnings), `cargo test --locked --workspace` (13 passed), x86-64 Linux target check for protocol/server/client, and the two-server desktop flows above on Apple Silicon macOS.
