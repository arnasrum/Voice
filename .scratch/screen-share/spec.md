# Screen sharing in voice channels

## Outcome

A member in a voice session can share one display or window, optionally with system audio where the platform supports it. Other members in the same voice channel can choose **Watch** and stop watching without leaving voice. The server does not capture, decode, encode, record, or composite video and does not require a GPU.

## Scope and behavior

- One active share per voice channel, independent across channels and servers. Only a connected voice session can start or watch; race losers get a clear “Someone is already sharing” result without affecting audio. No automatic capture, viewing, or resume on reconnect.
- Use the OS picker or an explicit in-app source picker as appropriate. Show the selected source locally and a persistent stop action in the call strip, even after changing text channels, servers, or opening DMs. Cancellation or permission denial sends no frames. Source closure, OS stop, session leave or replacement, membership removal, channel archival, and media loss stop sharing. A restored channel never inherits an old share.
- A viewer sees the sharer's display name and a Watch action, then a video pane with a stop-watching action. Audio mute, deafen, and push-to-talk continue to mean microphone and voice audio only. An unsupported client still joins and uses audio; a video failure must not end an otherwise healthy voice session.
- System audio accompanies the screen share where supported (macOS ScreenCaptureKit, Windows WASAPI loopback, Linux PipeWire monitor); its failure must not stop the video share. No camera, remote control, recording, persistent history, concurrent shares in one channel, or server transcoding. macOS, Windows, and Linux each need native verification; do not advertise a working sender on an unverified platform.

## Media and signaling

- Keep HTTPS/WebSocket signaling and self-hosted WebRTC media on the existing UDP endpoint. This extends [the voice transport decision](../../docs/adr/0002-separate-text-and-voice-transports.md), not the text transport. Preserve the existing server-offer/client-answer ordering.
- Start with one VP8 stream, capped at 1920×1080, 15 fps and a 3 Mbit/s encoder target; size down to fit, preserve aspect ratio, and don't upscale. Use a maintained client encoder/decoder and document how it's shipped on each platform. Hardware acceleration is an optimization, not a server requirement. Measure client CPU and readability before making the defaults release claims.
- Negotiate video capabilities explicitly in both directions, independently of the minimum protocol version. Absent capability means audio-only. Older peers must receive neither a video offer nor unrecognized events. No new protocol or visible controls until the required path exists.
- The server arbitrates the share for the connected session and current channel revision. Use a share identifier to reject stale stop/watch/packet work. Screen frames use a video RTP track, not Opus's sample path. Forward encoded payloads, timestamps and frame markers; use negotiated output RTP identifiers and handle discontinuities when a source changes. On watch, loss, and late join, request a keyframe with bounded/coalesced feedback. Stop forwarding immediately on teardown. Never use an unbounded queue or let a stalled watcher block voice or other viewers.
- Budget for network, not GPU. At 3 Mbit/s, ten viewers consume about 30 Mbit/s server egress plus protocol overhead. A publisher uploads one copy; a room with no viewers has no video egress. Bound ingress rate and relay queues on the host; don't rely on a publisher honoring its encoder target. Drop video rather than adding audio latency under load.
- Media is protected hop-by-hop by WebRTC, not end-to-end between participants. The host terminates WebRTC; no video decoding, disk writes, screenshots, source titles, or frame contents in server logs.

## Voice signaling contract

- A client opts in with `join.screen.publish` and/or `join.screen.watch`. It waits for the server's `screen_capabilities` event confirming the directions negotiated with the initial Opus offer/answer. An old server ignores the optional join field; no confirmation means do not send screen commands.
- The server sends `screen_state` with the current share (`id`, `member_id`, `display_name`, `audio`) and the share ID this session is `watching`, or `null` for either. `start_screen_share` reserves the room; `stop_screen_share`, `watch_screen_share`, and `unwatch_screen_share` take a `share_id`. A rejected command returns `screen_error` without ending voice. Under signaling backpressure, excess rejections are coalesced into an overload error.
- Screen audio is a separate mono 48 kHz Opus track (48 kbps VBR, 20 ms frames), negotiated only when `join.screen.audio` and the server's audio m-lines are accepted. The server forwards audio RTP with sequence/timestamp mapping and strips hop-by-hop extensions; the viewer can adjust its volume independently. Because there is one active share per channel, audio identifies the share without the video extension.
- All video RTP carries the share UUID as 16 network-order bytes in the negotiated `urn:voice:screen-share-id` header extension. A sender starts RTP only after receiving its share ID. Keep sending a frame at least every few seconds even if the image is static: the host releases a share after 15 seconds without valid video RTP. A viewer discards frames for IDs it isn't watching. An unwatch or stop does not create new media transceivers, and a later share always has a fresh ID.

## Release verification

Verify mixed client/server versions (including pre-audio screen servers/clients), two racing sharers, viewer opt-in and stop, unrelated rooms, revoked membership, source closure, reconnection, audio under loss/lag, and a GPU-less server. Run native sharing, system-audio capture, and viewing on macOS, Windows, and Linux (Wayland and X11 where supported), including denied/canceled permission and the shipped codec dependencies. Document tested platforms, measured bitrate/CPU, the system-audio capture limit (Windows/Linux default-device loopback includes Voice's own call playback), and the supported fallback when capture is unavailable.

## Tickets

1. [VP8 transport baseline](issues/01-vp8-transport.md)
2. [Screen share signaling and room relay](issues/02-room-relay.md)
3. [Decode and watch a share](issues/03-watch.md)
4. [macOS capture and publishing](issues/04-macos-publish.md)
5. [Windows capture and publishing](issues/05-windows-publish.md)
6. [Linux capture and publishing](issues/06-linux-publish.md)
7. [Cross-platform release verification](issues/07-release-verification.md)
8. [Enable VP8 screen-content mode](issues/08-screen-content-mode.md)
9. [Recover screen video from single-packet loss](issues/09-video-loss-recovery.md)
10. [Send worst-viewer congestion back to the screen publisher](issues/10-viewer-congestion-feedback.md)
11. [Preserve audio/video timing on screen and camera streams](issues/11-audio-video-sync.md)
12. [Measure screen-share quality, loss recovery, and A/V sync](issues/12-screen-quality-measurement.md)
13. [Evaluate VP9, AV1, hardware encoders, and SVC/simulcast](issues/13-codec-evaluation.md)
