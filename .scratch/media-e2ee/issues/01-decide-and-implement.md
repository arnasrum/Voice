# 01: Decide the media threat model and implement E2EE if adopted

Status: ready-for-human
Blocked by: none
Spec: [Media end-to-end encryption](../spec.md)

**Question:** Does a Voice host get to read call audio and screen video, or must
calls be end-to-end encrypted (MLS + SFrame) with the host forwarding opaque
frames?

- [x] Product owner records the decision in the spec (2027-01-01: encrypted
  calls; host is untrusted for media content).
- [x] If E2EE adopted: implemented MLS group + SFrame frame encryption for voice,
  screen audio, and screen/camera video frames; relay/NACK/TWCC/PLI behavior
  preserved and encrypted video keyframes handled after client decryption;
  rekeying and legacy-server fallback covered by tests. See the spec's
  Implementation section for scope and the active-host limitation.
- [ ] Measure overhead and transition behavior on two real clients through a
  self-hosted server (not run in this environment); UX for key loss is currently
  “do not send/accept media until the new epoch is ready”, with a visible
  encryption error when a fallback occurs.

## Comments

- **2027-01-01:** Implemented in `crates/client/src/voice/e2ee.rs`,
  `crates/client/src/voice/{voice,screen/publish,screen/media,camera/publish,camera/media}.rs`,
  `crates/server/src/http/voice/{room/e2ee,voice}.rs` and protocol E2EE
  messages. Client tests: 4 E2EE handshake/media tests, encrypted video-frame
  test; server tests: roster/mixed-member/relay test. Verified `cargo test
  -p voice-client --offline` (464 passed) and `cargo test -p voice-server
  --offline` (122 passed). Two-client live verification and SFrame overhead
  measurement remain open.

## Notes

- Research evidence: `../streaming-research/voice.md` gap 1 and
  `../streaming-research/video.md` findings 6.
- Rust building blocks: `openmls`, `sframe`, `davey`; RFC 9420 / RFC 9605.
- Security-critical, multi-week scope; blocked on the product decision above.
