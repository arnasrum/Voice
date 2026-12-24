# 01 — Establish the VP8 transport baseline

Status: claimed
Blocked by: none
Spec: [Screen sharing](../spec.md)

Register a single VP8 codec at 90 kHz in the existing server WebRTC media engine. Keep the Opus codec and audio-only offers unchanged. This ticket does not enable sharing or change the public wire protocol.

- [ ] An ordinary voice peer still offers Opus and no video m-line.
- [ ] An explicitly enabled video transceiver negotiates VP8 and carries an encoded RTP payload with its timestamp and marker intact over loopback UDP through the production media engine.
- [ ] The server gains no encoder, decoder, runtime library, or GPU dependency.

Run the focused media tests and get independent spec/quality review.
