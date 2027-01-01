# 11: Preserve audio/video timing on screen and camera streams

Status: ready-for-agent
Blocked by: none
Spec: [Screen sharing](../spec.md)

**What to build:** The relay rewrites audio and screen-video RTP timestamps
independently per viewer leg and the viewer presents video and audio without a
shared clock, so screen audio/video offset is neither preserved nor verified.
Add a shared per-publisher mapping (for example translate the publisher's RTCP
Sender Report clock into each recipient leg) and align viewer playback so that
video frames and the matching system-audio sample stay together.

- [ ] The server anchors a publisher's audio and video outgoing timelines to a
  common source clock instead of independent per-track origins, while preserving
  existing per-viewer sequence/timestamp continuity and source replacement.
- [ ] The viewer schedules audio and video against the same clock (RTCP Sender
  Report NTP/RTP mapping or an equivalent explicit offset) and applies a bounded
  correction without resets on clean links.
- [ ] Measure offset under clean, lossy, and jittery links and over a 10-minute
  run; record results in [12](12-screen-quality-measurement.md).
- [ ] No audio latency or interruption when video is paused or recovering.

## Notes

- Research evidence and the current independent anchoring are in
  `../streaming-research/video.md` sections 4 and 6 and
  `../streaming-research/webcam.md` section 2.5.
- The relay's existing auto-generated RTCP Sender Reports are reusable transport,
  but they only pair server wallclock with each track's own anchored timestamp;
  they do not by themselves prove lip sync.
- Webcam ticket [06](../../webcam/issues/06-camera-av-sync.md) shares this work.
