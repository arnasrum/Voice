#!/usr/bin/env python3
"""Measure macOS VideoToolbox H.264/HEVC hardware encoders against software VP8/VP9.

Runs all 7 UI fixtures at the four production presets for h264_videotoolbox and
hevc_videotoolbox (encode wall/CPU, output bitrate, VMAF/SSIM/OCR, software and
VideoToolbox decode), records the rate-control response at 1x/4x/16x target,
and measures steady-state encode/decode marginal cost on a looped 1080p30 clip
for hardware and software codecs.

Example:
  python3 scripts/screen-quality/hardware_encoders.py \
      --out .scratch/screen-share/baseline/hardware-encoders.json \
      --md .scratch/screen-share/baseline/hardware-encoders.md
"""
import argparse
import datetime
import json
import os
import shutil
import statistics as st
import tempfile

import bench
import fixtures

PRESETS = [(1920, 1080, 15), (1920, 1080, 30), (1280, 720, 15), (1280, 720, 30)]
COST_PRESET = (1920, 1080, 30)
COST_FIXTURE = "video"
RATE_PROBE_PRESET = (1920, 1080, 30)
RATE_PROBE_MULTIPLIERS = [1, 4, 16]
COST_LOOP = 4
COST_VARIANTS = ["vp8_screen1", "vp9_screen", "h264_videotoolbox", "hevc_videotoolbox"]
VARIANT_SHORT = {
    "vp8_screen1": "VP8 screen1",
    "vp9_screen": "VP9 screen",
    "h264_videotoolbox": "H.264 VideoToolbox",
    "hevc_videotoolbox": "HEVC VideoToolbox",
}


def file_size(path):
    if not path:
        return None
    path = os.path.realpath(path)
    try:
        return os.path.getsize(path)
    except OSError:
        return None


def find_libavcodec(libmpv):
    if not libmpv or not os.path.exists(libmpv):
        return None
    out = bench.tool_output(["otool", "-L", os.path.realpath(libmpv)])
    for line in out.splitlines():
        token = line.strip().split(" ")[0]
        if "libavcodec" in token and os.path.exists(token):
            return os.path.realpath(token)
    return None


def environment_info():
    env = bench.environment_info()
    libvpx = "/opt/homebrew/lib/libvpx.dylib"
    libmpv = "/opt/homebrew/lib/libmpv.dylib"
    libavcodec = find_libavcodec(libmpv)
    videotoolbox = "/System/Library/Frameworks/VideoToolbox.framework/VideoToolbox"
    libs = {}
    for name, path in (
        ("libvpx", libvpx),
        ("libmpv", libmpv),
        ("libavcodec", libavcodec),
        ("libSvtAv1Enc", "/opt/homebrew/lib/libSvtAv1Enc.dylib"),
        ("VideoToolbox_framework", videotoolbox),
        ("voice_client_binary", "target/release/voice-client"),
    ):
        if path:
            size = file_size(path)
            if size is not None:
                libs[name] = {"path": os.path.realpath(path), "bytes": size}
    dist_zip = None
    dist_dir = "dist"
    if os.path.isdir(dist_dir):
        zips = sorted(
            f for f in os.listdir(dist_dir)
            if f.startswith("Voice-") and f.endswith(".zip")
        )
        if zips:
            path = os.path.join(dist_dir, zips[-1])
            dist_zip = {"path": path, "bytes": os.path.getsize(path)}
    env["hardware"] = {
        "ffmpeg_encoder_lines": bench.tool_output(
            ["sh", "-c", "ffmpeg -hide_banner -encoders 2>/dev/null | grep -Ei 'videotoolbox' || true"]
        ),
        "ffmpeg_hwaccels": bench.tool_output(["sh", "-c", "ffmpeg -hide_banner -hwaccels 2>/dev/null"]),
        "libavcodec_videotoolbox_link": bench.tool_output(
            ["sh", "-c", f"otool -L {libavcodec or ''} 2>/dev/null | grep -i videotoolbox || true"]
        ),
        "voice_client_link": bench.tool_output(
            ["sh", "-c", "otool -L target/release/voice-client 2>/dev/null | grep -Ei 'libvpx|libmpv|VideoToolbox' || true"]
        ),
        "package_sizes": libs,
        "latest_dist_zip": dist_zip,
    }
    return env


def row_key(row):
    return (
        row.get("fixture"),
        row.get("width"),
        row.get("height"),
        row.get("fps"),
        row.get("variant"),
        row.get("seconds"),
    )


def vmaf_val(row):
    q = (row.get("quality") or {}).get("vmaf_v1")
    return q.get("mean") if isinstance(q, dict) else None


def ssim_val(row):
    return (row.get("quality") or {}).get("ssim")


def cer_val(row):
    ocr = row.get("ocr") or {}
    return ocr.get("cer") if ocr.get("available") else None


def mae_val(row):
    return (row.get("text_diff") or {}).get("box_luma_mae")


def encode_wall_ms(row):
    enc = row.get("encode") or {}
    if enc.get("wall_s") is None or not row.get("frames"):
        return None
    return 1000.0 * enc["wall_s"] / row["frames"]


def encode_cpu_ms(row):
    enc = row.get("encode") or {}
    if enc.get("cpu_s") is None or not row.get("frames"):
        return None
    return 1000.0 * enc["cpu_s"] / row["frames"]


def encode_cpu_percent(row):
    return (row.get("encode") or {}).get("cpu_percent")


def decode_ms(row, key="decode"):
    dec = row.get(key) or {}
    if dec.get("wall_s") is None or not row.get("frames") or dec.get("error"):
        return None
    return 1000.0 * dec["wall_s"] / row["frames"]


def fmt(value, spec=".1f", none="—"):
    if value is None:
        return none
    return format(value, spec)


def mean(values):
    values = [v for v in values if v is not None]
    return st.mean(values) if values else None


def minval(values):
    values = [v for v in values if v is not None]
    return min(values) if values else None


def maxval(values):
    values = [v for v in values if v is not None]
    return max(values) if values else None


def slim_result(result):
    return {
        "wall_s": result["wall_s"],
        "cpu_s": result["cpu_s"],
        "cpu_percent": result["cpu_percent"],
        "returncode": result["returncode"],
    }


def marginal(short, long, short_frames, long_frames):
    wall = (long["wall_s"] - short["wall_s"]) / (long_frames - short_frames)
    cpu = (long["cpu_s"] - short["cpu_s"]) / (long_frames - short_frames)
    return {
        "wall_ms_per_frame": round(1000.0 * wall, 3),
        "cpu_ms_per_frame": round(1000.0 * cpu, 3),
        "startup_wall_ms_estimate": round(1000.0 * short["wall_s"] - short_frames * 1000.0 * wall, 1),
    }


def run_cost_probe(workdir):
    meta = fixtures.render_fixture(COST_FIXTURE, *COST_PRESET, 2.0, workdir)
    ref_y4m = meta["y4m"]
    frames_short = meta["frames"]
    frames_long = meta["frames"] * (COST_LOOP + 1)
    target_kbps = bench.PRESET_KBPS[COST_PRESET]
    results = {}
    try:
        for variant_id in COST_VARIANTS:
            variant = bench.variant_by_id(variant_id)
            ext = variant.get("extension", ".webm")
            short_enc = os.path.join(workdir, f"cost_{variant_id}_short{ext}")
            long_enc = os.path.join(workdir, f"cost_{variant_id}_long{ext}")
            entry = {
                "fixture": COST_FIXTURE,
                "width": COST_PRESET[0],
                "height": COST_PRESET[1],
                "fps": COST_PRESET[2],
                "target_kbps": target_kbps,
                "frames_short": frames_short,
                "frames_long": frames_long,
            }
            try:
                enc_short = bench.run_measured(
                    ["ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-y", "-i", ref_y4m]
                    + bench.build_encode_args(variant, target_kbps, short_enc)
                )
                enc_long = bench.run_measured(
                    ["ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-y",
                     "-stream_loop", str(COST_LOOP), "-i", ref_y4m]
                    + bench.build_encode_args(variant, target_kbps, long_enc)
                )
                if enc_short["returncode"] != 0 or enc_long["returncode"] != 0:
                    entry["error"] = (enc_short["stderr"] or enc_long["stderr"])[-400:]
                    results[variant_id] = entry
                    continue
                long_packets = len(bench.metrics.probe_packets(long_enc))
                entry["encoded_kbps_long"] = round(
                    8.0 * sum(p["size"] for p in bench.metrics.probe_packets(long_enc))
                    / (frames_long / float(COST_PRESET[2])) / 1000.0, 1
                )
                entry["long_packets"] = long_packets
                entry["encode"] = {
                    "short": slim_result(enc_short),
                    "long": slim_result(enc_long),
                    **marginal(enc_short, enc_long, frames_short, frames_long),
                }

                def decode_cmd(path, hw, loop):
                    cmd = ["ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-y"]
                    if hw:
                        cmd += ["-hwaccel", "videotoolbox"]
                    if loop:
                        cmd += ["-stream_loop", str(loop)]
                    return cmd + ["-i", path, "-pix_fmt", "yuv420p", "-f", "null", "-"]

                dec_sw_short = bench.run_measured(decode_cmd(short_enc, False, 0))
                dec_sw_long = bench.run_measured(decode_cmd(short_enc, False, COST_LOOP))
                entry["decode_sw"] = {
                    "short": slim_result(dec_sw_short),
                    "long": slim_result(dec_sw_long),
                    **marginal(dec_sw_short, dec_sw_long, frames_short, frames_long),
                }
                if variant.get("measure_hw_decode"):
                    dec_hw_short = bench.run_measured(decode_cmd(short_enc, True, 0))
                    dec_hw_long = bench.run_measured(decode_cmd(short_enc, True, COST_LOOP))
                    if dec_hw_short["returncode"] != 0 or dec_hw_long["returncode"] != 0:
                        entry["decode_hw"] = {"error": (dec_hw_short["stderr"] or dec_hw_long["stderr"])[-400:]}
                    else:
                        entry["decode_hw"] = {
                            "short": slim_result(dec_hw_short),
                            "long": slim_result(dec_hw_long),
                            **marginal(dec_hw_short, dec_hw_long, frames_short, frames_long),
                        }
            finally:
                for path in (short_enc, long_enc):
                    if os.path.exists(path):
                        os.remove(path)
            results[variant_id] = entry
    finally:
        for path in (ref_y4m, meta.get("ref_png")):
            if path and os.path.exists(path):
                os.remove(path)
        meta_path = ref_y4m.replace(".y4m", ".meta.json") if ref_y4m else None
        if meta_path and os.path.exists(meta_path):
            os.remove(meta_path)
    return results


def generate_report(data, out_path):
    env = data.get("environment", {})
    rows = [r for r in data.get("results", []) if r.get("status") == "ok"]
    variants = [v["id"] for v in bench.HARDWARE_VARIANTS]
    out = []
    a = out.append

    a("# macOS hardware encoder measurements (VideoToolbox H.264/HEVC)")
    a("")
    a(f"Generated by `scripts/screen-quality/hardware_encoders.py` on {env.get('captured_at', 'unknown')}.")
    a("")
    a("## Environment and reproduce commands")
    a("")
    a(f"- Host: {env.get('cpu')} / {env.get('machine')} / {env.get('platform')}")
    a(f"- ffmpeg: {env.get('ffmpeg')}")
    a(f"- libvpx: {env.get('libvpx')}; Python {env.get('python')}; VMAF v1: `{env.get('vmaf_v1_model')}`; tesseract: {env.get('tesseract')}")
    hw = env.get("hardware", {})
    a("")
    a("```sh")
    a("python3 scripts/screen-quality/hardware_encoders.py \\")
    a("  --out .scratch/screen-share/baseline/hardware-encoders.json \\")
    a("  --md .scratch/screen-share/baseline/hardware-encoders.md")
    a("```")
    a("")
    a("## Method")
    a("")
    a("- Fixtures and metrics are the existing `fixtures.py` / `bench.py` harness: 7 deterministic UI fixtures, 2 s (60/30 frames), four presets (1080p/720p at 15/30 fps), production preset bitrates 1600/2400/900/1400 kbit/s, VMAF v1, SSIM/PSNR, OCR CER, text-region luma MAE.")
    a("- Hardware variants: `h264_videotoolbox` and `hevc_videotoolbox` with `-realtime true -allow_sw 0 -prio_speed 1 -g 150 -pix_fmt yuv420p`, average-bitrate mode (`-b:v` + `-maxrate` + `-bufsize`); no software fallback. Software reference rows come from the existing baseline and the cost probe.")
    a("- Decode: software decode (`ffmpeg` default) writes Y4M and is used for quality metrics; hardware decode uses `-hwaccel videotoolbox` and is timed on the same clip. Both include ffmpeg process startup.")
    a("- Steady-state cost probe: 1080p30 `video` fixture encoded/decoded for 2 s (60 frames) and 5× looped (`-stream_loop 4`, 300 frames) to a null muxer for decode; marginal ms/frame is the slope across 60→300 frames (process startup removed).")
    a("- Rate-control probe: 1080p30 hardware encode-only achieved bitrate at 1×, 4× and 16× the 2400 kbit/s preset target.")
    a("")
    a("## Encoder availability, linkage, and package evidence")
    a("")
    a("```text")
    a(hw.get("ffmpeg_encoder_lines", "").strip() or "(no videotoolbox encoder lines)")
    a(hw.get("ffmpeg_hwaccels", "").strip() or "(no hwaccels)")
    a("```")
    a("")
    if hw.get("libavcodec_videotoolbox_link"):
        a("`libavcodec` VideoToolbox linkage:")
        a("```text")
        a(hw["libavcodec_videotoolbox_link"].strip())
        a("```")
    if hw.get("voice_client_link"):
        a("Current app binary linkage:")
        a("```text")
        a(hw["voice_client_link"].strip())
        a("```")
    sizes = hw.get("package_sizes") or {}
    if sizes:
        a("Measured binary/library sizes:")
        a("")
        a("| Component | Path | Bytes | MiB |")
        a("|---|---|---:|---:|")
        for name, info in sizes.items():
            a(f"| {name} | `{info['path']}` | {info['bytes']} | {info['bytes'] / 1048576.0:.2f} |")
        a("")
    if hw.get("latest_dist_zip"):
        z = hw["latest_dist_zip"]
        a(f"Latest existing distribution zip: `{z['path']}` — {z['bytes']} bytes ({z['bytes'] / 1048576.0:.2f} MiB); not rebuilt for this measurement.")
        a("")
    a("Runtime/packaging caveats: VideoToolbox is a system framework, so no encoder dylib is added to the bundle; the existing app already links `libmpv` (which links `libavcodec` with VideoToolbox) and `libvpx`. The app/server currently implement VP8 only (VP8 RTP payload/packetizer/SDP media registration); H.264/HEVC would additionally need codec negotiation, RTP packetization/depacketization, keyframe detection, and an encoder integration path. AVC/HEVC patent-pool licensing is undecided (out of scope here).")
    a("")
    a("## Results: production presets")
    a("")
    for width, height, fps in PRESETS:
        preset_rows = [
            r for r in rows
            if (r["width"], r["height"], r["fps"]) == (width, height, fps)
        ]
        if not preset_rows:
            continue
        target = bench.PRESET_KBPS[(width, height, fps)]
        a(f"### {width}x{height}@{fps} (target {target} kbit/s)")
        a("")
        a("| Variant | n | Achieved kbps mean (range) | VMAF mean / min | SSIM mean | OCR CER mean / max | Text MAE | Encode wall ms/f mean / max | Encode CPU ms/f | Encode CPU % | Decode sw ms/f | Decode hw ms/f |")
        a("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
        for variant_id in variants:
            vrows = [r for r in preset_rows if r["variant"] == variant_id]
            if not vrows:
                continue
            kbps = [r["bitrate"]["encoded_kbps"] for r in vrows]
            a(
                f"| {VARIANT_SHORT[variant_id]} | {len(vrows)} | "
                f"{fmt(mean(kbps), '.0f')} ({fmt(min(kbps), '.0f')}–{fmt(max(kbps), '.0f')}) | "
                f"{fmt(mean([vmaf_val(r) for r in vrows]))} / {fmt(minval([vmaf_val(r) for r in vrows]))} | "
                f"{fmt(mean([ssim_val(r) for r in vrows]), '.4f')} | "
                f"{fmt(mean([cer_val(r) for r in vrows]), '.3f')} / {fmt(maxval([cer_val(r) for r in vrows]), '.3f')} | "
                f"{fmt(mean([mae_val(r) for r in vrows]), '.2f')} | "
                f"{fmt(mean([encode_wall_ms(r) for r in vrows]))} / {fmt(maxval([encode_wall_ms(r) for r in vrows]))} | "
                f"{fmt(mean([encode_cpu_ms(r) for r in vrows]))} | "
                f"{fmt(mean([encode_cpu_percent(r) for r in vrows]))} | "
                f"{fmt(mean([decode_ms(r, 'decode') for r in vrows]))} | "
                f"{fmt(mean([decode_ms(r, 'decode_hw') for r in vrows]))} |"
            )
        a("")

    for width, height, fps in [(1920, 1080, 30), (1280, 720, 30)]:
        preset_rows = [
            r for r in rows
            if (r["width"], r["height"], r["fps"]) == (width, height, fps)
        ]
        if not preset_rows:
            continue
        a(f"### Per-fixture detail — {width}x{height}@{fps}")
        a("")
        a("| Fixture | H.264 achieved / VMAF / CER | HEVC achieved / VMAF / CER | H.264 enc wall ms/f | HEVC enc wall ms/f | H.264 dec sw / hw ms/f | HEVC dec sw / hw ms/f |")
        a("|---|---|---|---:|---:|---:|---:|")
        for fixture in fixtures.FIXTURE_NAMES:
            cells = []
            encs = []
            decs = []
            for variant_id in variants:
                row = next(
                    (r for r in preset_rows
                     if r["fixture"] == fixture and r["variant"] == variant_id),
                    None,
                )
                if row is None:
                    cells.append("—")
                    encs.append("—")
                    decs.append("—")
                    continue
                cells.append(
                    f"{fmt(row['bitrate']['encoded_kbps'], '.0f')}k / "
                    f"{fmt(vmaf_val(row), '.1f')} / {fmt(cer_val(row), '.3f')}"
                )
                encs.append(fmt(encode_wall_ms(row)))
                decs.append(
                    f"{fmt(decode_ms(row, 'decode'))} / {fmt(decode_ms(row, 'decode_hw'))}"
                )
            a(f"| {fixture} | {cells[0]} | {cells[1]} | {encs[0]} | {encs[1]} | {decs[0]} | {decs[1]} |")
        a("")

    probe = data.get("rate_control_probe") or {}
    if probe:
        a("## VideoToolbox rate-control response (1080p30)")
        a("")
        a("Encode-only achieved bitrate at 1×, 4×, and 16× the 2400 kbit/s preset target (the 1× row is the full measured clip; higher targets are encode-only probes).")
        a("")
        a("| Fixture | H.264 2400 → 9600 → 38400 kbit/s target | HEVC 2400 → 9600 → 38400 kbit/s target |")
        a("|---|---|---|")
        for fixture in fixtures.FIXTURE_NAMES:
            cells = []
            for variant_id in ["h264_videotoolbox", "hevc_videotoolbox"]:
                entry = probe.get(f"{fixture}|{variant_id}")
                if not entry:
                    cells.append("—")
                    continue
                vals = []
                for mult in RATE_PROBE_MULTIPLIERS:
                    p = entry["targets"].get(f"{mult}x") or {}
                    vals.append(fmt(p.get("achieved_kbps"), ".0f"))
                cells.append(" / ".join(vals) + " kbit/s")
            a(f"| {fixture} | {cells[0]} | {cells[1]} |")
        a("")
        a("VideoToolbox average-bitrate mode undershoots configured targets on these fixtures: raising the target 16× (to 38.4 Mbit/s) does not reach the 2400 kbit/s preset on most fixtures. Achieved bitrate is the comparable quantity; equal-bitrate VP8/VP9 comparisons must match achieved bitrate, not configured target.")
        a("")

    cost = data.get("cost_probe") or {}
    if cost:
        a("## Steady-state encode/decode cost probe (1080p30 `video` fixture, 60 → 300 frames)")
        a("")
        a("Marginal ms/frame is `(wall_300 - wall_60) / 240`, removing ffmpeg/session startup. Decode is to a null muxer; encode/decode CPU is ffmpeg child CPU (software decode uses multiple threads, so CPU ms/f can exceed wall ms/f); it excludes dedicated media-engine work but includes process/scheduling overhead.")
        a("")
        a("| Variant | Encode wall ms/f | Encode CPU ms/f | Encode startup ms est | Decode sw wall ms/f | Decode sw CPU ms/f | Decode hw wall ms/f | Decode hw CPU ms/f | 300-frame achieved kbps |")
        a("|---|---:|---:|---:|---:|---:|---:|---:|---:|")
        for variant_id in COST_VARIANTS:
            entry = cost.get(variant_id)
            if not entry:
                continue
            enc = entry.get("encode") or {}
            sw = entry.get("decode_sw") or {}
            hw = entry.get("decode_hw") or {}
            a(
                f"| {VARIANT_SHORT[variant_id]} | "
                f"{fmt(enc.get('wall_ms_per_frame'), '.2f')} | {fmt(enc.get('cpu_ms_per_frame'), '.2f')} | "
                f"{fmt(enc.get('startup_wall_ms_estimate'), '.0f')} | "
                f"{fmt(sw.get('wall_ms_per_frame'), '.2f')} | {fmt(sw.get('cpu_ms_per_frame'), '.2f')} | "
                f"{fmt(hw.get('wall_ms_per_frame'), '.2f') if hw and not hw.get('error') else 'n/a'} | "
                f"{fmt(hw.get('cpu_ms_per_frame'), '.2f') if hw and not hw.get('error') else 'n/a'} | "
                f"{fmt(entry.get('encoded_kbps_long'), '.0f')} |"
            )
        a("")
        a("Note: software H.264/HEVC decode was faster than `-hwaccel videotoolbox` on this host/clip (hardware decode adds session setup and download/copy overhead at 1080p). Hardware decode's measured advantage is low CPU inside the ffmpeg process, not lower wall time here.")
        a("")

    a("## Limitations and unmeasured items")
    a("")
    a("- Host: single Apple M5 macOS arm64 machine, ffmpeg CLI 9.1 with Homebrew libavcodec; the app uses libmpv/libvpx directly, so ffmpeg CLI timing stands in for encoder cost, not the app's pipeline.")
    a("- 2 s deterministic fixtures and one synthetic 1080p30 motion clip; no live capture, no network/RTP, no multi-viewer, no 4K/60, HDR/wide-gamut, 4:4:4, or 10-bit.")
    a("- Power (SoC/package) was not measured: `sudo -n powermetrics -n 1 -i 500 --samplers cpu_power` requires a password on this host; CPU time and wall time are reported instead.")
    a("- `-constant_bit_rate true` (macOS 13+) and quality mode (`-q:v`) were spot-checked manually (e.g. editor 720p30: average-bitrate 169 kbit/s vs constant_bit_rate 156 kbit/s vs `-q:v 100` 256 kbit/s); the harness uses average-bitrate mode only. Rate-control behavior likely differs across macOS/hardware generations and content.")
    a("- Equal-achieved-bitrate hardware-vs-software RD comparison was not run; hardware rows report VMAF/SSIM/OCR at the hardware encoder's own achieved bitrate. The separate VP8-vs-VP9 equal-achieved-bitrate sweep is in `codec-sweep.md`.")
    a("- Windows Media Foundation / Linux VAAPI/NVENC and packaged size across platforms, AVC/HEVC patent licensing, and production RTP/SDP integration are unmeasured/unresolved and not changed here.")
    a("")
    a("## Result files")
    a("- `hardware-encoders.json` — raw per-clip rows, cost/rate probes, environment, linkage/size evidence, reference OCR.")
    a("- `hardware-encoders.md` — this report.")
    a("- `codec-sweep.md` — equal-achieved-bitrate VP8 screen vs VP9 screen/default comparison.")
    a("")
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    with open(out_path, "w") as f:
        f.write("\n".join(out) + "\n")
    return out_path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=".scratch/screen-share/baseline/hardware-encoders.json")
    parser.add_argument("--md", default=".scratch/screen-share/baseline/hardware-encoders.md")
    parser.add_argument("--work", default=tempfile.mkdtemp(prefix="screen-hardware-"))
    parser.add_argument("--fixtures", default=",".join(fixtures.FIXTURE_NAMES))
    parser.add_argument("--seconds", type=float, default=2.0)
    parser.add_argument("--resume", action="store_true")
    parser.add_argument("--keep-work", action="store_true")
    parser.add_argument("--report-only", action="store_true")
    args = parser.parse_args()

    if args.report_only:
        with open(args.out) as f:
            data = json.load(f)
        generate_report(data, args.md)
        print(f"wrote {args.md}")
        return

    os.makedirs(args.work, exist_ok=True)
    names = [n for n in args.fixtures.split(",") if n]
    model_path = bench.metrics.find_vmaf_v1_model()
    variants = bench.HARDWARE_VARIANTS
    data = {
        "schema": 1,
        "kind": "screen-hardware-encoder-measurement",
        "environment": environment_info(),
        "method": {
            "presets": [{"width": w, "height": h, "fps": f, "target_kbps": bench.PRESET_KBPS[(w, h, f)]} for w, h, f in PRESETS],
            "variants": [{"id": v["id"], "description": v["description"]} for v in variants],
            "encode_settings": "videotoolbox realtime, allow_sw=0, prio_speed=1, average-bitrate mode b:v/maxrate/bufsize, gop 150, yuv420p; 2 s clips",
            "decode": "software ffmpeg decode to Y4M for metrics/timing; -hwaccel videotoolbox decode timed on same clip",
            "cost_probe": {
                "fixture": COST_FIXTURE,
                "preset": list(COST_PRESET),
                "target_kbps": bench.PRESET_KBPS[COST_PRESET],
                "frames_short": 60,
                "frames_long": 300,
                "decode_output": "null muxer, -pix_fmt yuv420p",
                "note": "marginal ms/frame = slope over 60->300 frames; excludes process/session startup",
            },
            "rate_control_probe": {
                "preset": list(RATE_PROBE_PRESET),
                "multipliers": RATE_PROBE_MULTIPLIERS,
                "note": "encode-only achieved bitrate at 1x/4x/16x of the 2400 kbit/s preset target",
            },
        },
        "reference_ocr": {},
        "results": [],
        "rate_control_probe": {},
        "cost_probe": {},
        "errors": [],
    }
    if args.resume and os.path.exists(args.out):
        with open(args.out) as f:
            previous = json.load(f)
        if previous.get("schema") == 1:
            for key in ("results", "reference_ocr", "errors", "environment", "rate_control_probe", "cost_probe"):
                if key in previous:
                    data[key] = previous[key]
            print(f"resume: {len(data['results'])} existing rows from {args.out}")

    done = {row_key(r) for r in data["results"] if r.get("status") == "ok"}
    tmpdir = os.path.realpath(tempfile.mkdtemp(prefix="sq-hw-metrics-"))
    try:
        for width, height, fps in PRESETS:
            base_kbps = bench.PRESET_KBPS[(width, height, fps)]
            for name in names:
                meta = fixtures.render_fixture(name, width, height, fps, args.seconds, args.work)
                ref_y4m = meta["y4m"]
                fixture_key = f"{name}_{width}x{height}_{fps}fps"
                if fixture_key not in data["reference_ocr"]:
                    data["reference_ocr"][fixture_key] = bench.ocr_for_file(
                        meta["ref_png"], meta["ocr_regions"], tmpdir, extract_from_y4m=False
                    )
                    bench.save_results(args.out, data)
                try:
                    for variant in variants:
                        key = (name, width, height, fps, variant["id"], args.seconds)
                        row = None
                        if args.resume and key in done:
                            row = next(
                                (r for r in data["results"] if row_key(r) == key and r.get("status") == "ok"),
                                None,
                            )
                            if row is not None:
                                print(f"skip done {name} {width}x{height}@{fps} {variant['id']}")
                        if row is None:
                            print(f"run {name} {width}x{height}@{fps} {variant['id']} target={base_kbps}k", flush=True)
                            row = bench.benchmark_clip(
                                meta, variant, base_kbps, 1.0, ref_y4m, args.work, model_path, tmpdir
                            )
                            if row.get("status") != "ok":
                                data["errors"].append(
                                    {
                                        "key": list(key),
                                        "status": row.get("status"),
                                        "error": row.get("error"),
                                    }
                                )
                            data["results"].append(row)
                            bench.save_results(args.out, data)
                            if row.get("status") == "ok":
                                q = row.get("quality") or {}
                                print(
                                    f"  ok achieved={row['bitrate']['encoded_kbps']}k "
                                    f"enc={row['encode']['wall_s']}s cpu={row['encode']['cpu_s']}s "
                                    f"vmaf={(q.get('vmaf_v1') or {}).get('mean')} "
                                    f"cer={(row.get('ocr') or {}).get('cer')} "
                                    f"dec_hw={(row.get('decode_hw') or {}).get('wall_s')}",
                                    flush=True,
                                )
                            else:
                                print(f"  {row.get('status')}: {row.get('error')}", flush=True)
                                continue
                            done.add(key)

                        if (width, height, fps) == RATE_PROBE_PRESET:
                            probe_key = f"{name}|{variant['id']}"
                            if probe_key not in data["rate_control_probe"]:
                                targets = {
                                    "1x": {
                                        "target_kbps": base_kbps,
                                        "achieved_kbps": row["bitrate"]["encoded_kbps"] if row.get("status") == "ok" else None,
                                    }
                                }
                                for mult in RATE_PROBE_MULTIPLIERS:
                                    if mult == 1:
                                        continue
                                    target = int(round(base_kbps * mult))
                                    kbps, error = bench.encode_probe_kbps(
                                        variant, target, ref_y4m, meta["frames"] / float(fps), args.work
                                    )
                                    targets[f"{mult}x"] = {
                                        "target_kbps": target,
                                        "achieved_kbps": kbps,
                                        "error": error,
                                    }
                                data["rate_control_probe"][probe_key] = {
                                    "fixture": name,
                                    "width": width,
                                    "height": height,
                                    "fps": fps,
                                    "variant": variant["id"],
                                    "targets": targets,
                                }
                                bench.save_results(args.out, data)
                finally:
                    for path in (ref_y4m, meta.get("ref_png")):
                        if path and os.path.exists(path):
                            os.remove(path)
                    meta_path = ref_y4m.replace(".y4m", ".meta.json") if ref_y4m else None
                    if meta_path and os.path.exists(meta_path):
                        os.remove(meta_path)

        print("cost probe ...", flush=True)
        data["cost_probe"] = run_cost_probe(args.work)
        bench.save_results(args.out, data)
    finally:
        shutil.rmtree(tmpdir, ignore_errors=True)
        if not args.keep_work:
            shutil.rmtree(args.work, ignore_errors=True)
    data["environment"]["captured_at"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
    bench.save_results(args.out, data)
    generate_report(data, args.md)
    print(f"wrote {args.out} ({len(data['results'])} rows, {len(data['errors'])} errors) and {args.md}")


if __name__ == "__main__":
    main()
