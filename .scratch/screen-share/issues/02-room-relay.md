# 02 — Relay an opt-in share within a voice channel

Status: ready-for-agent
Blocked by: 01
Spec: [Screen sharing](../spec.md)

Extend voice signaling with optional bidirectional send/watch capabilities, share lifecycle, and watch/unwatch. Integrate the negotiated VP8 RTP path with the existing room and voice-session lifecycle.

- [ ] Old clients and servers stay audio-only; no unsupported offers, requests or events.
- [ ] Concurrent start has one winner; invalid session, wrong room, stale share ID and non-viewer receive no media.
- [ ] Relay preserves encoded payload/timing, uses negotiated output identifiers, and coalesces keyframe requests on late watch and loss. Rate/queue bounds keep audio and other watchers running.
- [ ] Stop, unwatch, departure, replacement, revocation, and archive/restore cancel affected RTP without affecting healthy audio.
- [ ] Exercise two publishers, opted-in and opted-out viewers, and another room with WebRTC loopback peers.
