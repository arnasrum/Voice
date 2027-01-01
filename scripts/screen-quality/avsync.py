#!/usr/bin/env python3
"""A/V sync flash/clap fixture generator and offset/drift analyzer.

Measurement equation (sign convention: positive = audio later than video):

    offset_ms_i = 1000 * (t_audio_i - t_video_i)
    drift_ms_per_min = 60 * slope(offset_ms_i, t_i)

  t_video_i: presentation time of the first captured frame in event i whose
             mean luma rises through the flash threshold (recording PTS).
  t_audio_i: time of the first audio sample in event i whose envelope rises
             through the click threshold, relative to the recording start.
  t_i:       t_video_i used as the regressor for drift; slope is least squares.

The fixture has a nominal zero offset: full-screen white flashes and aligned
1 kHz audio clicks at frame-aligned event times. Actual OS/window capture adds
its own recorder skew; calibrate the recorder with a wired/reference recording
or a local clap captured by the same pipeline when absolute glass-to-glass
offset is needed.

Live use:
  1. python3 scripts/screen-quality/avsync.py generate --out /tmp/avsync
  2. Play /tmp/avsync/flash.mov full-screen with system audio on the shared
     display while recording screen+system audio (one clock) for the whole clip.
  3. Record a second clip through the app (publisher capture -> server -> viewer
     display) with a camera or external recorder capturing screen + speaker.
  4. python3 scripts/screen-quality/avsync.py analyze --recording rec.mov
  Repeat for 10-30 minutes to measure drift.

Synthetic self-test (does NOT measure the live app):
  python3 scripts/screen-quality/avsync.py self-test \
      --out .scratch/screen-share/baseline/avsync-selftest.json
"""
import argparse
import json
import math
import os
import shutil
import subprocess
import sys
import tempfile
import wave

import numpy as np

SAMPLE_RATE = 48000
CLICK_FREQ = 1000.0
CLICK_AMPLITUDE = 28000
CLICK_SECONDS = 0.030

EQUATION = "offset_ms_i = 1000 * (t_audio_i - t_video_i); drift_ms_per_min = 60 * slope(offset_ms_i vs t_video_i) [t in seconds]"


def event_times(seconds, first, interval):
    events = []
    t = first
    while t + 0.25 < seconds:
        events.append(round(t, 6))
        t += interval
    return events


def click_wave(events, seconds, sample_rate=SAMPLE_RATE, offset_fn=None):
    """Mono int16 click track. offset_fn(t) returns additive delay seconds."""
    n = int(round(seconds * sample_rate))
    samples = np.zeros(n, dtype=np.float64)
    click_len = int(round(CLICK_SECONDS * sample_rate))
    tt = np.arange(click_len) / sample_rate
    click = CLICK_AMPLITUDE * np.sin(2.0 * math.pi * CLICK_FREQ * tt)
    for t in events:
        delay = offset_fn(t) if offset_fn else 0.0
        start = int(round((t + delay) * sample_rate))
        if start < 0:
            continue
        end = min(n, start + click_len)
        if end > start:
            samples[start:end] += click[: end - start]
    return np.clip(samples, -32767, 32767).astype(np.int16)


def write_wav(path, samples, sample_rate=SAMPLE_RATE):
    with wave.open(path, "wb") as wav:
        wav.setnchannels(1)
        wav.setsampwidth(2)
        wav.setframerate(sample_rate)
        wav.writeframes(samples.tobytes())


def flash_yuv(width, height, events, fps, seconds, flash_seconds=0.1):
    """Yield YUV420 frame bytes; full-range-ish BT.601 limited levels."""
    n = int(round(seconds * fps))
    flash_frames = max(2, int(round(flash_seconds * fps)))
    bright = {int(round(t * fps)) + k for t in events for k in range(flash_frames)}
    dark_y = np.full((height, width), 16, dtype=np.uint8)
    bright_y = np.full((height, width), 235, dtype=np.uint8)
    chroma = np.full((height // 2, width // 2), 128, dtype=np.uint8)
    for i in range(n):
        y = bright_y if i in bright else dark_y
        yield y.tobytes() + chroma.tobytes() + chroma.tobytes()


def generate(out_dir, seconds, first, interval, fps, width, height, make_mov=True):
    os.makedirs(out_dir, exist_ok=True)
    events = event_times(seconds, first, interval)
    if not events:
        raise SystemExit("no events fit in the requested duration")
    for t in events:
        frame_pos = t * fps
        if abs(frame_pos - round(frame_pos)) > 1e-6:
            print(
                f"warning: event {t}s is not frame-aligned at {fps} fps; "
                "fixture has a sub-frame nominal offset",
                file=sys.stderr,
            )
    wav_path = os.path.join(out_dir, "flash.wav")
    write_wav(wav_path, click_wave(events, seconds))
    spec = {
        "kind": "avsync-flash-clap-fixture",
        "seconds": seconds,
        "fps": fps,
        "width": width,
        "height": height,
        "sample_rate": SAMPLE_RATE,
        "click_frequency_hz": CLICK_FREQ,
        "click_seconds": CLICK_SECONDS,
        "flash_seconds": max(2, int(round(0.1 * fps))) / fps,
        "events_s": events,
        "nominal_offset_ms": 0.0,
        "files": {"audio": wav_path},
    }
    if make_mov:
        mov_path = os.path.join(out_dir, "flash.mov")
        cmd = [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "rawvideo", "-pix_fmt", "yuv420p",
            "-s", f"{width}x{height}", "-r", str(fps), "-i", "-",
            "-i", wav_path,
            "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency",
            "-crf", "12", "-bf", "0", "-g", str(fps), "-pix_fmt", "yuv420p",
            "-c:a", "pcm_s16le", "-shortest", "-movflags", "+faststart",
            mov_path,
        ]
        proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            for frame in flash_yuv(width, height, events, fps, seconds):
                proc.stdin.write(frame)
        finally:
            proc.stdin.close()
            stderr = proc.stderr.read().decode("utf-8", "replace")
            rc = proc.wait()
        if rc != 0:
            raise SystemExit(f"ffmpeg failed generating flash.mov: {stderr[-400:]}")
        spec["files"]["recording_playback"] = mov_path
    spec_path = os.path.join(out_dir, "flash-events.json")
    with open(spec_path, "w") as f:
        json.dump(spec, f, indent=2, sort_keys=True)
        f.write("\n")
    spec["files"]["events"] = spec_path
    print(json.dumps(spec, indent=2, sort_keys=True))
    return spec


def probe_video(recording):
    proc = subprocess.run(
        [
            "ffprobe", "-v", "error", "-select_streams", "v:0",
            "-show_entries", "stream=r_frame_rate,avg_frame_rate",
            "-of", "json", recording,
        ],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    stream = {}
    if proc.returncode == 0:
        try:
            streams = json.loads(proc.stdout.decode())["streams"]
            stream = streams[0] if streams else {}
        except Exception:
            stream = {}
    proc2 = subprocess.run(
        [
            "ffprobe", "-v", "error", "-select_streams", "v:0",
            "-show_entries", "frame=pts_time", "-of", "csv=p=0", recording,
        ],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    )
    pts = []
    if proc2.returncode == 0:
        for line in proc2.stdout.decode("utf-8", "replace").splitlines():
            line = line.strip().rstrip(",")
            if line:
                try:
                    pts.append(float(line))
                except ValueError:
                    pass
    fps = None
    for key in ("avg_frame_rate", "r_frame_rate"):
        val = stream.get(key)
        if val and "/" in str(val):
            num, den = str(val).split("/")
            if float(den) != 0 and float(num) != 0:
                fps = float(num) / float(den)
                break
    return pts, fps


def video_luma_means(recording, width=None, height=None):
    """Decode video to small grayscale and return (pts_list, mean_luma array)."""
    pts, fps = probe_video(recording)
    if fps is None:
        raise RuntimeError("could not determine video frame rate")
    w, h = 160, 90
    proc = subprocess.run(
        [
            "ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error",
            "-i", recording, "-map", "0:v:0",
            "-vf", f"scale={w}:{h},format=gray",
            "-f", "rawvideo", "-",
        ],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=300,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"ffmpeg video decode failed: {proc.stderr.decode('utf-8','replace')[-300:]}")
    raw = np.frombuffer(proc.stdout, dtype=np.uint8)
    frame_size = w * h
    count = len(raw) // frame_size
    if count == 0:
        raise RuntimeError("no video frames decoded")
    means = raw[: count * frame_size].reshape(count, frame_size).mean(axis=1)
    if len(pts) != count:
        # Fall back to constant frame rate timestamps.
        pts = [i / fps for i in range(count)]
    return pts, means, fps


def detect_video_flashes(pts, means):
    low = float(np.percentile(means, 5))
    high = float(np.max(means))
    if high - low < 20.0:
        raise RuntimeError(f"no flash contrast found (luma {low:.1f}..{high:.1f})")
    enter = low + 0.40 * (high - low)
    leave = low + 0.25 * (high - low)
    events = []
    in_flash = False
    for t, mean in zip(pts, means):
        if not in_flash and mean >= enter:
            events.append(round(float(t), 6))
            in_flash = True
        elif in_flash and mean <= leave:
            in_flash = False
    return events, {"luma_low": round(low, 2), "luma_high": round(high, 2), "enter": round(enter, 2)}


def decode_audio(recording, sample_rate=SAMPLE_RATE):
    proc = subprocess.run(
        [
            "ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error",
            "-i", recording, "-map", "0:a:0", "-ac", "1", "-ar", str(sample_rate),
            "-f", "s16le", "-",
        ],
        stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=300,
    )
    if proc.returncode != 0:
        raise RuntimeError(f"ffmpeg audio decode failed: {proc.stderr.decode('utf-8','replace')[-300:]}")
    return np.frombuffer(proc.stdout, dtype="<i2").astype(np.int16)


def detect_audio_clicks(audio, sample_rate=SAMPLE_RATE, min_gap_s=0.25):
    if len(audio) == 0:
        raise RuntimeError("no audio samples decoded")
    mag = np.abs(audio.astype(np.int32))
    peak = float(np.percentile(mag, 99.99))
    floor = float(np.median(mag))
    if peak < 200.0 or peak - floor < 100.0:
        raise RuntimeError(f"no click signal found (floor {floor:.0f}, peak {peak:.0f})")
    threshold = floor + 0.15 * (peak - floor)
    above = mag > threshold
    rises = np.where(above[1:] & ~above[:-1])[0] + 1
    events = []
    last = -1e18
    min_gap = int(min_gap_s * sample_rate)
    for idx in rises:
        if idx - last >= min_gap:
            # Back-track to where the click leaves the noise floor.
            back_limit = max(0, idx - int(0.005 * sample_rate))
            low_thr = floor + 0.02 * (peak - floor)
            start = idx
            while start > back_limit and mag[start - 1] > low_thr:
                start -= 1
            events.append(round(start / float(sample_rate), 6))
            last = idx
    return events, {"floor": floor, "peak": peak, "threshold": round(threshold, 1)}


def pair_events(video_times, audio_times, max_skew_s=1.0):
    pairs = []
    used_audio = set()
    for vt in video_times:
        best = None
        best_delta = None
        for j, at in enumerate(audio_times):
            if j in used_audio:
                continue
            delta = abs(at - vt)
            if delta <= max_skew_s and (best_delta is None or delta < best_delta):
                best = j
                best_delta = delta
        if best is not None:
            used_audio.add(best)
            pairs.append({"video_time_s": vt, "audio_time_s": audio_times[best]})
    return pairs, [j for j in range(len(audio_times)) if j not in used_audio]


def offset_stats(pairs):
    if not pairs:
        return {"pairs": 0, "error": "no matched flash/click events"}
    t = np.array([p["video_time_s"] for p in pairs], dtype=float)
    offsets_ms = np.array(
        [(p["audio_time_s"] - p["video_time_s"]) * 1000.0 for p in pairs], dtype=float
    )
    result = {
        "pairs": len(pairs),
        "offsets_ms": [round(v, 2) for v in offsets_ms],
        "mean_ms": round(float(offsets_ms.mean()), 2),
        "median_ms": round(float(np.median(offsets_ms)), 2),
        "p50_ms": round(float(np.median(offsets_ms)), 2),
        "p95_ms": round(float(np.percentile(offsets_ms, 95)), 2),
        "min_ms": round(float(offsets_ms.min()), 2),
        "max_ms": round(float(offsets_ms.max()), 2),
        "std_ms": round(float(offsets_ms.std()), 2),
        "first_ms": round(float(offsets_ms[0]), 2),
        "last_ms": round(float(offsets_ms[-1]), 2),
        "first_vs_last_change_ms": round(float(offsets_ms[-1] - offsets_ms[0]), 2),
    }
    if len(pairs) >= 2 and t.max() > t.min():
        slope, intercept = np.polyfit(t, offsets_ms, 1)
        residual = offsets_ms - (slope * t + intercept)
        result["drift_ms_per_min"] = round(float(slope) * 60.0, 2)
        result["regression_intercept_ms"] = round(float(intercept), 2)
        result["residual_std_ms"] = round(float(residual.std()), 2)
        result["span_s"] = round(float(t.max() - t.min()), 3)
    else:
        result["drift_ms_per_min"] = None
    return result


def analyze(recording=None, video=None, audio=None):
    if recording is None and (video is None or audio is None):
        raise SystemExit("provide --recording or both --video and --audio")
    video_input = video or recording
    audio_input = audio or recording
    pts, means, fps = video_luma_means(video_input)
    video_events, video_meta = detect_video_flashes(pts, means)
    samples = decode_audio(audio_input)
    audio_events, audio_meta = detect_audio_clicks(samples)
    pairs, unmatched_audio = pair_events(video_events, audio_events)
    stats = offset_stats(pairs)
    report = {
        "equation": EQUATION,
        "sign_convention": "positive offset means audio is later than video",
        "video_fps": round(fps, 3) if fps else None,
        "video_frames": len(pts),
        "video_events_s": video_events,
        "audio_events_s": audio_events,
        "unmatched_audio_events": len(unmatched_audio),
        "detector": {"video": video_meta, "audio": audio_meta},
        "pairs": pairs,
        "offset": stats,
    }
    return report


def make_small_test_capture(tmpdir, fps=30, seconds=12.0):
    """Synthetic low-res video + click track with known offset and drift."""
    events = [1.0, 3.0, 5.0, 7.0, 9.0, 11.0]
    offset0_s = 0.100
    drift_rate = 0.010  # 0.010 s per second = 600 ms/min
    t0 = events[0]
    audio_events_offset = lambda t: offset0_s + drift_rate * (t - t0)
    wav_path = os.path.join(tmpdir, "capture.wav")
    write_wav(wav_path, click_wave(events, seconds, offset_fn=audio_events_offset))
    y4m_path = os.path.join(tmpdir, "capture.y4m")
    width, height = 320, 180
    with open(y4m_path, "wb") as f:
        f.write(f"YUV4MPEG2 W{width} H{height} F{fps}:1 Ip A1:1 C420jpeg\n".encode("ascii"))
        for frame in flash_yuv(width, height, events, fps, seconds):
            f.write(b"FRAME\n")
            f.write(frame)
    return y4m_path, wav_path, events, offset0_s, drift_rate


def self_test(out_path=None):
    tmpdir = tempfile.mkdtemp(prefix="sq-avsync-")
    try:
        video, audio, events, offset0_s, drift_rate = make_small_test_capture(tmpdir)
        separate = analyze(video=video, audio=audio)
        # Also exercise the single-file decode path via a PCM-in-MOV mux.
        mov = os.path.join(tmpdir, "capture.mov")
        cmd = [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-i", video, "-i", audio,
            "-c:v", "libx264", "-preset", "ultrafast", "-crf", "12", "-bf", "0",
            "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le", "-shortest", mov,
        ]
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        combined = analyze(recording=mov) if proc.returncode == 0 else {"error": proc.stderr.decode("utf-8", "replace")[-300:]}

        expected_offsets = [
            (offset0_s + drift_rate * (t - events[0])) * 1000.0 for t in events
        ]
        expected_drift_ms_per_min = drift_rate * 60000.0
        checks = []
        for name, result, expected_median in (
            ("separate", separate, float(np.median(expected_offsets))),
            ("combined_mov", combined, float(np.median(expected_offsets))),
        ):
            if "error" in result:
                checks.append({"check": f"{name}:analyzed", "pass": False, "detail": result["error"]})
                continue
            stats = result["offset"]
            checks.append({
                "check": f"{name}:pairs==6",
                "pass": stats.get("pairs") == len(events),
                "detail": stats.get("pairs"),
            })
            checks.append({
                "check": f"{name}:median_offset~{expected_median:.1f}ms",
                "pass": abs(stats.get("median_ms", 1e9) - expected_median) <= 35.0,
                "detail": stats.get("median_ms"),
            })
            checks.append({
                "check": f"{name}:drift~{expected_drift_ms_per_min:.0f}ms/min",
                "pass": stats.get("drift_ms_per_min") is not None
                and abs(stats["drift_ms_per_min"] - expected_drift_ms_per_min) <= 120.0,
                "detail": stats.get("drift_ms_per_min"),
            })
        report = {
            "kind": "avsync-analyzer-self-test",
            "note": "SYNTHETIC analyzer verification only; no live OS capture or app pipeline was measured.",
            "equation": EQUATION,
            "expected": {
                "events_s": events,
                "offsets_ms": [round(v, 2) for v in expected_offsets],
                "median_offset_ms": round(float(np.median(expected_offsets)), 2),
                "drift_ms_per_min": expected_drift_ms_per_min,
            },
            "separate": separate,
            "combined_mov": combined,
            "checks": checks,
            "pass": all(c["pass"] for c in checks),
        }
        if out_path:
            os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
            with open(out_path, "w") as f:
                json.dump(report, f, indent=2, sort_keys=True)
                f.write("\n")
        print(json.dumps({
            "pass": report["pass"],
            "checks": checks,
            "separate_offset": separate.get("offset"),
            "combined_offset": combined.get("offset"),
        }, indent=2, sort_keys=True))
        return 0 if report["pass"] else 1
    finally:
        shutil.rmtree(tmpdir, ignore_errors=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    gen = sub.add_parser("generate", help="write flash.mov/flash.wav fixture")
    gen.add_argument("--out", default="/tmp/avsync")
    gen.add_argument("--seconds", type=float, default=30.0)
    gen.add_argument("--first", type=float, default=2.0)
    gen.add_argument("--interval", type=float, default=5.0)
    gen.add_argument("--fps", type=int, default=30)
    gen.add_argument("--width", type=int, default=1920)
    gen.add_argument("--height", type=int, default=1080)
    gen.add_argument("--no-mov", action="store_true")

    ana = sub.add_parser("analyze", help="analyze a recording with flash/click events")
    ana.add_argument("--recording")
    ana.add_argument("--video")
    ana.add_argument("--audio")
    ana.add_argument("--out")

    st = sub.add_parser("self-test", help="synthetic analyzer verification")
    st.add_argument("--out")

    args = parser.parse_args()
    if args.command == "generate":
        generate(args.out, args.seconds, args.first, args.interval, args.fps, args.width, args.height, make_mov=not args.no_mov)
    elif args.command == "analyze":
        report = analyze(recording=args.recording, video=args.video, audio=args.audio)
        text = json.dumps(report, indent=2, sort_keys=True) + "\n"
        if args.out:
            os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
            with open(args.out, "w") as f:
                f.write(text)
        print(text, end="")
    elif args.command == "self-test":
        sys.exit(self_test(args.out))


if __name__ == "__main__":
    main()
