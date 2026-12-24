# 07 — Verify screen sharing in packaged releases

Status: ready-for-agent
Blocked by: 05, 06
Spec: [Screen sharing](../spec.md)

- [ ] Native cross-platform share/watch on macOS, Windows and Linux; include Wayland and X11 results.
- [ ] Verify old client/new server and new client/old server, capture permissions, interrupted watches, and release updates on the packaged clients.
- [ ] Measure client CPU, server CPU/egress on a GPU-less host, and audio behavior with slow and multiple viewers. Record size, framerate, bitrate and viewer count alongside results.
- [ ] Publish supported combinations, dependency/license notices, expected bandwidth, and user instructions only after native checks pass.

## Verification notes — partial matrix complete; native Windows/X11 and packaged updates blocked

Verified on 2026-12-24:

- **Native macOS publisher → viewer:** real client fixture against the stock current server, PostgreSQL, and TLS proxy, with both display and window capture. Display sharing ran with 1 and 2 viewers; every viewer decoded a 1662x1080 frame with readable text, stayed healthy for a 10 s steady window, and both sessions remained connected after stop.
- **Headless Linux Wayland publisher → viewer:** two real client sessions against the stock server through the ScreenCast portal, PipeWire, libvpx VP8, and TLS proxy decoded 1280x720 frames with readable text at 53,070 lit pixels, survived the 2.4 s keepalive/source check, and stopped cleanly. The test-only xdg-desktop-portal-wlr DMA-BUF bypass was removed after capture; production code was unchanged. See ticket 06 for the full setup and limits.
- **Old client → new server:** `screen_opt_in_is_additive_to_the_legacy_join` passes; `screen_relay_authenticates_arbitrates_and_revokes_media` passes against PostgreSQL and covers the pre-screen wire format, legacy member with no screen events, audio flows, racing publishers, stale and invalid watch requests, coalesced PLI, stalled viewers, unwatch/leave/revocation, and audio continuing while a stalled viewer's queue is full.
- **New client → old server:** `client_stays_audio_only_against_legacy_server` passes against a real `59264cd` server build + TLS proxy. The new client connects audio, receives no `ScreenCapabilities`/`Screen` update, stays connected for 1.5 s idle, and exits cleanly. The server test above also verifies the legacy join shape.
- **Interrupted watches / slow viewers:** covered by the passing relay and media tests above (`a_lagged_watcher_recovers_after_half_the_sequence_space`, `late_watch_and_packet_loss_wait_for_keyframe`, `rejecting_publish_mline_keeps_watch_and_audio`, queued-watcher and revocation paths). No native desktop interruption test was run beyond those fixtures.
- **Client/package checks:** `cargo fmt --all -- --check` passed; `cargo check --workspace --all-targets --offline` passed; `cargo test -p voice-client --offline` passed with 293 passed, 4 ignored (the new legacy-server test is the fourth ignored test); `scripts/tests/package-macos`, `package-windows`, `package-linux`, and `release-tools` all passed, including update manifest selection/signature/asset validation and package layouts. Full `cargo test -p voice-server --offline` ran 83 passed, 2 unrelated failures (`live_text_delivery_sends_selected_message_and_unselected_activity`, `attachment_quota_counts_pending_and_concurrent_uploads_and_frees_on_retention`); neither touches screen sharing and both were left untouched.

### Runtime measurements (macOS host, stock current server, 10.0 s steady window)

| Viewers | Frame size | Viewer fps (decoded updates / viewer) | Estimated video kbps | Estimated server egress | Client process CPU (publisher + viewers) | Server CPU |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | 1662x1080 | 7.69 | ~638 | ~638 kbps | 73.3% | 5.3% |
| 2 | 1662x1080 | 7.45 | ~853 | ~1707 kbps | 94.4% | 11.1% |

- Client/server CPU from `top -l 2 -s 1 -pid` during the steady window; client CPU is the single test process containing the publisher and all viewers.
- Bitrate/egress are estimates from `lo0` byte deltas, assuming steady-state loopback traffic is video upload plus N viewer downloads (`delta/(1+N)` per stream). Audio was muted; control traffic is included in the delta.
- The server is the stock CPU-only `voice-server` (no encoder/decoder/GPU dependency); these CPU numbers were measured on the macOS host, while the ticket 06 run already proved the same server paths on a GPU-less Debian container. No Linux or Windows CPU measurement was taken.
- Slow-viewer behavior is covered by the server's bounded-queue/keyframe tests, not by throttling a native OS client's network.

### Blocked acceptance checks (ticket left unresolved)

- Native Windows share/watch, Graphics Capture picker/permission/OS-stop behavior, and packaged Windows codec dependencies remain unverified (ticket 05).
- Native X11 desktop capture and real GNOME/KDE/Wayland desktop portal behavior remain unverified; only headless wlroots Wayland was exercised (ticket 06).
- Real packaged-client end-to-end release updates were not run: there is no `vX.Y.Z` baseline tag, repository update signing/public-key variables are unset, and Windows/Linux native update execution is unverified. Update selection, signature verification, install staging, and package tests passed.
- Interactive capture-permission denial, compositor-side stop/source loss, and a real interrupted native viewer were not exercised end-to-end.
- README still advertises screen sharing as macOS-only (safe), and `docs/local-development.md` states Linux Wayland/X11 verification is pending. Expected bandwidth/support matrix should not be published until the native matrix passes.
