# 05: Preserve RTP timing through the voice relay

See the [spec](../spec.md).

**What to build:** Replace the server's payload re-framing for voice with RTP pass-through. Receive `TrackRemote` RTP packets, keep the sender's sequence number, timestamp, marker/header extensions (where negotiated), and Opus payload, and write them to each recipient through a `TrackLocalStaticRTP` with the recipient track's SSRC. Do not synthesize a 20 ms sample per received payload. Handle source start/stop/mute and relay-slot reuse without leaking sequence/timestamp continuity between different members; dropped/lagged recipient packets must remain visible as RTP gaps. Follow the existing screen-share RTP relay patterns and keep screen paths untouched.

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Each recipient sees the sender's RTP sequence/timestamp progression (mapped to the recipient SSRC) and exact Opus payload; a missing sender packet appears as a sequence gap, not as compressed timing.
- [ ] Start, stop, source replacement, listener join/leave, and muted periods do not reuse stale sequence/timestamp/SSRC state across members; late joiners start cleanly.
- [ ] Existing screen-share relay behavior and audio-only WebRTC negotiation remain unchanged.
- [ ] Server loopback tests cover in-order forwarding, sender-side loss gaps, out-of-order/late handling, two recipients, and source replacement; `cargo fmt --all -- --check`, focused server voice tests, and workspace checks pass.
