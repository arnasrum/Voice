# 01 — Establish the VP8 transport baseline

Status: resolved
Blocked by: none
Spec: [Screen sharing](../spec.md)

Register a single VP8 codec at 90 kHz in the existing server WebRTC media engine. Keep the Opus codec and audio-only offers unchanged. This ticket does not enable sharing or change the public wire protocol.

- [x] An ordinary voice peer still offers Opus and no video m-line.
- [x] An explicitly enabled video transceiver negotiates VP8 and carries an encoded RTP payload with its timestamp and marker intact over loopback UDP through the production media engine.
- [x] The server gains no encoder, decoder, runtime library, or GPU dependency.

## Answer

Registered VP8 with picture-loss indication (PLI) feedback in the server media engine. The test-only video exchange preserves the encoded VP8 payload, RTP timestamp and frame marker across both directions. Production voice still offers Opus only.

Independent spec and quality reviews completed; added PLI negotiation and bounded loopback retry/cleanup in response. `cargo fmt --all -- --check` and `cargo test -p voice-server --offline http::voice::` passed (5 tests); the VP8 loopback test passed five additional runs. Room arbitration, forwarding and capture are not wired in this ticket.
