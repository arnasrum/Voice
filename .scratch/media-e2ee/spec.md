# Media end-to-end encryption

**Status:** needs-info — product decision required before implementation.

The current voice and screen-share media path is hop-by-hop WebRTC/SRTP: the
host terminates encryption on the server and can read every audio and video
frame (though it does not log them). [voice research](../streaming-research/voice.md)
and [video research](../streaming-research/video.md) identified this as a real
product/threat-model limitation: a host can hear calls and view shared screens
on its own server.

**Decision to make:** Does the product promise that a host cannot read calls
(adopt E2EE), or is the host explicitly trusted (document the limitation and
keep hop-by-hop)? Do not half-implement.

## If adopted

- Group key agreement: MLS ([RFC 9420](https://www.rfc-editor.org/rfc/rfc9420)),
  one group per voice channel, delivery service + external sender on the host,
  per-installation identity bound to the existing membership (ADR 0001).
- Frame encryption: SFrame ([RFC 9605](https://www.rfc-editor.org/rfc/rfc9605))
  applied after encode and before RTP packetization; server keeps forwarding
  opaque payloads and RTCP metadata.
- Voice first; screen audio and video need a shared-keyframe-metadata solution
  because the server currently reads VP8 keyframe bits and video payloads become
  opaque.
- Reference deployments: Discord DAVE, LiveKit E2EE, Element Call.
- Measure SFrame bandwidth overhead (about 26.9% at 32 kbps/20 ms fullband),
  join/epoch-transition latency, decryption failures during transitions,
  NACK/retransmission behavior, CPU, and unchanged jitter-buffer/PLC/DRED
  behavior.

## Non-goals

- Home-grown group ratchets; use MLS + SFrame libraries.
- Encrypting the media transport itself or hiding who is in the call/traffic
  pattern from the host.
