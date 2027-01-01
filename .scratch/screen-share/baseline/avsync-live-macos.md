# Live macOS ScreenCaptureKit A/V sync baseline

- Generated: 2027-01-01T21:35:49+00:00
- Host: macOS 27.3.1; Darwin 27.3.0 arm64; Apple M5; Apple Swift version 6.4.4 (swiftlang-6.4.4.3.6 clang-2100.5.3.3); ffmpeg version 9.1 Copyright (c) 2000-2026 the FFmpeg developers
- Display: Chipset Model: Apple M5; Display Type: Built-in Liquid Retina XDR Display; Resolution: 3024 x 1964 Retina; Main Display: Yes; SCK capture 1512x982 points at 60 fps, 18329 complete frames / 604.16 s
- System volume: output volume:60, input volume:50, alert volume:100, output muted:false
- Scope: Live local OS playback (ffplay/CoreAudio) through ScreenCaptureKit display frame PTS + system-audio sample PTS on the main display; NOT the app publisher/relay/viewer path, NOT network impairment, NOT glass-to-glass hardware.

## Stimulus and capture

- Clip: 756x490 @ 30 fps, 600.0 s, libx264 (preset ultrafast, tune zerolatency, crf 12, bf 0, gop=fps) + aac 192k 48kHz mono; 60 events at 5.000..595.000 s every 10.0 s, 100 ms full-frame white flash aligned with 30 ms 1000 Hz click.
- Playback: `ffplay -fs -autoexit -hide_banner -loglevel error -nostats /var/folders/3s/rwj0dr_j4g170wh3xk4yr85r0000gn/T/sq-live-avsync-9c81y02k/stimulus.mp4` (wall 600.631 s, rc 0).
- Capture: `/var/folders/3s/rwj0dr_j4g170wh3xk4yr85r0000gn/T/sq-live-avsync-9c81y02k/avsync_macos --duration 630 --fps 60 --out /var/folders/3s/rwj0dr_j4g170wh3xk4yr85r0000gn/T/sq-live-avsync-9c81y02k/capture` (elapsed 604.161 s, stopped `signal`, rc 0).
- Audio: float=true bits=32 channels=2 nonInterleaved=true rate=48000.0 flags=41; 30207 buffers / 28998720 samples; raw peak 0.8608 (-1.3 dBFS); max audio PTS jump error 0.0000 ms; SCK displayTime attachment vs PTS max diff 0.0 ms.

## Result (offset = audio - video)

| metric | value |
|---|---:|
| matched pulses | 60 / 60 expected |
| mean offset | 45.99 ms |
| p50 (median) | 44.91 ms |
| p95 | 52.28 ms |
| min | 34.56 ms |
| max | 52.39 ms |
| std | 5.57 ms |
| drift slope | 0.15 ms/min |
| residual std | 5.55 ms |
| first -> last | 34.56 -> 45.21 ms (10.64 ms over 589.987 s) |

## Verification

- Visual flash captured: True (luma 0.04..238.333; detector {'luma_low': 0.05, 'luma_high': 238.33, 'enter': 95.36}); 60 visual pulses.
- Audio non-silent: True (detector {'floor': 0.0, 'peak': 27950.0, 'threshold': 4192.5}); 61 audio pulses, 1 unmatched.

## Per-pulse offsets

| video_rel_s | audio_rel_s | offset_ms |
|---:|---:|---:|
| 6.967 | 7.001 | 34.56 |
| 16.967 | 17.001 | 34.59 |
| 26.966 | 27.001 | 34.65 |
| 36.966 | 37.001 | 34.65 |
| 46.966 | 47.001 | 34.71 |
| 56.966 | 57.001 | 34.74 |
| 66.966 | 67.001 | 34.79 |
| 76.966 | 77.001 | 34.82 |
| 86.949 | 87.001 | 51.53 |
| 96.949 | 97.001 | 51.57 |
| 106.949 | 107.001 | 51.59 |
| 116.949 | 117.001 | 51.63 |
| 126.949 | 127.001 | 51.67 |
| 136.949 | 137.001 | 51.73 |
| 146.949 | 147.001 | 51.76 |
| 156.949 | 157.001 | 51.80 |
| 166.949 | 167.000 | 51.84 |
| 176.949 | 177.000 | 51.88 |
| 186.948 | 187.000 | 51.91 |
| 196.948 | 197.000 | 51.95 |
| 206.948 | 207.000 | 51.99 |
| 216.948 | 217.000 | 52.03 |
| 226.948 | 227.000 | 52.07 |
| 236.948 | 237.000 | 52.12 |
| 246.948 | 247.000 | 52.16 |
| 256.948 | 257.000 | 52.20 |
| 266.956 | 267.000 | 43.91 |
| 276.948 | 277.000 | 52.28 |
| 286.948 | 287.000 | 52.32 |
| 296.948 | 297.000 | 52.36 |
| 306.948 | 307.000 | 52.39 |
| 316.956 | 317.000 | 44.10 |
| 326.956 | 327.000 | 44.14 |
| 336.956 | 337.000 | 44.18 |
| 346.956 | 347.000 | 44.22 |
| 356.955 | 357.000 | 44.26 |
| 366.955 | 367.000 | 44.29 |
| 376.955 | 377.000 | 44.33 |
| 386.955 | 387.000 | 44.37 |
| 396.955 | 397.000 | 44.41 |
| 406.955 | 406.999 | 44.45 |
| 416.955 | 416.999 | 44.49 |
| 426.955 | 426.999 | 44.53 |
| 436.955 | 436.999 | 44.59 |
| 446.955 | 446.999 | 44.62 |
| 456.955 | 456.999 | 44.66 |
| 466.955 | 466.999 | 44.70 |
| 476.954 | 476.999 | 44.74 |
| 486.954 | 486.999 | 44.78 |
| 496.954 | 496.999 | 44.82 |
| 506.954 | 506.999 | 44.86 |
| 516.954 | 516.999 | 44.90 |
| 526.954 | 526.999 | 44.93 |
| 536.954 | 536.999 | 44.97 |
| 546.954 | 546.999 | 45.01 |
| 556.954 | 556.999 | 45.05 |
| 566.954 | 566.999 | 45.09 |
| 576.954 | 576.999 | 45.13 |
| 586.954 | 586.999 | 45.17 |
| 596.954 | 596.999 | 45.21 |

## Method

- Generated `scripts/screen-quality/avsync.py` flash/click frames and WAV, encoded to H.264/AAC MP4; played fullscreen with `ffplay -fs -autoexit` on the main display while `scripts/screen-quality/avsync_macos.swift` captured the display + system audio via ScreenCaptureKit.
- Screen capture recorded every complete frame's CMSampleBuffer presentation timestamp (PTS) and sampled mean BGRA luma; audio capture recorded mono float32 samples with each buffer's CMSampleBuffer PTS.
- Visual pulse time = first frame crossing `low + 0.4*(high-low)` luma; audio pulse time = first sample above 15% of click peak (2% backtrack) mapped to its audio buffer PTS. Per-pulse offset = 1000*(t_audio - t_video); drift = 60*least-squares slope of offset vs video time; p50/p95/mean/min/max/std over all matched pulses.

## Limitations

- OS playback/capture pipeline only: includes ffplay/SDL decode and audio playout buffering, CoreAudio system-audio loopback, and ScreenCaptureKit display/audio sample timestamps; excludes display scanout, speaker-to-microphone, external-camera glass-to-glass latency, and any app relay/network.
- Single-host clean local playback: no clean/lossy/jittery network links, packet loss, jitter buffer, RTCP sender-report alignment, or viewer scheduling (ticket 11 live network measurement remains open).
- Nominal zero is the encoded clip's flash/click alignment; AAC encoder priming/edit-list and player sync behavior are part of the measured constant offset, not a calibrated physical zero.
- Visual onset resolution is bounded by the 30 fps capture frame PTS (33.3 ms frame spacing) and screen-capture frame delivery; audio onset uses the first sample above 15% of click peak with 2% backtrack, then CMSampleBuffer PTS.
- Concurrent GUI overlays/notifications or other system audio can add outliers or false pulses; the run assumes an otherwise quiet main display and audio mix (verification reports unmatched events and luma range).
- Drift is a least-squares slope over per-pulse offsets across the run; it assumes approximately linear drift and does not model step changes.
- Run-to-run absolute offset includes the phase of 30 fps video frame presentation against the 60 Hz display refresh relative to audio playback (up to one refresh interval, ~16.7 ms); within-run dispersion and drift use the captured frame PTS.

## Reproduce

- Compile: `swiftc -O -swift-version 5 -framework ScreenCaptureKit -framework CoreMedia -framework CoreVideo -framework CoreGraphics -framework AudioToolbox /Users/arnasrum/coding/voice/scripts/screen-quality/avsync_macos.swift -o /var/folders/3s/rwj0dr_j4g170wh3xk4yr85r0000gn/T/sq-live-avsync-9c81y02k/avsync_macos`
- Stimulus encode: `ffmpeg -hide_banner -loglevel error -y -f rawvideo -pix_fmt yuv420p -s 756x490 -r 30 -i - -i /var/folders/3s/rwj0dr_j4g170wh3xk4yr85r0000gn/T/sq-live-avsync-9c81y02k/stimulus.wav -c:v libx264 -preset ultrafast -tune zerolatency -crf 12 -bf 0 -g 30 -pix_fmt yuv420p -c:a aac -b:a 192k -ar 48000 -ac 1 -shortest -movflags +faststart /var/folders/3s/rwj0dr_j4g170wh3xk4yr85r0000gn/T/sq-live-avsync-9c81y02k/stimulus.mp4`
- Capture: `/var/folders/3s/rwj0dr_j4g170wh3xk4yr85r0000gn/T/sq-live-avsync-9c81y02k/avsync_macos --duration 630 --fps 60 --out /var/folders/3s/rwj0dr_j4g170wh3xk4yr85r0000gn/T/sq-live-avsync-9c81y02k/capture`
- Playback: `ffplay -fs -autoexit -hide_banner -loglevel error -nostats /var/folders/3s/rwj0dr_j4g170wh3xk4yr85r0000gn/T/sq-live-avsync-9c81y02k/stimulus.mp4`
- Full rerun: `/Applications/Xcode.app/Contents/Developer/usr/bin/python3 scripts/screen-quality/live_avsync.py --duration 600 --first 5 --interval 10 --fps 30 --capture-fps 60 --out .scratch/screen-share/baseline/avsync-live-macos.json --md .scratch/screen-share/baseline/avsync-live-macos.md`
- Raw frames/audio are temporary and deleted after analysis unless `--keep-raw` or `--workdir` is given.
