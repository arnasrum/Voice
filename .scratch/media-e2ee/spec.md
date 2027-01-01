# Media end-to-end encryption

**Status:** implemented (2027-01-01) — product decision: calls and shared video
are end-to-end encrypted; the host forwards encrypted media and can read
participants and traffic metadata, not encoded audio or video.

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

## Implementation (2027-01-01)

- `crates/client/src/voice/e2ee.rs`: OpenMLS group state + `sframe` AES-128-GCM
  frame encryption. A deterministic call leader creates a fresh MLS group for
  each roster version from the other members' fresh KeyPackages; the host only
  validates and relays opaque KeyPackages/Welcomes (`room/e2ee.rs`,
  `VoiceRequest::E2ee*`/`VoiceEvent::E2ee*`).
- Voice Opus frames, screen-audio Opus frames, and encoded VP8 screen/camera
  frames are SFrame-encrypted before RTP packetization and decrypted after
  depacketization, before Opus decode or VP8 keyframe/decoder parsing. The RTP
  relay keeps sequence/timestamp/NACK/TWCC/PLI behavior; for encrypted video it
  skips payload keyframe inspection and lets viewers wait for a keyframe after
  decryption. Old-epoch decryption keys are retained for 10 s; send keys are
  retired immediately on every roster change.
- Each MLS epoch derives a shared 48-bit verification code
  (`XXXX-XXXX-XXXX`) shown in the voice bar; all members of the group see the
  same code and it changes on every rekey. Comparing it out-of-band catches a
  host that injects or replaces a member.
- A server that does not send `e2ee_capabilities` before the SDP offer is
  treated as legacy: the client falls back to hop-by-hop media and shows
  “This server does not support end-to-end encryption.” Mixed encrypted and
  legacy participants in one call are rejected by the server.
- Tests cover 3-member handshake and cross-member SFrame decrypt, removal
  rekeying with immediate send-key retirement and retained in-flight decode,
  single-member encryption, legacy fallback, duplicate roster/key-package
  idempotence, encrypted video frame assembly, and server roster/relay
  validation.

### Known limits

- KeyPackages are authenticated only by the MLS credential carrying the
  server-issued membership UUID; there is no independent account signing key.
  A malicious *active* host that forges the roster can add an identity to the
  group. The shared epoch verification code displayed in the voice bar lets
  users detect this if they compare it out-of-band; without that comparison,
  protection is against a passive host and accidental plaintext, not an
  actively subverting host.
- Measured in-process: SFrame overhead is a constant **17 bytes** per frame
  regardless of payload size — 21.2% at an 80-byte Opus frame (32 kbps/20 ms),
  4.2% at 400 bytes, 1.4% at 1200 bytes; in-process 3→2 member removal rekey
  (MLS KeyPackage/Welcome exchange + key derivation) measured ~71 ms in a debug
  build. Two real WebRTC clients through the server were verified for
  E2EE capabilities, roster, opaque KeyPackage/Welcome relay, and mixed-legacy
  rejection (`http::voice::tests::e2ee_roster_and_opaque_key_material_relay_between_clients`);
  the full crypto handshake was exercised in-process, not yet in two shipped
  client apps over a real network. Live VBR/transition timing and CPU remain to
  be measured.
- Media E2EE covers call audio and screen/camera video frames. Text, files,
  screen source titles, and traffic metadata remain outside its scope.
