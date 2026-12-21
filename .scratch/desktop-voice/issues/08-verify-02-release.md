# 08: Verify the 0.2 desktop and voice release

**What to build:** Run the integrated release acceptance flows against the shipped desktop clients and isolated self-hosted servers. Record what passed and any platform limits before calling 0.2 ready.

**Blocked by:** [04](04-show-speaking-activity.md), [07](07-reduce-steady-microphone-noise.md).

**Status:** ready-for-agent

Spec: [0.2](../spec.md#release-acceptance-criteria), criteria 1–5.

- [ ] Exercise the layout, roster, device selection, local tests, and suppression together on Apple Silicon macOS and x86-64 Linux, including keyboard navigation, narrow windows, a known audio signal, and real microphone and speaker operation.
- [x] With two independent Compose servers, prove that text, roster, speaking state, and media are scoped to the correct server and channel. Switching text views leaves the call intact and room handoff ends the previous call.
- [ ] Stop one server during a call on the other, then restore it. Verify text reconnects, interrupted sends do not look accepted, stale presence is not shown as current, and dropped voice requires an explicit muted rejoin. Block voice UDP while leaving HTTPS available and verify text still works without a relay.
- [x] Record outcomes against the five release criteria. Do not mark the release verified if a required scenario or release target went untested.

## Verification

Status remains `ready-for-agent`: 0.2 is **not** marked verified. Outcomes per spec criterion:

1. **Layout and navigation — partially verified.** Apple Silicon macOS: layout, narrow windows, and keyboard focus verified in ticket 02; devices/tests in 06; suppression in 07; two-server switching today (below), including composer visible while browsing another server during a call. x86-64 Linux: `cargo check --target x86_64-unknown-linux-gnu` passes for protocol, server, and client in a Linux container, but no Linux machine with a display, microphone, or speakers was available, so the hardware run remains outstanding.
2. **Two-server scoping — verified on macOS.** Two independent Compose projects (separate databases, ports 8443/8445, separate CAs): joined both from one client; text sent on the second server stays there; explicit voice join starts muted; the call strip shows "Other server" while browsing the second server and switches leave the call intact; room handoff ends the previous call (ticket 01/02 records); roster, speaking, archive, and membership-removal updates verified in tickets 03–04.
3. **Server stop/restore — verified on macOS except UDP blocking.** Stopped the second server during a call on the first: its tile shows "Off", presence reads "Presence unavailable" (not stale or "Empty"), text shows a disconnect banner with cached history read-only and sends disabled, and the surviving call is uninterrupted. After restore, text reconnects automatically and presence returns. Dropped voice requiring an explicit muted rejoin was verified in earlier tickets. Blocking voice UDP while HTTPS stays up was not run in this pass.
4. **Real audio and preserved first-release behavior — verified on macOS, not Linux.** Real microphone/speaker operation and known-signal checks ran across tickets 04–07 on macOS (speaking indicator, device tests, suppression comparison, user-confirmed noisy-room suppression). Isolation, reconnect, and explicit-rejoin behaviors above. No Linux audio hardware run.
5. **Suppression comparison — partially verified.** Automated steady-noise attenuation and toggle-continuity tests pass; the local same-sample comparison ran live on macOS and the user confirmed it works in a noisy room (ticket 07). Formal quiet-speech intelligibility and live-latency listening checks and the receiver-side muted-toggle audio check remain open, as does any Linux run.

Checks run this pass: `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` (no warnings), `cargo test --locked --workspace` (13 passed), x86-64 Linux target check for protocol/server/client, and the two-server desktop flows above on Apple Silicon macOS.
