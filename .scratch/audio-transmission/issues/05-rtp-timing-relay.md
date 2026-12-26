# 05: Preserve RTP timing through the voice relay

See the [spec](../spec.md).

**What to build:** Replace the server's payload re-framing for voice with RTP pass-through. Receive `TrackRemote` RTP packets, keep the sender's sequence number, timestamp, marker/header extensions (where negotiated), and Opus payload, and write them to each recipient through a `TrackLocalStaticRTP` with the recipient track's SSRC. Do not synthesize a 20 ms sample per received payload. Handle source start/stop/mute and relay-slot reuse without leaking sequence/timestamp continuity between different members; dropped/lagged recipient packets must remain visible as RTP gaps. Follow the existing screen-share RTP relay patterns and keep screen paths untouched.

**Blocked by:** none.

**Status:** done

- [x] Each recipient sees the sender's RTP sequence/timestamp progression (mapped to the recipient SSRC) and exact Opus payload; a missing sender packet appears as a sequence gap, not as compressed timing.
- [x] Start, stop, source replacement, listener join/leave, and muted periods do not reuse stale sequence/timestamp/SSRC state across members; late joiners start cleanly.
- [x] Existing screen-share relay behavior and audio-only WebRTC negotiation remain unchanged.
- [x] Server loopback tests cover in-order forwarding, sender-side loss gaps, out-of-order/late handling, two recipients, and source replacement; `cargo fmt --all -- --check`, focused server voice tests, and workspace checks pass.

## Implementation notes

- `crates/server/src/http/voice/room.rs`: voice sources now broadcast full `webrtc::rtp::packet::Packet` values instead of payload bytes.
- `crates/server/src/http/voice/media.rs`: `receive_audio` reuses a 1500-byte buffer with `track.read`; each forwarded track is a `TrackLocalStaticRTP`; `forward_audio` preserves sender sequence/timestamp/marker/payload (mapping through a per-slot `Timeline` so source replacement continues after the previous output and late/out-of-order packets do not regress the timeline; replacement packets that map at or before the previous source's boundary are dropped) and writes with the recipient track SSRC. Broadcast lag continues to drop packets and remain visible as RTP sequence gaps. Voice negotiates no end-to-end audio header extensions; hop-by-hop extensions such as transport-cc are stripped rather than leaked to listeners.
- `TrackLocalStaticRTP` binding overwrites recipient SSRC/payload type and injects negotiated binding extensions; sender markers and Opus payload pass through unchanged.
- `crates/server/src/http/voice/media/screen/tests.rs`: updated the voice-source subscription assertion for packet payloads; screen relay code itself is unchanged.

## Verification

- Independent review found replacement-source late packets colliding with prior sequence numbers, source header extensions forwarded verbatim despite hop-by-hop negotiation, and a per-packet allocation in `receive_audio`; all were fixed (timeline boundary drop, extension stripping, reused read buffer).
- `cargo fmt --all -- --check` clean.
- `cargo test --locked -p voice-server http::voice::media::tests`: 4 passed (loopback covers two recipients, sender loss gap, out-of-order/late, source replacement, late listener, and RTCP RTT/stat feedback).
- `cargo test --locked -p voice-server http::voice::media::screen::tests`: 6 passed.
- `cargo check --workspace --all-targets --locked` clean.
