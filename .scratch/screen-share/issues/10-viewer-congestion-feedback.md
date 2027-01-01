# 10: Send worst-viewer congestion back to the screen publisher

Status: resolved
Blocked by: none
Spec: [Screen sharing](../spec.md)

**What to build:** A slow viewer of a screen share was paused by the relay,
but the publisher only saw its own uplink receiver reports and kept sending the
full rate for everyone. Aggregate the worst viewer's fraction lost and jitter
per active share on the server, send it to a publisher that opts in, and let the
publisher's existing rate controller lower video bitrate/fps for the room.

- [x] Server aggregates fresh viewer receiver reports per share (worst
  `fraction_lost`, worst `jitter`, report and viewer counts) and forgets a
  viewer when its watch ends.
- [x] `VoiceRequest::Join` gains optional `screen_feedback` and the server sends
  `VoiceEvent::ScreenQuality { quality: ListenerQuality }` only to opted-in
  share owners; absent fields remain compatible with old peers.
- [x] Client forwards `ScreenQuality` into the screen publisher's rate
  controller; loss lowers bitrate/fps and clean reports recover within the
  configured ceiling.
- [x] Unit tests cover server viewer-quality aggregation/removal and the
  controller's viewer-loss reaction/recovery.

## Implementation notes

- `crates/protocol/src/lib.rs`: `Join.screen_feedback` (skipped when false) and
  `VoiceEvent::ScreenQuality`.
- `crates/server/src/http/voice/room/screen.rs`: `Share` owns viewer quality
  map and quality watch; `crates/server/src/http/voice/media/screen.rs`
  `ViewerFeedback` records distinct RR blocks per viewer, and `Watch` drop
  removes its entry.
- `crates/server/src/http/voice.rs`: publisher sessions with `screen_feedback`
  receive quality watching their own active share via a small forwarding task.
- `crates/client/src/voice.rs` and `crates/client/src/voice/screen.rs`: send
  `screen_feedback` when screen publishing is configured, route
  `ScreenQuality` into `Signaling::viewer_quality`.
- `crates/client/src/voice/screen/publish.rs` and `rate.rs`: publisher task
  observes the viewer-loss watch alongside uplink RTCP reports;
  `CongestionControl::observe_viewer` shares the loss thresholds/hysteresis.
- Checks run: protocol tests, `cargo test -p voice-client --offline voice::screen`,
  `cargo test -p voice-server --offline screen::`, media tests and workspace
  check.
- Gate still open: whether worst-viewer lowering improves mixed-link calls more
  than it hurts fast viewers is a measurement item in ticket
  [12](12-screen-quality-measurement.md).
