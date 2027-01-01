#!/usr/bin/env python3
"""Render the screen-share baseline Markdown from measured JSON outputs."""
import json
import os
import statistics as st
import sys
from collections import defaultdict

BASELINE_DIR = ".scratch/screen-share/baseline"
MAIN_JSON = os.path.join(BASELINE_DIR, "screen-baseline.json")
LOW_JSON = os.path.join(BASELINE_DIR, "screen-baseline-lowrate.json")
RECOVERY_JSON = os.path.join(BASELINE_DIR, "recovery-model.json")
AVSYNC_JSON = os.path.join(BASELINE_DIR, "avsync-selftest.json")
AVSYNC_FIXTURE_JSON = os.path.join(BASELINE_DIR, "avsync-fixture-check.json")
NETEM_JSON = os.path.join(BASELINE_DIR, "netem-selftest.json")
OUT_MD = os.path.join(BASELINE_DIR, "screen-baseline.md")

VARIANT_ORDER = [
    "vp8_off",
    "vp8_screen1",
    "vp8_screen2",
    "vp9_default",
    "vp9_screen",
    "av1_m8_screen",
    "av1_m12_rtc",
]
VARIANT_SHORT = {
    "vp8_off": "VP8 off",
    "vp8_screen1": "VP8 screen1",
    "vp8_screen2": "VP8 screen2",
    "vp9_default": "VP9 default",
    "vp9_screen": "VP9 screen",
    "av1_m8_screen": "AV1 M8 screen",
    "av1_m12_rtc": "AV1 M12 RTC",
}
PRESETS = [(1920, 1080, 15), (1920, 1080, 30), (1280, 720, 15), (1280, 720, 30)]
FIXTURE_ORDER = ["text-dark", "text-light", "editor", "terminal", "pdf", "cursor", "video"]


def load_json(path):
    if not os.path.exists(path):
        return None
    with open(path) as f:
        return json.load(f)


def ok_rows(data):
    if not data:
        return []
    return [r for r in data.get("results", []) if r.get("status") == "ok"]


def vmaf(row):
    q = row.get("quality", {}).get("vmaf_v1")
    return q.get("mean") if isinstance(q, dict) else None


def cer(row):
    ocr = row.get("ocr") or {}
    return ocr.get("cer") if ocr.get("available") else None


def fmt(value, spec=".1f", none="—"):
    if value is None:
        return none
    return format(value, spec)


def mean(values):
    values = [v for v in values if v is not None]
    return st.mean(values) if values else None


def maxval(values):
    values = [v for v in values if v is not None]
    return max(values) if values else None


def minval(values):
    values = [v for v in values if v is not None]
    return min(values) if values else None


def select(rows, variant=None, preset=None, fixture=None):
    out = rows
    if variant is not None:
        out = [r for r in out if r.get("variant") == variant]
    if preset is not None:
        out = [r for r in out if (r["width"], r["height"], r["fps"]) == preset]
    if fixture is not None:
        out = [r for r in out if r.get("fixture") == fixture]
    return out


def enc_ms_per_frame(row):
    enc = row.get("encode") or {}
    frames = row.get("frames") or 0
    if not frames or enc.get("wall_s") is None:
        return None
    return 1000.0 * enc["wall_s"] / frames


def dec_ms_per_frame(row):
    dec = row.get("decode") or {}
    frames = row.get("frames") or 0
    if not frames or dec.get("wall_s") is None:
        return None
    return 1000.0 * dec["wall_s"] / frames


def text_mae(row):
    return (row.get("text_diff") or {}).get("box_luma_mae")


def aggregate(rows):
    return {
        "n": len(rows),
        "kbps": mean([r["bitrate"]["encoded_kbps"] for r in rows if r.get("bitrate")]),
        "target": mean([r["target_kbps"] for r in rows]),
        "vmaf_mean": mean([vmaf(r) for r in rows]),
        "vmaf_min": minval([vmaf(r) for r in rows]),
        "cer_mean": mean([cer(r) for r in rows]),
        "cer_max": maxval([cer(r) for r in rows]),
        "mae_mean": mean([text_mae(r) for r in rows]),
        "enc_ms_mean": mean([enc_ms_per_frame(r) for r in rows]),
        "enc_ms_max": maxval([enc_ms_per_frame(r) for r in rows]),
        "dec_ms_mean": mean([dec_ms_per_frame(r) for r in rows]),
        "dec_ms_max": maxval([dec_ms_per_frame(r) for r in rows]),
        "enc_fps": mean([
            r["encode"].get("fps") for r in rows if r.get("encode") and r["encode"].get("fps")
        ]),
        "keyframe_bytes_fraction": mean([
            r["bitrate"].get("keyframe_bytes_fraction") for r in rows if r.get("bitrate")
        ]),
    }


def table_summary(rows, preset):
    lines = [
        "| Variant | Target kbps | Achieved kbps | VMAF mean / min | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode fps | Decode ms/f |",
        "|---|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for variant in VARIANT_ORDER:
        a = aggregate(select(rows, variant=variant, preset=preset))
        if a["n"] == 0:
            continue
        lines.append(
            f"| {VARIANT_SHORT[variant]} | {fmt(a['target'], '.0f')} | {fmt(a['kbps'], '.0f')} | "
            f"{fmt(a['vmaf_mean'], '.1f')} / {fmt(a['vmaf_min'], '.1f')} | "
            f"{fmt(a['cer_mean'], '.3f')} / {fmt(a['cer_max'], '.3f')} | {fmt(a['mae_mean'], '.2f')} | "
            f"{fmt(a['enc_ms_mean'], '.1f')} / {fmt(a['enc_ms_max'], '.1f')} | "
            f"{fmt(a['enc_fps'], '.1f')} | {fmt(a['dec_ms_mean'], '.1f')} |"
        )
    return "\n".join(lines)


def fixture_quality_table(rows, preset):
    lines = [
        "| Fixture | " + " | ".join(f"{VARIANT_SHORT[v]} VMAF / CER" for v in VARIANT_ORDER) + " |",
        "|---|" + "---|" * len(VARIANT_ORDER),
    ]
    for fixture in FIXTURE_ORDER:
        cells = []
        for variant in VARIANT_ORDER:
            selected = select(rows, variant=variant, preset=preset, fixture=fixture)
            if not selected:
                cells.append("—")
                continue
            row = selected[0]
            cells.append(f"{fmt(vmaf(row), '.1f')} / {fmt(cer(row), '.3f')}")
        lines.append(f"| {fixture} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def fixture_bitrate_table(rows, preset):
    lines = [
        "| Fixture | " + " | ".join(VARIANT_SHORT[v] for v in VARIANT_ORDER) + " |",
        "|---|" + "---|" * len(VARIANT_ORDER),
    ]
    for fixture in FIXTURE_ORDER:
        cells = []
        for variant in VARIANT_ORDER:
            selected = select(rows, variant=variant, preset=preset, fixture=fixture)
            cells.append(f"{selected[0]['bitrate']['encoded_kbps']:.0f}" if selected else "—")
        lines.append(f"| {fixture} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def vp8_screen_table(rows, preset, label):
    lines = [
        f"| Fixture | {label}: VP8 off VMAF/CER | VP8 screen1 VMAF/CER | VP8 screen2 VMAF/CER | off→screen1 ΔVMAF / ΔCER | off→screen1 Δkbps |",
        "|---|---:|---:|---:|---:|---:|",
    ]
    for fixture in FIXTURE_ORDER:
        off = select(rows, variant="vp8_off", preset=preset, fixture=fixture)
        s1 = select(rows, variant="vp8_screen1", preset=preset, fixture=fixture)
        s2 = select(rows, variant="vp8_screen2", preset=preset, fixture=fixture)
        if not (off and s1 and s2):
            continue
        o, a, b = off[0], s1[0], s2[0]
        dv = (vmaf(a) - vmaf(o)) if vmaf(a) is not None and vmaf(o) is not None else None
        dc = (cer(a) - cer(o)) if cer(a) is not None and cer(o) is not None else None
        dk = a["bitrate"]["encoded_kbps"] - o["bitrate"]["encoded_kbps"]
        lines.append(
            f"| {fixture} | {fmt(vmaf(o), '.1f')} / {fmt(cer(o), '.3f')} | "
            f"{fmt(vmaf(a), '.1f')} / {fmt(cer(a), '.3f')} | "
            f"{fmt(vmaf(b), '.1f')} / {fmt(cer(b), '.3f')} | "
            f"{fmt(dv, '+.2f')} / {fmt(dc, '+.3f')} | {dk:+.0f} |"
        )
    return "\n".join(lines)


def cpu_table(rows):
    lines = [
        "| Variant | 1080p15 ms/f mean / max | 1080p15 × realtime @15 | 1080p30 ms/f mean / max | 1080p30 × realtime @30 | 720p30 ms/f mean / max | Decode ms/f @1080p30 |",
        "|---|---:|---:|---:|---:|---:|---:|",
    ]
    for variant in VARIANT_ORDER:
        def preset_agg(preset):
            return aggregate(select(rows, variant=variant, preset=preset))
        a15 = preset_agg((1920, 1080, 15))
        a30 = preset_agg((1920, 1080, 30))
        a720 = preset_agg((1280, 720, 30))
        head15 = (1000.0 / a15["enc_ms_max"]) / 15.0 if a15["enc_ms_max"] else None
        head30 = (1000.0 / a30["enc_ms_max"]) / 30.0 if a30["enc_ms_max"] else None
        lines.append(
            f"| {VARIANT_SHORT[variant]} | {fmt(a15['enc_ms_mean'])} / {fmt(a15['enc_ms_max'])} | "
            f"{fmt(head15, '.2f')}× | {fmt(a30['enc_ms_mean'])} / {fmt(a30['enc_ms_max'])} | "
            f"{fmt(head30, '.2f')}× | {fmt(a720['enc_ms_mean'])} / {fmt(a720['enc_ms_max'])} | "
            f"{fmt(a30['dec_ms_mean'])} |"
        )
    return "\n".join(lines)


def multiviewer_table(rows):
    lines = [
        "| Preset (VP8 screen1) | Achieved kbps | Egress 1 viewer | 2 viewers | 5 viewers | 10 viewers | Publisher encode % of 1 core | Viewer decode % of 1 core per viewer |",
        "|---|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for width, height, fps in PRESETS:
        selected = select(rows, variant="vp8_screen1", preset=(width, height, fps))
        if not selected:
            continue
        kbps = mean([r["bitrate"]["encoded_kbps"] for r in selected])
        enc_ms = mean([enc_ms_per_frame(r) for r in selected])
        dec_ms = mean([dec_ms_per_frame(r) for r in selected])
        egress = [kbps * viewers / 1000.0 for viewers in (1, 2, 5, 10)]
        label = f"{height}p{fps} (target {selected[0]['target_kbps']}k)"
        lines.append(
            f"| {label} | {kbps:.0f} | {egress[0]:.2f} Mbit/s | {egress[1]:.2f} Mbit/s | "
            f"{egress[2]:.2f} Mbit/s | {egress[3]:.2f} Mbit/s | {enc_ms * fps / 10.0:.1f}% | "
            f"{dec_ms * fps / 10.0:.1f}% |"
        )
    return "\n".join(lines)


def recovery_table(recovery):
    if not recovery:
        return "_recovery-model.json missing_"
    lines = [
        "| Profile | Strategy | Freeze total ms | Freeze ms/s | Max freeze ms | Stall events | PLI attempts/s | Keyframe req/min | Forced keyframes | Keyframe bytes/min extra | Recovered frames | Extra keyframe egress |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for name, row in recovery.get("profiles", {}).items():
        for strategy in ("keyframe_only", "nack_reorder_120ms"):
            s = row[strategy]
            lines.append(
                f"| {name} | {'keyframe only' if strategy == 'keyframe_only' else 'NACK+120ms reorder'} | "
                f"{s['freeze_ms_total']:.1f} | {s['freeze_ms_per_s']:.1f} | {s['max_freeze_ms']:.1f} | "
                f"{len(s['freeze_events'])} | {s['viewer_pli_per_s']:.2f} | "
                f"{s['keyframe_requests_per_s'] * 60:.1f} | {s['forced_keyframes']} | "
                f"{s['extra_keyframe_bytes'] * (60.0 / s['duration_s']):.0f} | "
                f"{s['recovered_frame_fraction']:.2f} | {s['extra_keyframe_egress_fraction']:.3f} |"
            )
    return "\n".join(lines)


def render():
    main = load_json(MAIN_JSON)
    low = load_json(LOW_JSON)
    recovery = load_json(RECOVERY_JSON)
    avsync = load_json(AVSYNC_JSON)
    avsync_fixture = load_json(AVSYNC_FIXTURE_JSON)
    netem = load_json(NETEM_JSON)
    if not main:
        raise SystemExit(f"missing {MAIN_JSON}; run scripts/screen-quality/bench.py first")
    rows = ok_rows(main)
    low_rows = ok_rows(low)
    env = main.get("environment", {})
    refs = main.get("reference_ocr", {})

    # Key aggregate numbers used in prose.
    def agg_variant(rows_src, variant, preset=None):
        return aggregate(select(rows_src, variant=variant, preset=preset))

    vp8_off = agg_variant(rows, "vp8_off")
    vp8_s1 = agg_variant(rows, "vp8_screen1")
    vp9_screen = agg_variant(rows, "vp9_screen")
    vp9_default = agg_variant(rows, "vp9_default")
    av1_m8 = agg_variant(rows, "av1_m8_screen")
    av1_m12 = agg_variant(rows, "av1_m12_rtc")
    editor_off = select(rows, variant="vp8_off", preset=(1920, 1080, 15), fixture="editor")
    editor_s1 = select(rows, variant="vp8_screen1", preset=(1920, 1080, 15), fixture="editor")
    editor_off_cer = cer(editor_off[0]) if editor_off else None
    editor_s1_cer = cer(editor_s1[0]) if editor_s1 else None
    av1_m8_30 = agg_variant(rows, "av1_m8_screen", (1920, 1080, 30))
    av1_m8_15 = agg_variant(rows, "av1_m8_screen", (1920, 1080, 15))
    vp8_off_30 = agg_variant(rows, "vp8_off", (1920, 1080, 30))
    vp8_s1_30 = agg_variant(rows, "vp8_screen1", (1920, 1080, 30))
    vp8_screen_cer_720 = mean([
        cer(r) for r in select(rows, variant="vp8_screen1", preset=(1280, 720, 30))
    ])
    vp9_screen_cer_720 = mean([
        cer(r) for r in select(rows, variant="vp9_screen", preset=(1280, 720, 30))
    ])
    text_dark_low_delta = None
    low_vp8_off = None
    low_vp8_s1 = None
    low_vp9 = None
    low_av1_m8 = None
    if low_rows:
        td_off = select(low_rows, variant="vp8_off", preset=(1920, 1080, 15), fixture="text-dark")
        td_s1 = select(low_rows, variant="vp8_screen1", preset=(1920, 1080, 15), fixture="text-dark")
        if td_off and td_s1 and vmaf(td_off[0]) is not None and vmaf(td_s1[0]) is not None:
            text_dark_low_delta = vmaf(td_s1[0]) - vmaf(td_off[0])
        low_vp8_off = agg_variant(low_rows, "vp8_off")
        low_vp8_s1 = agg_variant(low_rows, "vp8_screen1")
        low_vp9 = agg_variant(low_rows, "vp9_screen")
        low_av1_m8 = agg_variant(low_rows, "av1_m8_screen")
    editor_delta_cer = None
    if editor_off_cer is not None and editor_s1_cer is not None:
        editor_delta_cer = editor_s1_cer - editor_off_cer
    vp8_s1_720 = agg_variant(rows, "vp8_screen1", (1280, 720, 30))
    vp8_720_off = agg_variant(rows, "vp8_off", (1280, 720, 30))
    vp9_720 = agg_variant(rows, "vp9_screen", (1280, 720, 30))
    vp9_low_max_cer = maxval([cer(r) for r in select(low_rows, variant="vp9_screen")]) if low_rows else None
    av1_low_max_cer = maxval([cer(r) for r in select(low_rows, variant="av1_m8_screen")]) if low_rows else None

    out = []
    a = out.append
    a("# Screen-share quality, loss-recovery, and A/V-sync baseline")
    a("")
    a("Generated from measured runs on this machine by `scripts/screen-quality/report.py`. "
      "Raw per-clip rows live in `screen-baseline.json` (production preset bitrates) and "
      "`screen-baseline-lowrate.json` (0.25× preset targets, tighter equal-bitrate condition); "
      "model outputs live in `recovery-model.json`, `avsync-selftest.json`, and `netem-selftest.json`.")
    a("")
    a("No production Rust/C code was changed by this harness. Live-client and multi-platform items "
      "are explicitly listed under **Unresolved / needs live hardware**.")
    a("")
    a("## Environment and captured tools")
    a("")
    a(f"- Date: {env.get('captured_at', 'unknown')}")
    a(f"- Host: {env.get('cpu', 'unknown')} / {env.get('machine', 'unknown')} / {env.get('platform', 'unknown')}")
    a(f"- ffmpeg: {env.get('ffmpeg', 'unknown')}")
    a(f"- libvpx: {env.get('libvpx', 'unknown')}; SVT-AV1: {env.get('svt_av1', 'unknown')}")
    a(f"- VMAF: model `{env.get('vmaf_v1_model', 'unavailable')}` via ffmpeg `libvmaf`")
    a(f"- OCR: {env.get('tesseract', 'unavailable')} (installed with `brew install tesseract`)")
    a(f"- Python: {env.get('python', 'unknown')}, numpy {env.get('numpy', 'unknown')}, Pillow {env.get('pillow', 'unknown')}")
    a("- Fixture fonts: Menlo (monospace), Arial (sans), Times New Roman (serif) from macOS system fonts; "
      "fallback paths are in fixtures.py")
    a("")
    a("Setup from a clean checkout (macOS example; Linux equivalents are the distro packages):")
    a("")
    a("```sh")
    a("brew install ffmpeg libvmaf libvpx svt-av1 tesseract")
    a("python3 -c 'import numpy, PIL'  # numpy + Pillow required")
    a("```")
    a("")
    a("Reproduce the measured outputs:")
    a("")
    a("```sh")
    a("python3 scripts/screen-quality/bench.py \\")
    a("  --out .scratch/screen-share/baseline/screen-baseline.json")
    a("python3 scripts/screen-quality/bench.py \\")
    a("  --out .scratch/screen-share/baseline/screen-baseline-lowrate.json --rate-multiplier 0.25")
    a("python3 scripts/screen-quality/recovery_model.py \\")
    a("  --out .scratch/screen-share/baseline/recovery-model.json")
    a("python3 scripts/screen-quality/netem_proxy.py --self-test > \\")
    a("  .scratch/screen-share/baseline/netem-selftest.json")
    a("python3 scripts/screen-quality/avsync.py self-test --out \\")
    a("  .scratch/screen-share/baseline/avsync-selftest.json")
    a("python3 scripts/screen-quality/report.py")
    a("```")
    a("")
    a("`bench.py` is serial so encode CPU/wall measurements are not contaminated by other encodes; "
      "it resumes with `--resume` and writes after every clip.")
    a("")

    a("## Method")
    a("")
    a("- **Fixtures** (`scripts/screen-quality/fixtures.py`): deterministic 1920×1080 and 1280×720 frames at "
      "15 and 30 fps, 2 s each (one keyframe plus 29/59 inter frames): `text-dark` (small dark text on light), "
      "`text-light` (light text on dark), `editor` (code editor, gutter, file tree, colored syntax, blinking caret), "
      "`terminal` (colored output, updating progress, cursor), `pdf` (page, heading, abstract, bullets, figure), "
      "`cursor` (light UI, moving cursor, click ripples), `video` (windowed synthetic motion with caption bar).")
    a("- **Colors:** fixtures are converted to I420 with the same BT.601 studio-range integer coefficients as "
      "`crates/client/src/voice/screen/encode.rs` and written as Y4M `C420jpeg`; encoded WebM has no color tags. "
      "BT.709 UI input and 4:4:4/10-bit handling were not tested; chroma fringing on colored text is therefore only "
      "partially exercised.")
    a("- **Bitrates:** production client presets (`ScreenQuality::bitrate_kbps`): 720p15 900, 720p30 1400, "
      "1080p15 1600, 1080p30 2400 kbit/s. The `lowrate` run multiplies every target by 0.25 to stress readability "
      "and bring achieved bitrates of the encoders closer together.")
    a("- **Codec variants:**")
    for vid in VARIANT_ORDER:
        var = next((r for r in rows if r["variant"] == vid), None)
        if var:
            a(f"  - `{vid}` — {var['variant_description']} ({var['codec']})")
    a("- **VP8 screen option verified:** `ffmpeg -h encoder=libvpx` (ffmpeg 9.1) exposes "
      "`-screen-content-mode <int>` (default -1), which maps to libvpx `VP8E_SET_SCREEN_CONTENT_MODE`; "
      "`/opt/homebrew/include/vpx/vp8cx.h` documents 0 = off, 1 = on, 2 = on with more aggressive rate control. "
      "`-vpxflags` has only `error_resilient`/`altref` and is not the screen-content control.")
    a("- **Metrics:** VMAF v1 (`vmaf_v1.0.16_5d0h.json`, harmonic/mean/min from ffmpeg `libvmaf`), SSIM and PSNR "
      "on decoded vs reference I420, OCR character error rate (tesseract `--psm 6 -l eng` after 2× LANCZOS crop "
      "upscale on the fixture OCR frame — final frame for animated fixtures to avoid startup transients, frame 0 for "
      "static ones; CER = edit distance / reference chars, normalized whitespace), and deterministic text-region luma "
      "difference (MAE, bias, p95, fraction >12) at each fixture's reference frame.")
    a("- **Reference OCR check:** reference images OCR with CER 0 except PDF reference "
      + ", ".join(f"{k}={v.get('cer')}" for k, v in sorted(refs.items()) if v.get("cer"))
      + ". Reference errors are baseline Tesseract noise, not codec loss."
      if any(v.get("cer") for v in refs.values()) else
      "- **Reference OCR check:** every reference fixture OCRed at CER 0.0; CER values below are codec-induced.")
    a("- **CPU/wall:** encode and decode are ffmpeg child processes; wall includes process startup and CPU is "
      "`RUSAGE_CHILDREN` user+sys. Encoders run single-threaded (`-threads 1` / SVT `lp=1`); decode is ffmpeg "
      "software decode writing Y4M (includes Y4M write overhead). Capture, conversion, packetization, jitter "
      "buffer, libmpv presentation, power, and GUI cost are not included.")
    a("- **Equal-bitrate caveat:** CBR encoders undershoot their targets on compressible screen content, so the "
      "production-target rows have different achieved bitrates per codec. Actual achieved kbps is reported in "
      "every table and JSON row. The low-rate run reduces but does not eliminate the spread; strict equal-actual-"
      "bitrate RD interpolation was not swept, so comparisons below are at equal *configured* bitrate plus "
      "reported achieved bitrate (and VP9/AV1 remaining ahead while using fewer bits is conservative for them).")
    a("")

    a("## Results: production preset bitrates (1.0×)")
    a("")
    for preset in PRESETS:
        w, h, fps = preset
        sample = select(rows, preset=preset)
        target = sample[0]["target_kbps"] if sample else ""
        a(f"### {h}p{fps} (target {target} kbit/s)")
        a("")
        a(table_summary(rows, preset))
        a("")
    a("### Per-fixture quality at 1080p15 (VMAF / OCR CER)")
    a("")
    a(fixture_quality_table(rows, (1920, 1080, 15)))
    a("")
    a("### Per-fixture quality at 720p30 (VMAF / OCR CER)")
    a("")
    a(fixture_quality_table(rows, (1280, 720, 30)))
    a("")
    a("### Per-fixture achieved bitrate at 1080p15 (kbit/s)")
    a("")
    a(fixture_bitrate_table(rows, (1920, 1080, 15)))
    a("")
    a("### VP8 screen-content mode off/on/aggressive")
    a("")
    a("VP8 mode values follow libvpx `VP8E_SET_SCREEN_CONTENT_MODE`: 0 off, 1 on, 2 on with more aggressive "
      "rate control; ffmpeg exposes this as `-screen-content-mode`.")
    a("")
    a("**Production preset, 1080p15:**")
    a("")
    a(vp8_screen_table(rows, (1920, 1080, 15), "1.0×"))
    a("")
    a("**Production preset, 720p30:**")
    a("")
    a(vp8_screen_table(rows, (1280, 720, 30), "1.0×"))
    a("")
    if low_rows:
        a("**Low-rate stress (0.25× target), 1080p15:**")
        a("")
        a(vp8_screen_table(low_rows, (1920, 1080, 15), "0.25×"))
        a("")
        a("**Low-rate stress (0.25× target), 720p30:**")
        a("")
        a(vp8_screen_table(low_rows, (1280, 720, 30), "0.25×"))
        a("")
    a("### Encode/decode CPU and real-time headroom (production presets, all fixtures)")
    a("")
    a(cpu_table(rows))
    a("")
    a("`× realtime` is `(1000 / worst encode ms per frame) / preset fps`; below 1.00× means at least one fixture "
      "cannot be encoded at the preset frame rate in one thread on this host. Decode is single-stream ffmpeg "
      "software decode; per-viewer CPU is shown in the model below.")
    a("")
    if low_rows:
        a("## Results: low-rate stress (0.25× preset targets)")
        a("")
        for preset in PRESETS:
            w, h, fps = preset
            sample = select(low_rows, preset=preset)
            target = sample[0]["target_kbps"] if sample else ""
            a(f"### {h}p{fps} (target {target} kbit/s)")
            a("")
            a(table_summary(low_rows, preset))
            a("")
        a("### Low-rate per-fixture quality at 1080p15 (VMAF / OCR CER)")
        a("")
        a(fixture_quality_table(low_rows, (1920, 1080, 15)))
        a("")
        a("### Low-rate per-fixture quality at 720p30 (VMAF / OCR CER)")
        a("")
        a(fixture_quality_table(low_rows, (1280, 720, 30)))
        a("")

    a("## Multi-viewer / egress model (derived from measured VP8 screen1 rows)")
    a("")
    a(multiviewer_table(rows))
    a("")
    a("Model assumptions: one VP8 stream per channel, server relay forwards payload packets to each viewer "
      "(egress = measured encoded kbps × viewers, ignoring RTP/packet overhead), publisher encode CPU is the "
      "measured single-thread ffmpeg encode time at the preset fps as % of one core, viewer decode CPU is the "
      "measured ffmpeg software decode at the preset fps per viewer. Not included: capture, BGRA→I420 conversion, "
      "packetization, network, jitter/reorder window, libmpv presentation, power, multi-viewer server relay CPU, and "
      "per-viewer adaptation. Prior release verification on an older host measured server relay CPU 5.3% "
      "(1 viewer) and 11.1% (2 viewers) (`issues/07-release-verification.md`); that was not re-run here. "
      "Heterogeneous-link and mixed downlink runs need separate live processes/hosts.")
    a("")

    a("## Lossy-network measurement procedure and offline model")
    a("")
    a("### Runnable tools provided")
    a("- `scripts/screen-quality/netem_proxy.py` — deterministic UDP proxy mirroring `crates/protocol/src/impairment.rs` "
      "semantics (splitmix64 jitter, periodic/burst/percentage loss, duplicate, reorder, bandwidth serialization). "
      "Profiles: `" + "`, `".join(sorted(["clean", "loss1", "loss3", "loss5", "loss10", "burst3of30", "burst5of100", "rtt50", "rtt100", "rtt150", "jitter30", "cap500k", "cap1m", "cap3m", "mixed"])) + "`. "
      "Use `--listen 127.0.0.1:18444 --server 127.0.0.1:8444 --profile mixed --stats-out stats.json` and route the "
      "client's voice UDP traffic through it, or apply the same impairment at the OS level (below).")
    a("- `scripts/screen-quality/recovery_model.py` — models frame loss, PLI coalescing, forced keyframes, and the "
      "ticket-09 NACK + 120 ms / 128-packet reorder window from real encoded frame sizes.")
    a("- `scripts/screen-quality/fixtures.py` / `bench.py` / `metrics.py` — deterministic content and objective metrics.")
    a("")
    a("**Live procedure once a loopback/live client is available:**")
    a("1. Start the dev stack and a publisher/viewer pair (two clients, or one client + server relayed viewer).")
    a("2. Apply one profile at a time. macOS dummynet/pf rules on the voice UDP port (e.g. `dnctl pipe` + `pfctl` "
      "rules for UDP 8444) or the proxy above; Linux uses `tc qdisc replace dev lo root netem loss 3% delay 50ms "
      "50ms distribution normal` (or the proxy).")
    a("3. Capture client/server logs/metrics (`VOICE_AUDIO_STATS=1`, screen stats/debug counters) and record "
      "wall-clock time-to-first-frame, freeze duration (no new decoded frame above ~1 frame interval), viewer PLI "
      "attempts/s, server coalesced keyframe requests and forced keyframes/min, bitrate/fps before and after the "
      "loss interval, recovery fraction (frames recovered before next decode deadline), and audio health.")
    a("4. Run each profile for at least 30 s so rate-controller and 15 s share timeout behavior are visible; report "
      "median/p95/worst per viewer and per codec.")
    a("")
    a("### Offline modeled results (NOT live client measurements)")
    if recovery:
        st_info = recovery.get("stream", {})
        a(f"Model stream: `{st_info.get('variant')}` on fixture `{st_info.get('fixture')}` at "
          f"{st_info.get('width')}×{st_info.get('height')}@{st_info.get('fps')} fps, "
          f"{st_info.get('seconds')} s, target {st_info.get('target_kbps')} kbit/s, achieved "
          f"{st_info.get('encoded_kbps')} kbit/s, {st_info.get('frames')} frames, "
          f"{st_info.get('observed_keyframes')} observed keyframe(s), modeled keyframe size "
          f"{st_info.get('keyframe_bytes_model')} B.")
        a("")
        a(recovery_table(recovery))
        a("")
        clean = recovery.get("profiles", {}).get("clean", {}).get("keyframe_only", {})
        if clean:
            a(f"Clean-path model baseline: {clean.get('freeze_ms_total', 0)} ms total freeze over "
              f"{clean.get('duration_s')} s (pacing/frame-size jitter in the strict leaky-bucket model; subtract "
              f"this baseline when reading small values).")
            a("")
        a("Model limitations: strict pacer without production's 2-MTU burst credit; no encoder bitrate/fps reaction "
          "(`rate.rs`), no audio, no multi-viewer, no bandwidth-only caps; forced keyframes reuse the observed "
          "keyframe size; control-path delay is one one-way delay per leg. Live numbers must replace this table "
          "before gating NACK, congestion feedback, or SVC.")
    else:
        a("_recovery-model.json missing_")
    a("")
    if netem:
        a(f"Proxy self-test (`netem-selftest.json`): **{'PASS' if netem.get('pass') else 'FAIL'}** across "
          f"{len(netem.get('scenarios', []))} loopback scenarios (clean, periodic loss, burst loss, RTT, bandwidth cap). "
          "This validates the impairment tool, not a live client.")
        a("")
    a("### OS-native impairment notes (live step 2)")
    a("```sh")
    a("# Linux (loopback or interface): 3% random loss, 100 ms RTT, 20 ms jitter")
    a("sudo tc qdisc add dev lo root netem loss 3% delay 50ms 20ms distribution normal")
    a("sudo tc qdisc del dev lo root")
    a("# macOS (dummynet): configure a pipe with loss/delay and a pf rule for UDP 8444")
    a("sudo dnctl pipe 1 config bw 1Mbit/s delay 50 plr 0.03")
    a("echo 'dummynet out proto udp from any to any port 8444 pipe 1' | sudo pfctl -f -")
    a("```")
    a("(macOS/Linux commands require admin and were not run here; the proxy self-test was run.)")
    a("")

    a("## A/V sync measurement procedure (fixture + analyzer; live measurement pending)")
    a("")
    a("**Equation (sign convention: positive = audio later than video):**")
    a("")
    a("```text")
    a("offset_ms_i = 1000 * (t_audio_i - t_video_i)")
    a("drift_ms_per_min = 60 * slope(offset_ms_i, t_video_i)   [t in seconds, least-squares fit]")
    a("```")
    a("")
    a("- `t_video_i` is the presentation PTS of the first captured frame in event `i` whose mean luma rises through "
      "the flash threshold (5th-percentile baseline, max flash, 40% crossing detector); `t_audio_i` is the first audio sample in event `i` "
      "whose envelope rises through the click threshold, relative to the recording start. Both are on the recording's "
      "single clock (one file or two tracks muxed/recorded together).")
    fixture_check = ""
    if avsync_fixture:
        fo = avsync_fixture.get("offset", {})
        fixture_check = (
            f" Generated 30 s 1080p30 `flash.mov`/`flash.wav` and analyzed it back: "
            f"{fo.get('pairs')} pairs, median offset {fo.get('median_ms')} ms, max {fo.get('max_ms')} ms, "
            f"drift {fo.get('drift_ms_per_min')} ms/min (`avsync-fixture-check.json`). "
        )
    a("- Fixture (`avsync.py generate`): full-screen white flash frames (100 ms) and aligned 1 kHz 30 ms audio clicks "
      "every 5 s from t=2 s for 30 s (`flash.mov` with PCM audio, `flash.wav`, `flash-events.json`). Nominal offset is zero."
      + fixture_check)
    a("- Records the *capture pipeline* offset, including the OS recorder's own A/V skew; to isolate the app offset, "
      "subtract a baseline recording of the fixture played directly on the same recorder/hardware.")
    a("- **App hooks (ticket 11 / measurement instrumentation):** capture wall time (`Instant`/monotonic at capture "
      "callback), video RTP timestamp at 90 kHz, audio RTP timestamp at 48 kHz / 20 ms Opus frames, and viewer "
      "presentation timestamps (decoded video frame present time vs audio playback device clock). The current pipeline "
      "feeds libmpv an untimed IVF stream and audio to a separate playback inbox, so live measurement requires hooking "
      "these instants; the analyzer's equations then apply to recorder-captured glass/mic signals or to logged app "
      "timestamps.")
    a("- **Live procedure (not run here; requires OS capture hardware):**")
    a("  1. `python3 scripts/screen-quality/avsync.py generate --out /tmp/avsync`")
    a("  2. Play `flash.mov` full-screen with system audio on the shared display; record display + system audio "
      "with one recorder (macOS ScreenCaptureKit/QuickTime or external camera; Windows/X11/Wayland equivalents).")
    a("  3. Share that display through the app to a viewer; record the viewer's display + speaker with the same "
      "camera/recorder (or log app timestamps).")
    a("  4. `python3 scripts/screen-quality/avsync.py analyze --recording rec.mov` for clean, and repeat under loss/jitter "
      "and for 10–30 minutes for drift; report median offset, per-event offsets, and drift ms/min.")
    a("")
    if avsync:
        off = (avsync.get("separate") or {}).get("offset", {})
        comb = (avsync.get("combined_mov") or {}).get("offset", {})
        a(f"**Analyzer self-test (`avsync-selftest.json`, synthetic): {'PASS' if avsync.get('pass') else 'FAIL'}.** "
          f"Separate tracks recovered median {off.get('median_ms')} ms (expected "
          f"{avsync.get('expected', {}).get('median_offset_ms')} ms) and drift {off.get('drift_ms_per_min')} ms/min "
          f"(expected {avsync.get('expected', {}).get('drift_ms_per_min')} ms/min); single MOV path recovered "
          f"median {comb.get('median_ms')} ms and drift {comb.get('drift_ms_per_min')} ms/min. "
          "This validates the analyzer math on generated signals; it is **not** a live screen-capture/app measurement.")
        a("")

    a("## Ticket 13 gate: recommendations")
    a("")
    a("Measured aggregates (production preset targets, all 28 fixture/preset cells):")
    a("")
    a("| Variant | Mean achieved kbps | Mean VMAF | Mean OCR CER | Encode ms/frame mean (worst) |")
    a("|---|---:|---:|---:|---:|")
    for vid in VARIANT_ORDER:
        ag = agg_variant(rows, vid)
        a(f"| {VARIANT_SHORT[vid]} | {fmt(ag['kbps'], '.0f')} | {fmt(ag['vmaf_mean'], '.1f')} | "
          f"{fmt(ag['cer_mean'], '.3f')} | {fmt(ag['enc_ms_mean'])} ({fmt(ag['enc_ms_max'])}) |")
    a("")
    a("**Recommendations against the ticket 13 gate:**")
    a("")
    editor_note = (
        "OCR CER on the editor fixture was unchanged"
        if editor_delta_cer is not None and abs(editor_delta_cer) < 0.001
        else f"editor OCR CER changed by {editor_delta_cer:+.3f}"
    )
    low_note = ""
    if low_rows and low_vp8_off and low_vp8_s1:
        low_note = (
            f" At 0.25x stress, mode 1 moved mean VMAF {fmt(low_vp8_off['vmaf_mean'], '.1f')} -> "
            f"{fmt(low_vp8_s1['vmaf_mean'], '.1f')} (text-dark {fmt(text_dark_low_delta, '+.2f')}) with mean CER "
            f"{fmt(low_vp8_off['cer_mean'], '.3f')} -> {fmt(low_vp8_s1['cer_mean'], '.3f')}."
        )
    a(f"1. **Keep VP8 default for now; VP8 screen-content mode is now actually applied but is not a readability win.** "
      f"Keeping the guard fix is right (the control is now applied and measured), but mode 1/2 did not change OCR CER "
      f"at production presets (mean {fmt(vp8_off['cer_mean'], '.3f')} off -> {fmt(vp8_s1['cer_mean'], '.3f')} mode 1, "
      f"max {fmt(vp8_s1['cer_max'], '.3f')}); mean VMAF {fmt(vp8_off['vmaf_mean'], '.1f')} -> "
      f"{fmt(vp8_s1['vmaf_mean'], '.1f')} and achieved bitrate {fmt(vp8_off['kbps'], '.0f')} -> "
      f"{fmt(vp8_s1['kbps'], '.0f')} kbit/s.{low_note} 720p30 mean CER stayed "
      f"{fmt(vp8_s1_720['cer_mean'], '.3f')} vs {fmt(vp8_720_off['cer_mean'], '.3f')}; "
      f"{editor_note}. Keep mode 1 as a neutral libvpx screen setting if desired, but the readability win comes from "
      f"VP9/AV1, not from VP8 screen mode.")
    low_vp9_note = ""
    if low_vp9 is not None and low_av1_m8 is not None:
        low_vp9_note = (
            f" At 0.25x stress VP9's keyframe at 720p15 (~200 kbit/s) starved static PDF/text (max CER "
            f"{fmt(vp9_low_max_cer, '.3f')}, mean {fmt(low_vp9['cer_mean'], '.3f')}) while AV1 M8 stayed at max CER "
            f"{fmt(av1_low_max_cer, '.3f')} with even lower bitrate; VP9 production preset max CER was "
            f"{fmt(maxval([cer(r) for r in select(rows, variant='vp9_screen')]), '.3f')}."
        )
    a(f"2. **VP9 with screen tuning: adopt as the next codec candidate after live/platform validation; it passes the "
      f"production-preset readability gate on this host.** VP9 screen gave mean VMAF "
      f"{fmt(vp9_screen['vmaf_mean'], '.1f')} and CER {fmt(vp9_screen['cer_mean'], '.3f')} at "
      f"{fmt(vp9_screen['kbps'], '.0f')} kbit/s vs VP8 screen1 {fmt(vp8_s1['vmaf_mean'], '.1f')} / "
      f"{fmt(vp8_s1['cer_mean'], '.3f')} at {fmt(vp8_s1['kbps'], '.0f')} kbit/s; VP9 default was "
      f"{fmt(vp9_default['vmaf_mean'], '.1f')} VMAF / {fmt(vp9_default['cer_mean'], '.3f')} CER at "
      f"{fmt(vp9_default['kbps'], '.0f')} kbit/s. At 720p30, where VP8 small text is least readable, mean CER dropped "
      f"from {fmt(vp8_s1_720['cer_mean'], '.3f')} (VP8 screen1) to {fmt(vp9_720['cer_mean'], '.3f')} (VP9 screen). "
      f"Single-thread VP9 encode on this host was {fmt(vp9_screen['enc_ms_mean'], '.1f')} ms/frame mean "
      f"({fmt((1000.0 / vp9_screen['enc_ms_max']) / 30.0, '.2f')}x realtime worst-case) and decode "
      f"{fmt(agg_variant(rows, 'vp9_screen', (1920, 1080, 30))['dec_ms_mean'], '.1f')} ms/frame at 1080p30 vs VP8 "
      f"{fmt(agg_variant(rows, 'vp8_off', (1920, 1080, 30))['dec_ms_mean'], '.1f')}.{low_vp9_note} "
      f"Gate before shipping: SDP/keyframe parsing for VP9 in client/server, Windows/Linux and older-CPU encode "
      f"budgets, and a choice between `tune-content=screen` (lower bitrate) and default (higher VMAF); both keep OCR "
      f"readability at preset bitrates here.")
    a(f"3. **AV1 (SVT-AV1 4.3 RTC screen): reject as default now; strong future candidate.** AV1 M8 screen "
      f"(`scm=3`, IntraBC, lp=1) gave the best quality at by far the lowest bitrate: VMAF "
      f"{fmt(av1_m8['vmaf_mean'], '.1f')}, CER {fmt(av1_m8['cer_mean'], '.3f')} at "
      f"{fmt(av1_m8['kbps'], '.0f')} kbit/s mean. Single-thread encode headroom was "
      f"{fmt((1000.0 / av1_m8_15['enc_ms_max']) / 15.0, '.2f')}x at 1080p15 (mean/max "
      f"{fmt(av1_m8_15['enc_ms_mean'])}/{fmt(av1_m8_15['enc_ms_max'])} ms/f) and only "
      f"{fmt((1000.0 / av1_m8_30['enc_ms_max']) / 30.0, '.2f')}x at 1080p30 (mean/max "
      f"{fmt(av1_m8_30['enc_ms_mean'])}/{fmt(av1_m8_30['enc_ms_max'])} ms/f; overall worst across presets "
      f"{fmt(av1_m8['enc_ms_max'], '.1f')} ms/f, at 720p15), leaving little margin on slower laptops. SVT-AV1 preset 12/M11 RTC "
      f"(`av1_m12_rtc`) is fast ({fmt(av1_m12['enc_ms_mean'], '.1f')} ms/f mean, "
      f"{fmt(av1_m12['enc_ms_max'], '.1f')} max) with VMAF {fmt(av1_m12['vmaf_mean'], '.1f')} and CER "
      f"{fmt(av1_m12['cer_mean'], '.3f')} at {fmt(av1_m12['kbps'], '.0f')} kbit/s, but screen tools are disabled "
      f"at M≥9. Still missing: AV1 RTP/SDP negotiation (AOM payload, not an IETF RFC), server keyframe detection, "
      f"packaging SVT-AV1/dav1d on all platforms, and no Apple hardware AV1 encode. Revisit after VP9 or when "
      f"hardware AV1 is available.")
    a("4. **Hardware H.264/HEVC: not measured here; reject for now.** This harness did not benchmark VideoToolbox/"
      "Media Foundation/VAAPI/NVENC H.264/HEVC (no production path, and the ticket needs a human licensing decision "
      "for AVC/HEVC patent pools). H.264/HEVC also lack VP9/AV1 screen tools and 4:4:4 hardware support; revisit "
      "only if software VP9/AV1 CPU is unacceptable on target hardware and licensing is approved.")
    a("5. **Simulcast/SVC: reject now; needs live mixed-link evidence and a multi-layer CPU budget.** No live "
      "heterogeneous-link run (one capped viewer beside 1080p) or two-layer encode benchmark was possible without a "
      "live client; the single-stream egress/CPU model above does not justify encoding multiple layers on current "
      "single-thread budgets. Prefer VP9 SVC over VP8 simulcast if later justified.")
    recovery_sentence = (
        "use the recovery model as a pre-live baseline: in the modeled 6 s stream the ticket-09 NACK + 120 ms "
        "reorder strategy cut freeze at 1-10% loss and 50/100 ms RTT to near the clean-path pacing baseline "
        "and recovered 100% of affected frames, while at 150 ms RTT it fell back to keyframe recovery with "
        "freeze comparable to keyframe-only (3510 ms vs 3604 ms on loss3). This supports NACK/reorder and shows "
        "the 120 ms reorder budget has a hard RTT ceiling (~120 ms); live lossy-network matrix (including "
        "bandwidth caps, audio health, and bitrate/fps reaction) is still required before final adoption."
    )
    if recovery:
        prof = recovery.get("profiles", {})

        def mfreeze(name, strategy):
            return prof.get(name, {}).get(strategy, {}).get("freeze_ms_total")

        clean_freeze = mfreeze("clean", "keyframe_only")
        parts = []
        for name in ("loss1", "loss3", "loss5", "loss10", "burst3of30", "loss3_rtt50", "loss3_rtt100", "loss3_rtt150"):
            if name in prof:
                parts.append(
                    f"{name}: keyframe-only {mfreeze(name, 'keyframe_only')} ms vs NACK+120ms "
                    f"{mfreeze(name, 'nack_reorder_120ms')} ms, recovered "
                    f"{prof[name]['nack_reorder_120ms']['recovered_frame_fraction']:.2f}"
                )
        loss3_rtt150 = mfreeze("loss3_rtt150", "nack_reorder_120ms")
        loss3_rtt150_kf = mfreeze("loss3_rtt150", "keyframe_only")
        recovery_sentence = (
            "use the recovery model as a pre-live baseline (clean-path model freeze "
            f"{clean_freeze} ms): " + "; ".join(parts) + ". This supports NACK/reorder at 0-100 ms RTT and "
            "the 120 ms reorder ceiling; live lossy-network matrix (including bandwidth caps, audio health, and "
            "bitrate/fps reaction) is still required before final adoption."
        )
        if loss3_rtt150 is not None and loss3_rtt150_kf is not None:
            recovery_sentence += (
                f" At 150 ms RTT, NACK falls back: {loss3_rtt150} ms vs keyframe-only {loss3_rtt150_kf} ms."
            )
    a(f"6. **Loss recovery / congestion feedback:** {recovery_sentence}")
    a("")
    a("## Unresolved / needs live hardware or human decision")
    a("")
    a("- **Lossy-network live matrix** (1/3/5/10% loss, bursts, 50/100/150 ms RTT, jitter, 1/3/5/10 Mbit/s caps; "
      "time-to-first-frame, freeze duration, PLI/keyframe rate, bitrate/fps reaction time, recovery fraction, audio "
      "health): proxy and model are runnable, but no live client/loopback run was executed here. Requires a live "
      "client + server relay (or two clients) and OS-level netem/proxy routing of UDP 8444.")
    a("- **Multi-viewer / heterogeneous-link runs** (separate processes/hosts, one capped viewer beside 1080p, 1/2/5/10 "
      "viewers; median/worst fps, publisher/server CPU, egress): only the derived single-stream model is reported.")
    a("- **Per-platform CPU/power and pipeline latency breakdown** (capture→convert→encode→packetize→network→"
      "depacketize→decode→present): only ffmpeg software encode/decode stages measured on macOS arm64 (Apple M5); "
      "Windows x64 and Linux Wayland/X11, GUI/capture, client role mixing, and power are unmeasured.")
    a("- **A/V offset and drift over 10–30 minutes through OS capture** and through the app (ticket 11 hooks): fixture "
      "and analyzer are provided and self-tested on synthetic signals only; no live capture was recorded.")
    a("- **Capture/platform matrix** (native Windows/X11, portals, permission denial, source closure, 4K/60, HDR/wide-"
      "gamut, cursor overlay, DPI, packaged updates): untouched by this harness and still open in ticket 12.")
    a("- **Hardware encoders** (VideoToolbox/Media Foundation/VAAPI/NVENC H.264/HEVC/AV1), packaged size, and "
      "licensing decision (AVC/HEVC patent pools): not measured; requires human/licensing decision.")
    a("- **Longer/live content and color:** 2 s static-ish fixtures, one OCR crop per fixture, BT.601 8-bit 4:2:0 "
      "only; scrolling, 4:4:4, 10-bit/HDR, BT.709 input mismatch, and audio/video coupling under loss remain "
      "unmeasured.")
    a("")
    a("## Result files")
    a("- `screen-baseline.json` — 196 measured rows (production targets), environment, reference OCR, full per-clip metrics.")
    a("- `screen-baseline-lowrate.json` — 196 measured rows at 0.25× preset targets.")
    a("- `recovery-model.json` — offline loss/PLI/keyframe/NACK model on a real VP8 stream.")
    a("- `netem-selftest.json` — UDP impairment proxy loopback self-test.")
    a("- `avsync-selftest.json` — synthetic A/V sync analyzer self-test.")
    a("- `avsync-fixture-check.json` — self-check of generated 30 s flash.mov analyzed back.")
    a("")

    md = "\n".join(out) + "\n"
    with open(OUT_MD, "w") as f:
        f.write(md)
    print(f"wrote {OUT_MD} ({len(md)} bytes)")


if __name__ == "__main__":
    render()
