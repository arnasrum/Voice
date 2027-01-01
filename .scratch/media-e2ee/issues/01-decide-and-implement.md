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
  self-hosted server. Partially done: constant 17-byte SFrame overhead/frame (21.2% at
  80-byte 32 kbps/20 ms, 4.2% at 400 B, 1.4% at 1200 B); in-process removal
  rekey ~71 ms (debug); two real WebRTC clients through the server relay
  E2EE capabilities/roster/opaque KeyPackage/Welcome and reject a mixed legacy
  participant (`e2ee_roster_and_opaque_key_material_relay_between_clients`,
  run against PostgreSQL). Remaining: two shipped client apps over a real
  network, live VBR/epoch timing and CPU, and full crypto handshake through the
  server. UX for key loss is currently “do not send/accept media until the new
  epoch is ready”, with a visible encryption error when a fallback occurs.

## Comments

- **2027-01-01 — third pass:** Added an MLS-epoch verification code
  (`E2eeView.verification`, 48-bit `XXXX-XXXX-XXXX`) displayed in the voice bar
  and derived identically for every group member; tests assert all 3 members
  share the code and that rekeying changes it. This gives users an
  out-of-band way to detect a host injecting/replacing a roster member; the
  default still requires the comparison to be done.
- **2027-01-01 — second pass:** Added SFrame overhead and removal-rekey tests
  in `voice/e2ee.rs` (7 E2EE client tests pass, including duplicate
  roster/key-package idempotence): overhead 17 B/frame (21.2% at 80 B);
  in-process removal rekey ~70 ms debug. Added and ran a real-server
  two-client WebSocket/WebRTC test (`DATABASE_URL` PostgreSQL): E2EE capability
  negotiation, matching rosters, opaque KeyPackage/Welcome relay, and legacy
  rejection. `cargo test -p voice-server --offline http::voice::tests` with
  `DATABASE_URL` passed 6 (1 ignored); full suites re-run at the end.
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
