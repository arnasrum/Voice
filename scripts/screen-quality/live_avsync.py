#!/usr/bin/env python3
"""Repeatable live macOS OS-capture A/V sync measurement.

Pipeline: generated H.264/AAC flash+click clip -> ffplay fullscreen on the main
display -> ScreenCaptureKit display + system-audio capture (sample-buffer
presentation timestamps) -> per-pulse offset/drift analysis reusing avsync.py.

Measures the local OS playback/capture pipeline only (no app relay, network
impairment, or glass-to-glass hardware calibration).

Example (10-minute baseline):
  python3 scripts/screen-quality/live_avsync.py --duration 600 \
      --out .scratch/screen-share/baseline/avsync-live-macos.json \
      --md .scratch/screen-share/baseline/avsync-live-macos.md
"""
import argparse
import bisect
import datetime
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time

import numpy as np

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
if SCRIPT_DIR not in sys.path:
    sys.path.insert(0, SCRIPT_DIR)
import avsync  # noqa: E402

SWIFT_SOURCE = os.path.join(SCRIPT_DIR, "avsync_macos.swift")


def run_text(cmd, timeout=15):
    try:
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=timeout)
        return proc.stdout.strip() if proc.returncode == 0 else ""
    except Exception:
        return ""


def environment_info():
    display_parts = []
    profiler = run_text(["system_profiler", "SPDisplaysDataType"])
    for line in profiler.splitlines():
        s = line.strip()
        if s.startswith(("Chipset Model:", "Resolution:", "Main Display:", "Display Type:")):
            display_parts.append(s)
    display = "; ".join(display_parts)
    swift_version = run_text(["swiftc", "--version"])
    ffmpeg_version = run_text(["ffmpeg", "-version"])
    return {
        "os": run_text(["sw_vers", "-productName"]) + " " + run_text(["sw_vers", "-productVersion"]),
        "kernel": run_text(["uname", "-srm"]),
        "cpu": run_text(["sysctl", "-n", "machdep.cpu.brand_string"]),
        "swift": swift_version.splitlines()[0] if swift_version else "",
        "ffmpeg": ffmpeg_version.splitlines()[0] if ffmpeg_version else "",
        "system_volume": run_text(["osascript", "-e", "get volume settings"]),
        "display_profiler": display,
    }


def compile_capture(workdir):
    binary = os.path.join(workdir, "avsync_macos")
    cmd = [
        "swiftc", "-O", "-swift-version", "5",
        "-framework", "ScreenCaptureKit", "-framework", "CoreMedia",
        "-framework", "CoreVideo", "-framework", "CoreGraphics",
        "-framework", "AudioToolbox",
        SWIFT_SOURCE, "-o", binary,
    ]
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    if proc.returncode != 0:
        raise RuntimeError("swiftc failed:\n" + proc.stderr[-1500:])
    return binary, cmd


def generate_stimulus(workdir, seconds, first, interval, fps, width, height, audio_codec):
    events = avsync.event_times(seconds, first, interval)
    if not events:
        raise RuntimeError("no stimulus events fit in requested duration")
    for t in events:
        if abs(t * fps - round(t * fps)) > 1e-6:
            print(f"warning: event {t}s is not frame-aligned at {fps} fps", file=sys.stderr)
    wav_path = os.path.join(workdir, "stimulus.wav")
    avsync.write_wav(wav_path, avsync.click_wave(events, seconds))
    clip_path = os.path.join(workdir, "stimulus.mp4")
    if audio_codec == "aac":
        acodec = ["-c:a", "aac", "-b:a", "192k", "-ar", str(avsync.SAMPLE_RATE), "-ac", "1"]
    else:
        acodec = ["-c:a", "pcm_s16le", "-ar", str(avsync.SAMPLE_RATE), "-ac", "1"]
    cmd = [
        "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
        "-f", "rawvideo", "-pix_fmt", "yuv420p",
        "-s", f"{width}x{height}", "-r", str(fps), "-i", "-",
        "-i", wav_path,
        "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency",
        "-crf", "12", "-bf", "0", "-g", str(fps), "-pix_fmt", "yuv420p",
    ] + acodec + ["-shortest", "-movflags", "+faststart", clip_path]
    started = time.time()
    proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stderr=subprocess.PIPE)
    try:
        for frame in avsync.flash_yuv(width, height, events, fps, seconds):
            proc.stdin.write(frame)
    except BrokenPipeError:
        pass
    finally:
        try:
            proc.stdin.close()
        except Exception:
            pass
        stderr = proc.stderr.read().decode("utf-8", "replace")
        rc = proc.wait()
    if rc != 0:
        raise RuntimeError("ffmpeg stimulus encode failed: " + stderr[-800:])
    encode_wall = time.time() - started
    meta = {
        "kind": "avsync-live-stimulus",
        "clip_path": clip_path,
        "seconds": seconds,
        "fps": fps,
        "width": width,
        "height": height,
        "video_codec": "libx264 (preset ultrafast, tune zerolatency, crf 12, bf 0, gop=fps)",
        "audio_codec": "aac 192k 48kHz mono" if audio_codec == "aac" else "pcm_s16le 48kHz mono",
        "sample_rate": avsync.SAMPLE_RATE,
        "click_frequency_hz": avsync.CLICK_FREQ,
        "click_seconds": avsync.CLICK_SECONDS,
        "click_amplitude": avsync.CLICK_AMPLITUDE,
        "flash_seconds": max(2, int(round(0.1 * fps))) / fps,
        "events_s": events,
        "event_interval_s": interval,
        "first_event_s": first,
        "nominal_offset_ms": 0.0,
        "encode_wall_s": round(encode_wall, 2),
        "ffmpeg_command": cmd,
        "clip_bytes": os.path.getsize(clip_path),
    }
    return meta


def wait_for_text(path, needle, timeout, proc):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if os.path.exists(path):
            try:
                with open(path) as f:
                    text = f.read()
                if needle in text:
                    return True
            except OSError:
                pass
        if proc.poll() is not None:
            return False
        time.sleep(0.05)
    return False


def run_playback_and_capture(binary, workdir, clip_path, capture_fps, clip_seconds, settle_s=1.5, tail_s=2.0):
    prefix = os.path.join(workdir, "capture")
    cap_stdout = os.path.join(workdir, "capture.stdout.log")
    cap_stderr = os.path.join(workdir, "capture.stderr.log")
    play_stdout = os.path.join(workdir, "ffplay.stdout.log")
    play_stderr = os.path.join(workdir, "ffplay.stderr.log")
    capture_cmd = [
        binary, "--duration", str(int(clip_seconds + 30)), "--fps", str(int(capture_fps)), "--out", prefix,
    ]
    player_cmd = ["ffplay", "-fs", "-autoexit", "-hide_banner", "-loglevel", "error", "-nostats", clip_path]

    capture = None
    player = None
    cap_out_file = open(cap_stdout, "w")
    cap_err_file = open(cap_stderr, "w")
    try:
        capture = subprocess.Popen(capture_cmd, stdout=cap_out_file, stderr=cap_err_file)
        if not wait_for_text(cap_stdout, "CAPTURING", 15.0, capture):
            cap_out_file.flush()
            cap_err_file.flush()
            out = open(cap_stdout).read()
            err = open(cap_stderr).read()
            raise RuntimeError(f"capture did not start (rc={capture.poll()}): {out[-400:]} {err[-800:]}")
        time.sleep(settle_s)
        play_out_file = open(play_stdout, "w")
        play_err_file = open(play_stderr, "w")
        started = time.time()
        player = subprocess.Popen(player_cmd, stdout=play_out_file, stderr=play_err_file)
        play_rc = player.wait()
        play_wall = time.time() - started
        play_out_file.close()
        play_err_file.close()
        time.sleep(tail_s)
        capture.send_signal(signal.SIGINT)
        try:
            cap_rc = capture.wait(timeout=12)
        except subprocess.TimeoutExpired:
            capture.kill()
            cap_rc = capture.wait()
            raise RuntimeError("capture did not stop on SIGINT")
    finally:
        for proc in (player, capture):
            if proc is not None and proc.poll() is None:
                proc.kill()
                try:
                    proc.wait(timeout=5)
                except Exception:
                    pass
        cap_out_file.close()
        cap_err_file.close()

    play_stderr_text = open(play_stderr).read()
    cap_stdout_text = open(cap_stdout).read()
    cap_stderr_text = open(cap_stderr).read()
    if play_rc != 0:
        raise RuntimeError(f"ffplay failed rc={play_rc}: {play_stderr_text[-800:]}")
    if cap_rc != 0:
        raise RuntimeError(f"capture failed rc={cap_rc}: {cap_stderr_text[-800:]}")
    return {
        "capture_command": capture_cmd,
        "playback_command": player_cmd,
        "playback_wall_s": round(play_wall, 3),
        "playback_rc": play_rc,
        "capture_rc": cap_rc,
        "capture_stdout": cap_stdout_text.strip(),
        "capture_stderr": cap_stderr_text.strip(),
        "playback_stderr": play_stderr_text.strip()[-800:],
        "prefix": prefix,
    }


def map_audio_times_to_pts(detected_s, buffers, rate):
    starts = []
    total = 0
    for buf in buffers:
        starts.append(total)
        total += int(buf["samples"])
    out = []
    for t in detected_s:
        idx = int(round(float(t) * rate))
        idx = max(0, min(total - 1, idx))
        bi = bisect.bisect_right(starts, idx) - 1
        buf = buffers[bi]
        out.append(float(buf["pts"]) + (idx - starts[bi]) / float(buf["rate"]))
    return out, total


def analyze_raw(prefix, stimulus, playback, environment):
    meta_path = prefix + ".meta.json"
    with open(meta_path) as f:
        meta = json.load(f)
    frames_path = prefix + ".frames.jsonl"
    buffers_path = prefix + ".audio.buffers.jsonl"
    audio_path = prefix + ".audio.f32"

    frame_pts = []
    frame_luma = []
    display_time_diffs = []
    status_counts = {}
    with open(frames_path) as f:
        for line in f:
            obj = json.loads(line)
            st = obj.get("status")
            status_counts[str(st)] = status_counts.get(str(st), 0) + 1
            if obj.get("luma") is not None:
                frame_pts.append(float(obj["pts"]))
                frame_luma.append(float(obj["luma"]))
                if obj.get("display_time") is not None:
                    display_time_diffs.append(abs(float(obj["display_time"]) - float(obj["pts"])))
    if len(frame_pts) < 2:
        raise RuntimeError("capture produced fewer than 2 complete screen frames")
    order = np.argsort(frame_pts)
    frame_pts = [frame_pts[i] for i in order]
    frame_luma = np.array([frame_luma[i] for i in order], dtype=float)
    means = frame_luma
    low = float(np.percentile(means, 5))
    high = float(np.max(means))
    video_events_abs, video_detector = avsync.detect_video_flashes(frame_pts, means)

    buffers = []
    with open(buffers_path) as f:
        for line in f:
            if line.strip():
                buffers.append(json.loads(line))
    if not buffers:
        raise RuntimeError("capture produced no audio buffers")
    raw = np.fromfile(audio_path, dtype="<f4")
    if len(raw) == 0:
        raise RuntimeError("capture produced no audio samples")
    expected_samples = sum(int(b["samples"]) for b in buffers)
    if len(raw) != expected_samples:
        raise RuntimeError(f"audio raw length {len(raw)} != buffer sum {expected_samples}")
    rate = int(round(float(buffers[0]["rate"])))
    audio_i16 = np.rint(np.clip(raw, -1.0, 1.0) * 32767.0).astype(np.int16)
    audio_events_rel, audio_detector = avsync.detect_audio_clicks(audio_i16, sample_rate=rate)
    audio_events_abs, audio_total = map_audio_times_to_pts(audio_events_rel, buffers, rate)

    pairs, unmatched_audio = avsync.pair_events(video_events_abs, audio_events_abs, max_skew_s=1.0)
    stats = avsync.offset_stats(pairs)
    if stats.get("pairs", 0) == 0:
        raise RuntimeError("no matched flash/click pulses")

    # PTS continuity diagnostics for the audio buffer timeline.
    pts_jump_errors = []
    for i in range(1, len(buffers)):
        expected = int(buffers[i - 1]["samples"]) / float(buffers[i - 1]["rate"])
        actual = float(buffers[i]["pts"]) - float(buffers[i - 1]["pts"])
        pts_jump_errors.append(abs(actual - expected))
    max_jump_error_ms = max(pts_jump_errors) * 1000.0 if pts_jump_errors else 0.0
    display_time_max_diff_ms = max(display_time_diffs) * 1000.0 if display_time_diffs else None

    base = frame_pts[0]
    for p in pairs:
        p["video_rel_s"] = round(float(p["video_time_s"]) - base, 3)
        p["audio_rel_s"] = round(float(p["audio_time_s"]) - base, 3)
        p["offset_ms"] = round((float(p["audio_time_s"]) - float(p["video_time_s"])) * 1000.0, 2)

    expected_events = len(stimulus["events_s"])
    audio_peak = float(np.max(np.abs(raw)))
    audio_peak_dbfs = round(20.0 * np.log10(max(audio_peak, 1e-9)), 2)
    visual_captured = bool(
        high - low >= 100.0 and high >= 180.0 and len(video_events_abs) >= 1
    )
    audio_non_silent = bool(audio_peak >= 0.05 and audio_detector.get("peak", 0) >= 500)
    verification = {
        "visual_flash_captured": visual_captured,
        "audio_non_silent": audio_non_silent,
        "audio_peak_linear": round(audio_peak, 4),
        "audio_peak_dbfs": audio_peak_dbfs,
        "audio_samples": int(len(raw)),
        "audio_buffers": len(buffers),
        "audio_duration_s": round(audio_total / float(rate), 3),
        "audio_pts_max_jump_error_ms": round(max_jump_error_ms, 4),
        "display_time_vs_pts_max_abs_ms": round(display_time_max_diff_ms, 4) if display_time_max_diff_ms is not None else None,
        "screen_complete_frames": len(frame_pts),
        "screen_status_counts": status_counts,
        "luma_min": round(float(np.min(means)), 3),
        "luma_max": round(high, 3),
        "expected_events": expected_events,
        "paired_events": stats.get("pairs", 0),
        "unmatched_audio_events": len(unmatched_audio),
        "paired_all_expected": stats.get("pairs") == expected_events,
    }

    report = {
        "kind": "macos-sck-live-avsync",
        "generated_at": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
        "equation": avsync.EQUATION,
        "sign_convention": "positive offset means captured audio onset is later than captured video flash (audio - video)",
        "scope": "Live local OS playback (ffplay/CoreAudio) through ScreenCaptureKit display frame PTS + system-audio sample PTS on the main display; NOT the app publisher/relay/viewer path, NOT network impairment, NOT glass-to-glass hardware.",
        "environment": environment,
        "stimulus": {k: v for k, v in stimulus.items() if k != "ffmpeg_command"},
        "capture": meta,
        "playback": playback,
        "detector": {
            "video": video_detector,
            "audio": audio_detector,
            "audio_onset_pts_mapping": "raw mono float32 samples mapped per ScreenCaptureKit audio buffer to its CMSampleBuffer PTS",
            "video_detection": "first complete BGRA frame whose sampled mean luma crosses low+0.4*(high-low)",
        },
        "verification": verification,
        "video_events_s": [round(v, 6) for v in video_events_abs],
        "audio_events_s": [round(v, 6) for v in audio_events_abs],
        "unmatched_audio_events": len(unmatched_audio),
        "pairs": pairs,
        "offset": stats,
        "limitations": [
            "OS playback/capture pipeline only: includes ffplay/SDL decode and audio playout buffering, CoreAudio system-audio loopback, and ScreenCaptureKit display/audio sample timestamps; excludes display scanout, speaker-to-microphone, external-camera glass-to-glass latency, and any app relay/network.",
            "Single-host clean local playback: no clean/lossy/jittery network links, packet loss, jitter buffer, RTCP sender-report alignment, or viewer scheduling (ticket 11 live network measurement remains open).",
            "Nominal zero is the encoded clip's flash/click alignment; AAC encoder priming/edit-list and player sync behavior are part of the measured constant offset, not a calibrated physical zero.",
            "Visual onset resolution is bounded by the 30 fps capture frame PTS (33.3 ms frame spacing) and screen-capture frame delivery; audio onset uses the first sample above 15% of click peak with 2% backtrack, then CMSampleBuffer PTS.",
            "Concurrent GUI overlays/notifications or other system audio can add outliers or false pulses; the run assumes an otherwise quiet main display and audio mix (verification reports unmatched events and luma range).",
            "Drift is a least-squares slope over per-pulse offsets across the run; it assumes approximately linear drift and does not model step changes.",
            "Run-to-run absolute offset includes the phase of 30 fps video frame presentation against the 60 Hz display refresh relative to audio playback (up to one refresh interval, ~16.7 ms); within-run dispersion and drift use the captured frame PTS.",
        ],
    }

    return report


def write_markdown(report, md_path):
    env = report["environment"]
    stim = report["stimulus"]
    cap = report["capture"]
    off = report["offset"]
    ver = report["verification"]
    play = report["playback"]
    lines = []
    lines.append("# Live macOS ScreenCaptureKit A/V sync baseline")
    lines.append("")
    lines.append(f"- Generated: {report['generated_at']}")
    lines.append(f"- Host: {env.get('os')}; {env.get('kernel')}; {env.get('cpu')}; {env.get('swift')}; {env.get('ffmpeg')}")
    lines.append(f"- Display: {env.get('display_profiler')}; SCK capture {cap.get('config_width')}x{cap.get('config_height')} points at {cap.get('fps')} fps, {cap.get('screen_complete_frames')} complete frames / {cap.get('elapsed_wall_s'):.2f} s")
    lines.append(f"- System volume: {env.get('system_volume')}")
    lines.append(f"- Scope: {report['scope']}")
    lines.append("")
    lines.append("## Stimulus and capture")
    lines.append("")
    lines.append(f"- Clip: {stim['width']}x{stim['height']} @ {stim['fps']} fps, {stim['seconds']} s, {stim['video_codec']} + {stim['audio_codec']}; {len(stim['events_s'])} events at {stim['events_s'][0]:.3f}..{stim['events_s'][-1]:.3f} s every {stim['event_interval_s']} s, {stim['flash_seconds']*1000:.0f} ms full-frame white flash aligned with {stim['click_seconds']*1000:.0f} ms {stim['click_frequency_hz']:.0f} Hz click.")
    lines.append(f"- Playback: `{' '.join(play['playback_command'])}` (wall {play['playback_wall_s']:.3f} s, rc {play['playback_rc']}).")
    lines.append(f"- Capture: `{' '.join(play['capture_command'])}` (elapsed {cap.get('elapsed_wall_s'):.3f} s, stopped `{cap.get('stopped_reason')}`, rc {play['capture_rc']}).")
    lines.append(f"- Audio: {cap.get('audio_format')}; {cap.get('audio_buffers')} buffers / {cap.get('audio_samples')} samples; raw peak {ver['audio_peak_linear']} ({ver['audio_peak_dbfs']} dBFS); max audio PTS jump error {ver['audio_pts_max_jump_error_ms']:.4f} ms; SCK displayTime attachment vs PTS max diff {ver['display_time_vs_pts_max_abs_ms']} ms.")
    lines.append("")
    lines.append("## Result (offset = audio - video)")
    lines.append("")
    lines.append("| metric | value |")
    lines.append("|---|---:|")
    lines.append(f"| matched pulses | {off.get('pairs')} / {ver['expected_events']} expected |")
    lines.append(f"| mean offset | {off.get('mean_ms')} ms |")
    lines.append(f"| p50 (median) | {off.get('p50_ms')} ms |")
    lines.append(f"| p95 | {off.get('p95_ms')} ms |")
    lines.append(f"| min | {off.get('min_ms')} ms |")
    lines.append(f"| max | {off.get('max_ms')} ms |")
    lines.append(f"| std | {off.get('std_ms')} ms |")
    lines.append(f"| drift slope | {off.get('drift_ms_per_min')} ms/min |")
    lines.append(f"| residual std | {off.get('residual_std_ms')} ms |")
    lines.append(f"| first -> last | {off.get('first_ms')} -> {off.get('last_ms')} ms ({off.get('first_vs_last_change_ms')} ms over {off.get('span_s')} s) |")
    lines.append("")
    lines.append("## Verification")
    lines.append("")
    lines.append(f"- Visual flash captured: {ver['visual_flash_captured']} (luma {ver['luma_min']}..{ver['luma_max']}; detector {report['detector']['video']}); {len(report['video_events_s'])} visual pulses.")
    lines.append(f"- Audio non-silent: {ver['audio_non_silent']} (detector {report['detector']['audio']}); {len(report['audio_events_s'])} audio pulses, {ver['unmatched_audio_events']} unmatched.")
    lines.append("")
    lines.append("## Per-pulse offsets")
    lines.append("")
    lines.append("| video_rel_s | audio_rel_s | offset_ms |")
    lines.append("|---:|---:|---:|")
    for p in report["pairs"]:
        lines.append(f"| {p['video_rel_s']:.3f} | {p['audio_rel_s']:.3f} | {p['offset_ms']:.2f} |")
    lines.append("")
    lines.append("## Method")
    lines.append("")
    lines.append("- Generated `scripts/screen-quality/avsync.py` flash/click frames and WAV, encoded to H.264/AAC MP4; played fullscreen with `ffplay -fs -autoexit` on the main display while `scripts/screen-quality/avsync_macos.swift` captured the display + system audio via ScreenCaptureKit.")
    lines.append("- Screen capture recorded every complete frame's CMSampleBuffer presentation timestamp (PTS) and sampled mean BGRA luma; audio capture recorded mono float32 samples with each buffer's CMSampleBuffer PTS.")
    lines.append("- Visual pulse time = first frame crossing `low + 0.4*(high-low)` luma; audio pulse time = first sample above 15% of click peak (2% backtrack) mapped to its audio buffer PTS. Per-pulse offset = 1000*(t_audio - t_video); drift = 60*least-squares slope of offset vs video time; p50/p95/mean/min/max/std over all matched pulses.")
    lines.append("")
    lines.append("## Limitations")
    lines.append("")
    for item in report["limitations"]:
        lines.append(f"- {item}")
    lines.append("")
    lines.append("## Reproduce")
    lines.append("")
    cmds = report.get("commands", {})
    if cmds.get("compile"):
        lines.append(f"- Compile: `{' '.join(cmds['compile'])}`")
    if cmds.get("stimulus"):
        lines.append(f"- Stimulus encode: `{' '.join(cmds['stimulus'])}`")
    if cmds.get("capture"):
        lines.append(f"- Capture: `{' '.join(cmds['capture'])}`")
    if cmds.get("playback"):
        lines.append(f"- Playback: `{' '.join(cmds['playback'])}`")
    if cmds.get("rerun"):
        lines.append(f"- Full rerun: `{cmds['rerun']}`")
    else:
        lines.append(f"- `python3 scripts/screen-quality/live_avsync.py --duration {int(stim['seconds'])} --first {stim['first_event_s']} --interval {stim['event_interval_s']} --fps {stim['fps']} --capture-fps {cap.get('fps')} --stim-width {stim['width']} --stim-height {stim['height']} --out <json> --md <md>`")
    lines.append("- Raw frames/audio are temporary and deleted after analysis unless `--keep-raw` or `--workdir` is given.")
    if md_path:
        os.makedirs(os.path.dirname(os.path.abspath(md_path)), exist_ok=True)
        with open(md_path, "w") as f:
            f.write("\n".join(lines) + "\n")


def run(args):
    workdir = args.workdir or tempfile.mkdtemp(prefix="sq-live-avsync-")
    os.makedirs(workdir, exist_ok=True)
    keep = bool(args.keep_raw or args.workdir)
    success = False
    try:
        env = environment_info()
        binary, compile_cmd = compile_capture(workdir)
        stimulus = generate_stimulus(
            workdir, args.duration, args.first, args.interval, args.fps,
            args.stim_width, args.stim_height, args.audio_codec,
        )
        playback = run_playback_and_capture(
            binary, workdir, stimulus["clip_path"], args.capture_fps, args.duration,
            settle_s=args.settle, tail_s=args.tail,
        )
        report = analyze_raw(playback["prefix"], stimulus, playback, env)
        report["commands"] = {
            "compile": compile_cmd,
            "stimulus": stimulus["ffmpeg_command"],
            "capture": playback["capture_command"],
            "playback": playback["playback_command"],
            "rerun": " ".join([sys.executable] + sys.argv),
        }
        report["workdir"] = workdir if keep else None
        os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
        with open(args.out, "w") as f:
            json.dump(report, f, indent=2, sort_keys=True)
            f.write("\n")
        write_markdown(report, args.md)
        success = True
        ver = report["verification"]
        off = report["offset"]
        print(json.dumps({
            "out": args.out,
            "md": args.md,
            "duration_s": stimulus["seconds"],
            "pulses": off.get("pairs"),
            "expected_pulses": ver["expected_events"],
            "mean_ms": off.get("mean_ms"),
            "p50_ms": off.get("p50_ms"),
            "p95_ms": off.get("p95_ms"),
            "min_ms": off.get("min_ms"),
            "max_ms": off.get("max_ms"),
            "drift_ms_per_min": off.get("drift_ms_per_min"),
            "first_vs_last_change_ms": off.get("first_vs_last_change_ms"),
            "visual_flash_captured": ver["visual_flash_captured"],
            "audio_non_silent": ver["audio_non_silent"],
            "audio_peak_dbfs": ver["audio_peak_dbfs"],
            "started_at": report["generated_at"],
            "raw_kept": workdir if keep else None,
        }, indent=2, sort_keys=True))
    finally:
        if not keep:
            shutil.rmtree(workdir, ignore_errors=True)
        elif not success:
            print(f"raw workdir kept for diagnosis: {workdir}", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--duration", type=float, default=30.0, help="clip/capture playback seconds (10-min baseline: 600)")
    parser.add_argument("--first", type=float, default=5.0, help="first pulse time in clip seconds")
    parser.add_argument("--interval", type=float, default=10.0, help="pulse interval seconds")
    parser.add_argument("--fps", type=int, default=30, help="stimulus video fps")
    parser.add_argument("--capture-fps", type=int, default=60, help="ScreenCaptureKit minimumFrameInterval fps")
    parser.add_argument("--stim-width", type=int, default=756)
    parser.add_argument("--stim-height", type=int, default=490)
    parser.add_argument("--audio-codec", choices=("aac", "pcm"), default="aac")
    parser.add_argument("--settle", type=float, default=1.5, help="seconds between capture start and playback start")
    parser.add_argument("--tail", type=float, default=2.0, help="seconds capture continues after playback exits")
    parser.add_argument("--out", required=True, help="baseline JSON path")
    parser.add_argument("--md", help="baseline Markdown path")
    parser.add_argument("--workdir", help="use this directory and keep raw capture/stimulus files")
    parser.add_argument("--keep-raw", action="store_true", help="keep the temporary work directory")
    args = parser.parse_args()
    try:
        run(args)
    except RuntimeError as exc:
        print(f"error: {exc}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
