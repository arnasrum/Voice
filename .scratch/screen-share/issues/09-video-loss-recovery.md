# 09: Recover screen video from single-packet loss

Status: resolved
Blocked by: none
Spec: [Screen sharing](../spec.md)

**What to build:** Screen video had keyframe-only recovery: any lost packet
dropped the rest of the frame and froze the viewer until a new VP8 keyframe.
Enable generic RTCP NACK (same-SSRC retransmission through the existing
webrtc-rs responder/generator interceptors) for VP8 on both peers, and hold
out-of-order packets briefly so a NACK retransmission can complete the frame
instead of triggering a keyframe.

- [x] Client and server VP8 capabilities advertise `nack` as well as `nack pli`;
  the server offer carries both feedback lines.
- [x] The server relay and client viewer reorder packets with a bounded window
  (128 packets, 120 ms), deliver them in sequence, and only after a gap expires
  fall back to keyframe recovery and PLI as before.
- [x] Reorder state resets on watch change, pause, lag/discontinuity, and
  loss/failure recovery, so stale packets do not leak across shares.
- [x] Unit tests cover in-order pass-through, gap fill, duplicates, expiry,
  sequence wrap, capacity bounds, reset, and client frame reassembly after a
  retransmit; existing relay and screen tests still pass.

## Implementation notes

- `crates/protocol/src/reorder.rs`: shared `Reorder<T>` window plus
  `VIDEO_REORDER_DELAY` (120 ms) and `VIDEO_REORDER_CAPACITY` (128 packets),
  with unit tests.
- `crates/server/src/http/voice/media.rs:598-613`: VP8 capability adds public
  `nack`; existing interceptor chain (`audio_interceptors`) already installs
  responder/generator for negotiated NACK streams.
- `crates/server/src/http/voice/media/screen.rs`: `relay_watch` runs the
  inbound publisher stream through `Reorder<Packet>` before `FrameGate`, and
  arms a timer for gap expiry.
- `crates/client/src/voice/screen.rs` and `crates/client/src/voice.rs`: client
  VP8 capabilities advertise public `nack`; `crates/client/src/voice/screen/media.rs`
  runs viewer packets through `Reorder<Packet>` inside `Frames`, with expiry in
  the video select loop.
- Checks run: `cargo test -p voice-protocol --offline`,
  `cargo test -p voice-client --offline voice::screen`,
  `cargo test -p voice-server --offline screen::`,
  `cargo test -p voice-server --offline media::tests`,
  `cargo check --workspace --all-targets --offline`.
- Not measured: live loss/jitter recovery fraction and RTT fit on real links;
  this is the measurement work in ticket [12](12-screen-quality-measurement.md).
