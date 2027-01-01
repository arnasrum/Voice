# 01: Per-member camera signaling and relay

Status: resolved
Blocked by: none
Spec: [Webcam video](../spec.md)

**What to build:** Extend voice signaling and the room model from one screen
share per channel to N independent per-member cameras with per-viewer watch.
The server only forwards encoded VP8 payloads using the existing bounded queue,
keyframe coalescing, timeline mapping, and pause-on-loss patterns.

- [x] Capability-gated protocol: camera publish/watch opt-in on Join, server
  confirmation, camera state/watch events, start/stop/watch/unwatch with a
  camera-session ID in RTP (analogous to `SCREEN_SHARE_RTP_EXTENSION`); old
  clients/servers stay audio-only with no unknown events.
- [x] Room holds per-member camera state; stale session IDs are rejected;
  leave/revocation/channel archive/stop cancels forwarding immediately and never
  resumes.
- [x] Relay bounds ingress bytes/pps and per-viewer queues, requests keyframes
  with coalesced PLI/FIR on watch/switch/loss, and never blocks audio or screen.
- [x] Tests cover legacy peers, racing watch/switch, revoked membership, stale
  IDs, audio continuity while a viewer stalls, and multi-member independence.

## Comments

- **2027-01-01 — implemented.** Additive protocol messages and `Source.camera`/`Room.cameras` state in `room/camera.rs`, separate camera publish/watch video transceivers and `VideoStream`-generic relay in `media/screen.rs`; tests cover per-member cameras, watching, own-screen exclusivity, stop/restart stale camera IDs, leave/revoke/archive cancellation without stopping other members, legacy audio-only offers, and camera SDP m-lines. The shared screen relay test also exercises viewer stalls with audio flowing; camera live two-client publish/watch is not yet run (ticket 07).
- **2027-01-01 — live server relay covered.** `http::voice::tests::camera_relay_publishes_watches_and_stops_without_audio_loss` runs two real WebSocket/WebRTC clients through camera opt-in, Start/Watch/Unwatch/StopCamera, CameraCapabilities/CameraState/CameraError, screen/camera exclusivity, VP8 keyframe relay with `CAMERA_RTP_EXTENSION` carrying the camera UUID, and camera stop/leave clearing watcher state while audio keeps flowing. Also fixed missing room-wide camera change notification so non-publisher `CameraState` updates on start/stop. Still native-runtime-only (ticket 07): OS camera capture/permissions, hot-plug/busy/portal handling, packaged codecs, Windows/Linux builds, multi-camera load, and lip-sync measurements.

## Notes

- Patterns to reuse: `.scratch/screen-share/issues/02-room-relay.md`,
  `crates/server/src/http/voice/media/screen.rs`,
  `crates/server/src/http/voice/room/screen.rs`.
- Do not reuse the screen-share singleton or two-second static keepalive.
