# 01: Decide the media threat model and implement E2EE if adopted

Status: needs-info
Blocked by: none
Spec: [Media end-to-end encryption](../spec.md)

**Question:** Does a Voice host get to read call audio and screen video, or must
calls be end-to-end encrypted (MLS + SFrame) with the host forwarding opaque
frames?

- [ ] Product owner records the decision in the spec.
- [ ] If host-trusted: document the hop-by-hop model in user-facing docs and
  ticketing; do not implement E2EE.
- [ ] If E2EE adopted: implement voice MLS group + SFrame frame encryption first,
  preserving relay/NACK/TWCC/drop behavior; then screen audio/video with
  keyframe metadata for opaque forwarding; add transition/key-loss UX and tests.
- [ ] Measure overhead and transition behavior; do not claim E2EE until verified
  end to end on two real clients through a self-hosted server.

## Notes

- Research evidence: `../streaming-research/voice.md` gap 1 and
  `../streaming-research/video.md` findings 6.
- Rust building blocks: `openmls`, `sframe`, `davey`; RFC 9420 / RFC 9605.
- Security-critical, multi-week scope; blocked on the product decision above.
