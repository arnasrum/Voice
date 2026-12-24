# 02 — Relay an opt-in share within a voice channel

Status: resolved
Blocked by: 01
Spec: [Screen sharing](../spec.md)

Extend voice signaling with optional bidirectional send/watch capabilities, share lifecycle, and watch/unwatch. Integrate the negotiated VP8 RTP path with the existing room and voice-session lifecycle.

- [x] Old clients and servers stay audio-only; no unsupported offers, requests or events.
- [x] Concurrent start has one winner; invalid session, wrong room, stale share ID and non-viewer receive no media.
- [x] Relay preserves encoded payload/timing, uses negotiated output identifiers, and coalesces keyframe requests on late watch and loss. Rate/queue bounds keep audio and other watchers running.
- [x] Stop, unwatch, departure, replacement, revocation, and archive/restore cancel affected RTP without affecting healthy audio.
- [x] Exercise two publishers, opted-in and opted-out viewers, and another room with WebRTC loopback peers.

## Answer

Shipped optional video signaling and room-scoped VP8 relay on the existing WebRTC session. Each RTP packet identifies its share, so in-flight packets from a stopped share cannot be forwarded under a new reservation. The server forwards only to explicit viewers, bounds ingress and buffering, and coalesces RTCP keyframe requests. Existing clients remain audio-only; rejected video negotiation does not prevent Opus.

Independent spec and quality reviews completed. Verified with isolated PostgreSQL and authenticated WebSocket/UDP peers. `cargo fmt --all -- --check` and `cargo check -p voice-server --offline` passed. Focused tests: 14 server voice, 2 membership/archive, 2 protocol, and 9 client voice. The authenticated relay integration passed three additional runs.

Desktop capture and viewing, packaged platform tests, and public network throughput measurements are outside this ticket.
