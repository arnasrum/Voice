# 06: Camera audio-video sync

Status: ready-for-agent
Blocked by: 01, 05
Spec: [Webcam video](../spec.md)

**What to build:** Lip sync between a member's camera video and their voice
audio. The relay currently rewrites audio and video RTP timestamps
independently and the viewer does not align the streams.

- [ ] Preserve a shared capture-time timeline between each publisher's voice
  audio and camera video across relay legs (RTCP Sender Report mapping or
  equivalent explicit offset).
- [ ] Viewer schedules camera frames against the audio playback clock and keeps
  bounded offset under jitter/loss without resetting audio.
- [ ] Measure glass-to-glass offset and drift over 10+ minutes and under
  0–200 ms jitter / 0–5% loss; record results in webcam ticket
  [07](07-camera-release-verification.md).
- [ ] Share the implementation with screen-share ticket
  [11](../../screen-share/issues/11-audio-video-sync.md); do not build two
  timing mechanisms.

## Notes

- Current per-stream timestamp anchoring and RTCP SR behavior are documented in
  `../streaming-research/webcam.md` section 2.5.
