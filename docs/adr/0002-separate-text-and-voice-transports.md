# Separate text and voice transports

Use HTTPS and WebSocket for joining, text, and voice signaling, and use host-forwarded Opus over WebRTC for voice media. Reliable text delivery must not make fresh audio wait behind retransmissions on a shared connection. The host exposes a reachable UDP media endpoint; if UDP is unavailable, the client reports voice unavailable and text stays usable rather than falling back to a project-operated relay.
