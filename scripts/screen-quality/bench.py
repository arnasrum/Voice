#!/usr/bin/env python3
"""Repeatable screen-share quality/CPU benchmark.

Generates deterministic UI fixtures (fixtures.py), encodes them with the
production VP8 settings (screen mode off/on/aggressive), VP9 screen tuning,
and SVT-AV1 RTC presets at the client's preset bitrates, then records encode
CPU/wall time, achieved bitrate, decode cost, VMAF v1, SSIM, PSNR, OCR CER,
and text-region pixel differences.

Example:
  python3 scripts/screen-quality/bench.py \
      --out .scratch/screen-share/baseline/screen-baseline.json

The run is serial so encode CPU/wall numbers are not contaminated by other
encodes. Results are written after every clip and `--resume` skips completed
(fixture, size, fps, variant, target) rows.
"""
import argparse
import datetime
import json
import os
import platform
import resource
import shutil
import subprocess
import sys
import tempfile
import time

import fixtures
import metrics

PRESET_KBPS = {
    (1920, 1080, 15): 1600,
    (1920, 1080, 30): 2400,
    (1280, 720, 15): 900,
    (1280, 720, 30): 1400,
}

VARIANTS = [
    {
        "id": "vp8_off",
        "codec": "VP8 (libvpx)",
        "description": "production VP8 settings, screen-content-mode=0 (off)",
        "builder": "vp8",
        "screen_mode": 0,
    },
    {
        "id": "vp8_screen1",
        "codec": "VP8 (libvpx)",
        "description": "production VP8 settings, screen-content-mode=1 (on)",
        "builder": "vp8",
        "screen_mode": 1,
    },
    {
        "id": "vp8_screen2",
        "codec": "VP8 (libvpx)",
        "description": "production VP8 settings, screen-content-mode=2 (on, aggressive RC)",
        "builder": "vp8",
        "screen_mode": 2,
    },
    {
        "id": "vp9_default",
        "codec": "VP9 (libvpx-vp9)",
        "description": "VP9 realtime cpu-used 8, tune-content=default",
        "builder": "vp9",
        "tune_content": "default",
    },
    {
        "id": "vp9_screen",
        "codec": "VP9 (libvpx-vp9)",
        "description": "VP9 realtime cpu-used 8, tune-content=screen",
        "builder": "vp9",
        "tune_content": "screen",
    },
    {
        "id": "av1_m8_screen",
        "codec": "AV1 (SVT-AV1 4.3)",
        "description": "SVT-AV1 preset 8, RTC low-delay CBR, scm=3, IntraBC on, lp=1",
        "builder": "av1",
        "preset": 8,
        "scm": 3,
    },
    {
        "id": "av1_m12_rtc",
        "codec": "AV1 (SVT-AV1 4.3)",
        "description": "SVT-AV1 preset 12 (mapped to M11), RTC low-delay CBR, lp=1 (screen tools off at M>=9)",
        "builder": "av1",
        "preset": 12,
        "scm": 3,
    },
]

# Opt-in variants run only when requested via --variants so the default run
# reproduces the 7-variant screen baseline.
HARDWARE_VARIANTS = [
    {
        "id": "h264_videotoolbox",
        "codec": "H.264 (VideoToolbox)",
        "description": "macOS hardware H.264, realtime, average-bitrate mode (-b:v/-maxrate), hardware only (allow_sw=0), prio_speed=1, gop 150",
        "builder": "videotoolbox",
        "ffmpeg_encoder": "h264_videotoolbox",
        "extension": ".mp4",
        "measure_hw_decode": True,
    },
    {
        "id": "hevc_videotoolbox",
        "codec": "HEVC (VideoToolbox)",
        "description": "macOS hardware HEVC, realtime, average-bitrate mode (-b:v/-maxrate), hardware only (allow_sw=0), prio_speed=1, gop 150",
        "builder": "videotoolbox",
        "ffmpeg_encoder": "hevc_videotoolbox",
        "extension": ".mp4",
        "measure_hw_decode": True,
    },
]


def build_encode_args(variant, target_kbps, encoded_path):
    k = int(target_kbps)
    if variant["builder"] == "vp8":
        return [
            "-c:v", "libvpx",
            "-b:v", f"{k}k", "-minrate", f"{k}k", "-maxrate", f"{k}k",
            "-bufsize", f"{k}k",
            "-undershoot-pct", "100", "-overshoot-pct", "100",
            "-deadline", "realtime", "-cpu-used", "8", "-threads", "1",
            "-lag-in-frames", "0", "-g", "150", "-auto-alt-ref", "0",
            "-max-intra-rate", "300", "-static-thresh", "0",
            "-screen-content-mode", str(variant["screen_mode"]),
            "-f", "webm", encoded_path,
        ]
    if variant["builder"] == "vp9":
        return [
            "-c:v", "libvpx-vp9",
            "-b:v", f"{k}k", "-minrate", f"{k}k", "-maxrate", f"{k}k",
            "-bufsize", f"{k}k",
            "-undershoot-pct", "100", "-overshoot-pct", "100",
            "-deadline", "realtime", "-cpu-used", "8", "-threads", "1",
            "-lag-in-frames", "0", "-g", "150",
            "-tune-content", variant["tune_content"],
            "-f", "webm", encoded_path,
        ]
    if variant["builder"] == "av1":
        params = (
            f"rc=2:pred-struct=1:scm={variant['scm']}:enable-intrabc=1:"
            "keyint=150:lookahead=0:buf-sz=1000:buf-initial-sz=600:"
            "buf-optimal-sz=600:lp=1"
        )
        return [
            "-c:v", "libsvtav1",
            "-preset", str(variant["preset"]),
            "-b:v", f"{k}k",
            "-svtav1-params", params,
            "-f", "webm", encoded_path,
        ]
    if variant["builder"] == "videotoolbox":
        return [
            "-c:v", variant["ffmpeg_encoder"],
            "-b:v", f"{k}k", "-maxrate", f"{k}k", "-bufsize", f"{k}k",
            "-realtime", "true", "-allow_sw", "0", "-prio_speed", "1",
            "-g", "150", "-pix_fmt", "yuv420p",
            "-f", "mp4", encoded_path,
        ]
    raise ValueError(variant["builder"])


def run_measured(cmd, timeout=900):
    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    started = time.perf_counter()
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=timeout)
    wall = time.perf_counter() - started
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    cpu = (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)
    return {
        "returncode": proc.returncode,
        "wall_s": round(wall, 4),
        "cpu_s": round(cpu, 4),
        "cpu_percent": round(100.0 * cpu / wall, 1) if wall > 0 else None,
        "stdout": proc.stdout.decode("utf-8", "replace"),
        "stderr": proc.stderr.decode("utf-8", "replace"),
    }


def encode_probe_kbps(variant, target_kbps, ref_y4m, duration_s, workdir, timeout=300):
    """Encode only and return achieved kbps, used for target/bitrate matching."""
    encoded = os.path.join(
        workdir, f"probe_{variant['id']}_{int(target_kbps)}k{variant.get('extension', '.webm')}"
    )
    cmd = [
        "ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-y",
        "-i", ref_y4m,
    ] + build_encode_args(variant, target_kbps, encoded)
    result = run_measured(cmd, timeout=timeout)
    if result["returncode"] != 0 or not os.path.exists(encoded):
        if os.path.exists(encoded):
            os.remove(encoded)
        return None, result["stderr"][-300:]
    packets = metrics.probe_packets(encoded)
    total_bytes = sum(p["size"] for p in packets)
    os.remove(encoded)
    return round(8.0 * total_bytes / duration_s / 1000.0, 1), None


def first_line(text):
    for line in text.splitlines():
        if line.strip():
            return line.strip()
    return ""


def tool_output(cmd):
    try:
        proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=20)
        return proc.stdout.decode("utf-8", "replace").strip()
    except Exception as exc:
        return f"unavailable ({exc})"


def environment_info():
    env = {
        "captured_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "platform": platform.platform(),
        "machine": platform.machine(),
        "python": platform.python_version(),
        "numpy": __import__("numpy").__version__,
        "pillow": __import__("PIL").__version__,
        "ffmpeg": first_line(tool_output(["ffmpeg", "-version"])),
        "ffmpeg_build": "\n".join(tool_output(["ffmpeg", "-version"]).splitlines()[:6]),
        "tesseract": first_line(tool_output(["tesseract", "--version"])),
        "libvpx": tool_output(["sh", "-c", "brew list --versions libvpx 2>/dev/null || dpkg-query -W libvpx-dev 2>/dev/null || true"]),
        "svt_av1": tool_output(["sh", "-c", "brew list --versions svt-av1 2>/dev/null || true"]) or first_line(tool_output(["SvtAv1EncApp", "--version"])),
        "vmaf_v1_model": metrics.find_vmaf_v1_model(),
        "cpu": tool_output(["sh", "-c", "sysctl -n machdep.cpu.brand_string 2>/dev/null || lscpu | grep 'Model name' | head -1 || true"]),
        "encoder_config": {
            "vp8": "mirrors crates/client/src/voice/screen/encode/vpx_wrapper.c: realtime, cpu-used 8, 1 thread, lag 0, CBR, gop 150, max intra 300%, static thresh 0, buffer 1s",
            "vp9": "libvpx-vp9 realtime cpu-used 8, 1 thread, lag 0, CBR, gop 150, tune-content default/screen",
            "av1": "SVT-AV1 4.3 libsvtav1, preset 8 or 12, rc=2 (CBR), pred-struct=1 (low delay), scm=3, IntraBC on, keyint 150, lp=1",
        },
        "color": "fixtures are I420 BT.601 studio range (Y4M C420jpeg) matching client scalar BGRA->I420 conversion; encoded WebM carries no color tags",
    }
    return env


def variant_by_id(variant_id):
    for variant in VARIANTS + HARDWARE_VARIANTS:
        if variant["id"] == variant_id:
            return variant
    raise ValueError(f"unknown variant {variant_id}")


def make_row_key(row):
    return (
        row.get("fixture"),
        row.get("width"),
        row.get("height"),
        row.get("fps"),
        row.get("variant"),
        row.get("target_kbps"),
        row.get("rate_multiplier"),
        row.get("seconds"),
    )


def ocr_for_file(frame_source, regions, tmpdir, extract_from_y4m=True):
    """Run OCR on each region, extracting the region's frame if needed."""
    details = []
    total_edits = 0
    total_chars = 0
    if not shutil.which("tesseract"):
        return {"available": False, "reason": "tesseract not installed"}
    extracted = {}
    try:
        for region in regions:
            frame = int(region.get("frame") or 0)
            if extract_from_y4m:
                if frame not in extracted:
                    png = os.path.realpath(os.path.join(tmpdir, f"frame_{frame}.png"))
                    ok, log = metrics.extract_frame_png(frame_source, frame, png)
                    if not ok:
                        return {"available": False, "reason": f"frame extract failed: {log[:200]}"}
                    extracted[frame] = png
                image_path = extracted[frame]
            else:
                image_path = frame_source
            truth = metrics.normalize_text(region["text"])
            text, error = metrics.ocr_crop(image_path, region["box"])
            if text is None:
                return {"available": False, "reason": error}
            edits = metrics.edit_distance(text, truth)
            total_edits += edits
            total_chars += max(1, len(truth))
            details.append(
                {
                    "region": region.get("region"),
                    "frame": frame,
                    "cer": round(edits / max(1, len(truth)), 4),
                    "edits": edits,
                    "chars": len(truth),
                    "ocr_text": text,
                }
            )
    finally:
        for png in extracted.values():
            if os.path.exists(png):
                os.remove(png)
    return {
        "available": True,
        "cer": round(total_edits / max(1, total_chars), 4),
        "regions": details,
    }


def benchmark_clip(meta, variant, target_kbps, rate_multiplier, ref_y4m, workdir, model_path, tmpdir):
    width, height, fps = meta["width"], meta["height"], meta["fps"]
    frames = meta["frames"]
    stem = f"{meta['fixture']}_{width}x{height}_{fps}fps_{variant['id']}_{target_kbps}k"
    encoded = os.path.join(workdir, stem + variant.get("extension", ".webm"))
    decoded = os.path.join(workdir, stem + ".decoded.y4m")
    decoded_hw = os.path.join(workdir, stem + ".decoded-hw.y4m")

    row = {
        "fixture": meta["fixture"],
        "fixture_description": meta["description"],
        "width": width,
        "height": height,
        "fps": fps,
        "seconds": meta["seconds"],
        "frames": frames,
        "variant": variant["id"],
        "variant_description": variant["description"],
        "codec": variant["codec"],
        "target_kbps": target_kbps,
        "rate_multiplier": rate_multiplier,
        "status": "ok",
    }
    try:
        enc_cmd = [
            "ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-y",
            "-i", ref_y4m,
        ] + build_encode_args(variant, target_kbps, encoded)
        enc = run_measured(enc_cmd)
        if enc["returncode"] != 0 or not os.path.exists(encoded):
            row["status"] = "encode-error"
            row["error"] = enc["stderr"][-500:]
            return row
        row["encode"] = {
            "wall_s": enc["wall_s"],
            "cpu_s": enc["cpu_s"],
            "cpu_percent": enc["cpu_percent"],
            "fps": round(frames / enc["wall_s"], 2) if enc["wall_s"] > 0 else None,
            "ms_per_frame": round(1000.0 * enc["wall_s"] / frames, 2),
            "cmd": enc_cmd,
        }

        packets = metrics.probe_packets(encoded)
        total_bytes = sum(p["size"] for p in packets)
        keyframes = [p for p in packets if p["keyframe"]]
        kf_bytes = sum(p["size"] for p in keyframes)
        duration_s = frames / float(fps)
        row["bitrate"] = {
            "encoded_kbps": round(8.0 * total_bytes / duration_s / 1000.0, 1),
            "file_bytes": os.path.getsize(encoded),
            "packets": len(packets),
            "keyframes": len(keyframes),
            "keyframe_bytes": kf_bytes,
            "keyframe_bytes_fraction": round(kf_bytes / total_bytes, 4) if total_bytes else None,
            "keyframe_rate_per_min": round(len(keyframes) / duration_s * 60.0, 2),
        }

        dec = run_measured(
            [
                "ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-y",
                "-i", encoded,
                "-pix_fmt", "yuv420p", "-c:v", "rawvideo", "-f", "yuv4mpegpipe", decoded,
            ]
        )
        if dec["returncode"] != 0 or not os.path.exists(decoded):
            row["status"] = "decode-error"
            row["error"] = dec["stderr"][-500:]
            return row
        dec_frames, remainder = metrics.y4m_frame_count(decoded, width, height)
        row["decode"] = {
            "wall_s": dec["wall_s"],
            "cpu_s": dec["cpu_s"],
            "cpu_percent": dec["cpu_percent"],
            "decoded_frames": dec_frames,
            "frames_match": dec_frames == frames and remainder == 0,
        }

        if variant.get("measure_hw_decode"):
            dec_hw = run_measured(
                [
                    "ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-y",
                    "-hwaccel", "videotoolbox",
                    "-i", encoded,
                    "-pix_fmt", "yuv420p", "-c:v", "rawvideo", "-f", "yuv4mpegpipe", decoded_hw,
                ]
            )
            if dec_hw["returncode"] != 0 or not os.path.exists(decoded_hw):
                row["decode_hw"] = {"error": dec_hw["stderr"][-500:]}
            else:
                hw_frames, hw_remainder = metrics.y4m_frame_count(decoded_hw, width, height)
                row["decode_hw"] = {
                    "wall_s": dec_hw["wall_s"],
                    "cpu_s": dec_hw["cpu_s"],
                    "cpu_percent": dec_hw["cpu_percent"],
                    "decoded_frames": hw_frames,
                    "frames_match": hw_frames == frames and hw_remainder == 0,
                }

        vmaf_data, vmaf_err = metrics.vmaf(decoded, ref_y4m, model_path, tmpdir)
        ss = metrics.ssim_psnr(decoded, ref_y4m)
        row["quality"] = {
            "vmaf_v1": vmaf_data,
            "vmaf_error": vmaf_err,
            "ssim": ss.get("ssim"),
            "psnr_y": ss.get("psnr"),
            "psnr_avg": ss.get("psnr_avg"),
            "ssim_psnr_error": ss.get("error"),
        }

        row["ocr"] = ocr_for_file(decoded, meta["ocr_regions"], tmpdir, extract_from_y4m=True)
        boxes = [r["box"] for r in meta["ocr_regions"]]
        ref_frame = min(int(meta.get("ref_frame") or 0), max(0, dec_frames - 1))
        row["text_diff"] = metrics.text_region_diff(
            decoded, ref_y4m, width, height, ref_frame, boxes
        )
    except Exception as exc:  # keep the run going; record the failure
        row["status"] = "exception"
        row["error"] = f"{type(exc).__name__}: {exc}"
    finally:
        for path in (encoded, decoded, decoded_hw):
            if os.path.exists(path):
                os.remove(path)
    return row


def save_results(path, data):
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    tmp = path + ".tmp"
    with open(tmp, "w") as f:
        json.dump(data, f, indent=2, sort_keys=True)
        f.write("\n")
    os.replace(tmp, path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=".scratch/screen-share/baseline/screen-baseline.json")
    parser.add_argument("--work", default=tempfile.mkdtemp(prefix="screen-quality-"))
    parser.add_argument("--fixtures", default=",".join(fixtures.FIXTURE_NAMES))
    parser.add_argument("--variants", default=",".join(v["id"] for v in VARIANTS))
    parser.add_argument("--sizes", default="1920x1080,1280x720")
    parser.add_argument("--fps", default="15,30")
    parser.add_argument("--seconds", type=float, default=2.0)
    parser.add_argument("--rate-multiplier", type=float, default=1.0)
    parser.add_argument("--resume", action="store_true")
    parser.add_argument("--keep-work", action="store_true")
    parser.add_argument("--no-ocr", action="store_true")
    args = parser.parse_args()

    os.makedirs(args.work, exist_ok=True)
    names = [n for n in args.fixtures.split(",") if n]
    variant_ids = [v for v in args.variants.split(",") if v]
    variants = [variant_by_id(v) for v in variant_ids]
    sizes = []
    for raw in args.sizes.split(","):
        w, h = (int(v) for v in raw.lower().split("x"))
        sizes.append((w, h))
    fps_list = [int(v) for v in args.fps.split(",")]

    model_path = metrics.find_vmaf_v1_model()
    data = {
        "schema": 1,
        "kind": "screen-quality-benchmark",
        "environment": environment_info(),
        "method": {
            "duration_s": args.seconds,
            "rate_multiplier": args.rate_multiplier,
            "vmaf_model_requested": "vmaf_v1.0.16_5d0h.json" if model_path else None,
            "ocr": "tesseract --psm 6 -l eng on each fixture OCR box after a 2x LANCZOS crop upscale; animated fixtures OCRed on their final frame (steady state), static fixtures on frame 0",
            "cer": "edit distance / reference character count over normalized whitespace",
            "text_diff": "luma difference vs reference inside OCR boxes at the fixture reference frame",
            "bitrate": "sum of encoded packet payload sizes * 8 / clip duration",
            "cpu": "process CPU (user+sys) of the ffmpeg child from RUSAGE_CHILDREN; wall includes process startup",
            "notes": [
                "encoder settings mirror production VP8 where ffmpeg exposes them; VP9/AV1 use equivalent realtime CBR settings",
                "target kbps are client preset bitrates (720p15 900, 720p30 1400, 1080p15 1600, 1080p30 2400) times rate_multiplier",
                "CBR undershoot means achieved bitrate is below target on easy content; actual bitrate is recorded alongside quality",
            ],
        },
        "reference_ocr": {},
        "results": [],
        "errors": [],
    }
    if args.resume and os.path.exists(args.out):
        with open(args.out) as f:
            previous = json.load(f)
        if previous.get("schema") == 1:
            data["results"] = previous.get("results", [])
            data["reference_ocr"] = previous.get("reference_ocr", {})
            data["environment"] = previous.get("environment") or data["environment"]
            print(f"resume: {len(data['results'])} existing rows from {args.out}")

    done = {make_row_key(row) for row in data["results"] if row.get("status") == "ok"}

    tmpdir = os.path.realpath(tempfile.mkdtemp(prefix="sq-metrics-"))
    try:
        for width, height in sizes:
            for fps in fps_list:
                if (width, height, fps) not in PRESET_KBPS:
                    print(f"skip unsupported size/fps {width}x{height}@{fps}", file=sys.stderr)
                    continue
                base_kbps = PRESET_KBPS[(width, height, fps)]
                target_kbps = int(round(base_kbps * args.rate_multiplier))
                for name in names:
                    meta = fixtures.render_fixture(
                        name, width, height, fps, args.seconds, args.work
                    )
                    ref_y4m = meta["y4m"]
                    fixture_key = f"{name}_{width}x{height}_{fps}fps"
                    if fixture_key not in data["reference_ocr"]:
                        if args.no_ocr:
                            ref_ocr = {"available": False, "reason": "--no-ocr"}
                        else:
                            ref_ocr = ocr_for_file(
                                meta["ref_png"], meta["ocr_regions"], tmpdir, extract_from_y4m=False
                            )
                        data["reference_ocr"][fixture_key] = ref_ocr
                        save_results(args.out, data)
                    try:
                        for variant in variants:
                            row_probe = {
                                "fixture": name,
                                "width": width,
                                "height": height,
                                "fps": fps,
                                "variant": variant["id"],
                                "target_kbps": target_kbps,
                                "rate_multiplier": args.rate_multiplier,
                                "seconds": args.seconds,
                            }
                            if args.resume and make_row_key(row_probe) in done:
                                print(f"skip done {name} {width}x{height}@{fps} {variant['id']}")
                                continue
                            print(
                                f"run {name} {width}x{height}@{fps} {variant['id']} target={target_kbps}k",
                                flush=True,
                            )
                            row = benchmark_clip(
                                meta, variant, target_kbps, args.rate_multiplier,
                                ref_y4m, args.work, model_path, tmpdir,
                            )
                            if args.no_ocr:
                                row["ocr"] = {"available": False, "reason": "--no-ocr"}
                            if row.get("status") != "ok":
                                data["errors"].append(
                                    {
                                        "key": make_row_key(row),
                                        "status": row.get("status"),
                                        "error": row.get("error"),
                                    }
                                )
                            data["results"].append(row)
                            save_results(args.out, data)
                            if row.get("status") == "ok":
                                q = row.get("quality", {})
                                vmaf_mean = (q.get("vmaf_v1") or {}).get("mean")
                                print(
                                    f"  ok bitrate={row['bitrate']['encoded_kbps']}k "
                                    f"enc={row['encode']['wall_s']}s "
                                    f"decode={row['decode']['wall_s']}s "
                                    f"vmaf={vmaf_mean} ssim={q.get('ssim')} "
                                    f"cer={(row.get('ocr') or {}).get('cer')}",
                                    flush=True,
                                )
                            else:
                                print(f"  {row.get('status')}: {row.get('error')}", flush=True)
                    finally:
                        # Do not keep multi-hundred-MB Y4M files between fixtures.
                        for path in (ref_y4m, meta.get("ref_png")):
                            if path and os.path.exists(path):
                                os.remove(path)
                        meta_path = ref_y4m.replace(".y4m", ".meta.json") if ref_y4m else None
                        if meta_path and os.path.exists(meta_path):
                            os.remove(meta_path)
    finally:
        shutil.rmtree(tmpdir, ignore_errors=True)
        if not args.keep_work:
            shutil.rmtree(args.work, ignore_errors=True)
    save_results(args.out, data)
    print(f"wrote {args.out} ({len(data['results'])} rows, {len(data['errors'])} errors)")


if __name__ == "__main__":
    main()
