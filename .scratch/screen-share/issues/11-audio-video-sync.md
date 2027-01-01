# 11: Preserve audio/video timing on screen and camera streams

Status: ready-for-human
Blocked by: none
Spec: [Screen sharing](../spec.md)

**What to build:** The relay rewrites audio and screen-video RTP timestamps
independently per viewer leg and the viewer presents video and audio without a
shared clock, so screen audio/video offset is neither preserved nor verified.
Add a shared per-publisher mapping (for example translate the publisher's RTCP
Sender Report clock into each recipient leg) and align viewer playback so that
video frames and the matching system-audio sample stay together.

- [x] Shared clock: kept the relay's per-viewer timeline continuity and used
  each forwarded stream's RTCP Sender Report to map both audio and video RTP
  timestamps to the common server NTP clock (no independent-origin assumption).
- [x] The viewer (`crates/client/src/voice/sync.rs`) schedules video frames from
  the video Sender Report against the audio arrival offset (minimum filter,
  5 s window) plus the live audio jitter-buffer target delay and 20 ms output
  cushion, clamped to 0–500 ms with no reset of the audio path.
- [ ] Measure live glass-to-glass offset under clean/lossy/jittery links and a
  10-minute drift run. Completed: 10-minute local OS playback/capture baseline
  (ffplay/CoreAudio → ScreenCaptureKit PTS): 60/60 pulses, mean 45.99 ms,
  p95 52.28 ms, drift 0.15 ms/min, first→last 10.64 ms; recorded in ticket 12
  and `baseline/avsync-live-macos.{json,md}`. A deterministic 10-minute
  simulation of `MediaSync` (30,000 ticks, 100 ppm skew, 50 ms transport plus
  occasional 40 ms late audio) held mean 79.45 ms vs 80 ms expected, worst
  79.53 ms. Still open: the same 10-minute offset/drift through the app
  publisher→server→viewer path under clean/lossy/jittery network links,
  jitter-buffer/RTCP scheduling, and hardware glass-to-glass.
- [x] Audio pacing is untouched: sync delays only video presentation; video
  pause/recovery never blocks or flushes the audio jitter buffer.

## Comments

- **2027-01-01:** Implemented client-side scheduling and unit tests in
  `voice/sync.rs` (6 tests: SR clock rates, noisy-arrival min filter, jitter
  buffer delay, fallback source, unknown mapping, clamp). Wired through
  `voice.rs` receiver RTCP SR parsing, audio playback target-delay publication,
  and screen/camera viewer loops. Camera ticket 06 uses the same clock. Live
  measurement remains open.
- **2027-01-01 — live 10-minute OS-capture baseline completed.** Reran after
  reopening the display with temporary output unmute: 600 s, 60/60 pulses,
  mean 45.99 ms (audio−video), p50 44.91 ms, p95 52.28 ms, min 34.56 ms,
  max 52.39 ms, std 5.57 ms, drift 0.15 ms/min, first→last 10.64 ms; visual
  luma 0.04→238.333 and audio −1.3 dBFS verified. Baseline:
  `.scratch/screen-share/baseline/avsync-live-macos.{json,md}`. This covers
  the local OS playback/capture pipeline only; app-relay/network lossy/jittery
  links and hardware glass-to-glass remain open.
- **2027-01-01 — macOS OS-capture harness + failed 10-min attempt (screen-quality agent).** Added `scripts/screen-quality/avsync_macos.swift` (ScreenCaptureKit display + system-audio capture using CMSampleBuffer PTS, sampled luma, displayTime attachment, mono audio + per-buffer PTS) and `scripts/screen-quality/live_avsync.py` (generated H.264/AAC or PCM flash/click clip, `ffplay -fs`, SCK capture at 60 fps, avsync.py analysis, JSON/Markdown output). Short live prototype runs (15–30 s, main display, fullscreen stimulus) verified visual flash luma 0.04→238.33 and non-silent audio (−1.3 dBFS): 5/5 pulses, ~46–58 ms audio-minus-video offset depending on run, <0.1 ms within-run spread at 60 fps capture. This is the local OS playback/capture pipeline only, not app relay/network/lossy-link measurement. The 10-minute live run failed at 108 s when the host entered Clamshell Sleep (display off; SCK reported “Failed to find any displays or windows to capture”) and no raw artifact survived; the 10–30 min live baseline is still open (ticket 12). The existing clean/lossy/jittery live client/network checkbox remains open.

## Notes

- Research evidence and the current independent anchoring are in
  `../streaming-research/video.md` sections 4 and 6 and
  `../streaming-research/webcam.md` section 2.5.
- The relay's existing auto-generated RTCP Sender Reports are reusable transport,
  but they only pair server wallclock with each track's own anchored timestamp;
  they do not by themselves prove lip sync.
- Webcam ticket [06](../../webcam/issues/06-camera-av-sync.md) shares this work.
