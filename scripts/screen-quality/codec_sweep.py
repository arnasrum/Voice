#!/usr/bin/env python3
"""Equal-achieved-bitrate comparison: VP8 screen mode vs VP9 screen/default.

For each preset/fixture/rate point the VP8 production anchor is encoded at the
preset target (`multiplier * PRESET_KBPS`). Its achieved bitrate B is read from
the encoded packets. For each VP9 variant an encode-only target search finds
a target whose achieved bitrate matches B (within 2%); the full quality row is
then measured at that matched target. This separates codec efficiency from the
different CBR undershoot of the three encoders at equal configured bitrate.

Example:
  python3 scripts/screen-quality/codec_sweep.py \
      --out .scratch/screen-share/baseline/codec-sweep.json \
      --md .scratch/screen-share/baseline/codec-sweep.md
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
import metrics

ANCHOR = "vp8_screen1"
MATCH_VARIANTS = ["vp9_screen", "vp9_default"]
VARIANT_IDS = [ANCHOR] + MATCH_VARIANTS
VARIANT_SHORT = {
    "vp8_screen1": "VP8 screen1",
    "vp9_screen": "VP9 screen",
    "vp9_default": "VP9 default",
}
POINTS = [(1.0, "production"), (0.25, "0.25x")]
TOLERANCE = 0.03
PRESETS = [(1920, 1080, 30), (1280, 720, 30)]


def duration_s(meta):
    return meta["frames"] / float(meta["fps"])


def row_key(row):
    return (
        row.get("fixture"),
        row.get("width"),
        row.get("height"),
        row.get("fps"),
        row.get("variant"),
        row.get("sweep_point"),
        row.get("seconds"),
    )


def find_matched_target(variant, anchor_kbps, ref_y4m, duration, workdir, tol=TOLERANCE):
    """Find an integer target kbps whose achieved bitrate is near anchor_kbps."""
    cache = {}
    probes = [0]

    def probe(target):
        target = max(10, int(round(target)))
        if target not in cache:
            kbps, error = bench.encode_probe_kbps(variant, target, ref_y4m, duration, workdir)
            probes[0] += 1
            if kbps is None:
                raise RuntimeError(f"probe encode failed: {error}")
            cache[target] = kbps
        return cache[target]

    best = [None]

    def consider(target):
        kbps = probe(target)
        if best[0] is None or abs(kbps - anchor_kbps) < abs(cache[best[0]] - anchor_kbps):
            best[0] = max(10, int(round(target)))
        return kbps

    guess = max(20, int(round(anchor_kbps)))
    k0 = consider(guess)
    if abs(k0 - anchor_kbps) / anchor_kbps <= tol:
        return best[0], cache, probes[0], k0, (k0 - anchor_kbps) / anchor_kbps

    lo = hi = klo = khi = None
    if k0 < anchor_kbps:
        lo, klo = guess, k0
        hi = max(guess + 10, int(round(guess * 1.5)))
        khi = consider(hi)
        while khi < anchor_kbps and hi < guess * 64:
            lo, klo = hi, khi
            hi *= 2
            khi = consider(hi)
    else:
        hi, khi = guess, k0
        lo = max(5, int(round(guess * 0.6)))
        klo = consider(lo)
        while klo > anchor_kbps and lo > 10:
            hi, khi = lo, klo
            lo = max(10, lo // 2)
            klo = consider(lo)

    bracketed = (klo <= anchor_kbps <= khi) or (khi <= anchor_kbps <= klo)
    if bracketed:
        for _ in range(10):
            if abs(cache[best[0]] - anchor_kbps) / anchor_kbps <= tol:
                break
            if hi - lo <= 1:
                break
            if khi != klo:
                target = lo + (anchor_kbps - klo) * (hi - lo) / float(khi - klo)
                target = int(round(target))
            else:
                target = (lo + hi) // 2
            if target <= lo:
                target = lo + max(1, (hi - lo) // 4)
            if target >= hi:
                target = hi - max(1, (hi - lo) // 4)
            if target in cache:
                target = (lo + hi) // 2
            if target in cache or target <= lo or target >= hi:
                break
            kbps = consider(target)
            if kbps < anchor_kbps:
                lo, klo = target, kbps
            else:
                hi, khi = target, kbps

    best_kbps = cache[best[0]]
    delta = (best_kbps - anchor_kbps) / anchor_kbps
    return best[0], cache, probes[0], best_kbps, delta


def quality_vmaf(row):
    return (row.get("quality") or {}).get("vmaf_v1", {}).get("mean")


def quality_ssim(row):
    return (row.get("quality") or {}).get("ssim")


def quality_cer(row):
    ocr = row.get("ocr") or {}
    return ocr.get("cer") if ocr.get("available") else None


def quality_mae(row):
    return (row.get("text_diff") or {}).get("box_luma_mae")


def enc_ms(row):
    enc = row.get("encode") or {}
    if not enc.get("wall_s") or not row.get("frames"):
        return None
    return 1000.0 * enc["wall_s"] / row["frames"]


def enc_cpu_ms(row):
    enc = row.get("encode") or {}
    if enc.get("cpu_s") is None or not row.get("frames"):
        return None
    return 1000.0 * enc["cpu_s"] / row["frames"]


def dec_ms(row):
    dec = row.get("decode") or {}
    if not dec.get("wall_s") or not row.get("frames"):
        return None
    return 1000.0 * dec["wall_s"] / row["frames"]


def fmt(value, spec=".1f", none="—"):
    if value is None:
        return none
    return format(value, spec)


def mean(values):
    values = [v for v in values if v is not None]
    return st.mean(values) if values else None


def find_row(rows, fixture, width, height, fps, variant, point):
    for row in rows:
        if (
            row.get("fixture") == fixture
            and row.get("width") == width
            and row.get("height") == height
            and row.get("fps") == fps
            and row.get("variant") == variant
            and row.get("sweep_point") == point
            and row.get("status") == "ok"
        ):
            return row
    return None


def generate_report(data, out_path):
    rows = [r for r in data.get("results", []) if r.get("status") == "ok"]
    env = data.get("environment", {})
    out = []
    a = out.append

    a("# Equal-achieved-bitrate codec sweep: VP8 screen mode vs VP9 screen/default")
    a("")
    a(f"Generated by `scripts/screen-quality/codec_sweep.py` on {env.get('captured_at', 'unknown')}.")
    a("")
    a("## Environment and reproduce commands")
    a("")
    a(f"- Host: {env.get('cpu')} / {env.get('machine')} / {env.get('platform')}")
    a(f"- ffmpeg: {env.get('ffmpeg')}")
    a(f"- libvpx: {env.get('libvpx')}; Python {env.get('python')}")
    a(f"- VMAF v1 model: `{env.get('vmaf_v1_model')}`; tesseract: {env.get('tesseract')}")
    a("")
    a("```sh")
    a("python3 scripts/screen-quality/codec_sweep.py \\")
    a("  --out .scratch/screen-share/baseline/codec-sweep.json \\")
    a("  --md .scratch/screen-share/baseline/codec-sweep.md")
    a("```")
    a("")
    a("## Method")
    a("")
    a(f"- Presets: 1920×1080@30 (2400 kbit/s production target) and 1280×720@30 (1400 kbit/s target), all 7 deterministic UI fixtures (`fixtures.py`), 2 s clips.")
    a("- Anchor: production VP8 screen-content-mode=1 settings (`vp8_screen1`) at `multiplier × production target`, for multiplier 1.0 and 0.25. The anchor's achieved bitrate B is measured from encoded packet payload sizes.")
    a("- Matching: for VP9 `tune-content=screen` and `tune-content=default` (same realtime cpu-used 8, 1 thread, CBR settings as `screen-baseline`), an encode-only target search finds an integer `-b:v` whose achieved bitrate is within 3% of B; the full quality row is then measured at that matched target.")
    a("- Metrics: VMAF v1, SSIM, PSNR, OCR CER (tesseract on fixture boxes), text-region luma MAE, encode wall/CPU, software decode wall, achieved bitrate. Same metric implementations as `bench.py`.")
    a("- Equal achieved bitrate is matched separately for every fixture (content-dependent bitrate), not by forcing one bitrate across fixtures.")
    a("")
    a("## Results")
    a("")
    a("### Summary at matched achieved bitrate")
    a("")
    for width, height, fps in PRESETS:
        for multiplier, point in POINTS:
            preset_rows = [
                r for r in rows
                if (r["width"], r["height"], r["fps"]) == (width, height, fps)
                and r["sweep_point"] == point
            ]
            if not preset_rows:
                continue
            parts = []
            for variant_id in VARIANT_IDS:
                vrows = [r for r in preset_rows if r["variant"] == variant_id]
                if not vrows:
                    continue
                unmatched = sum(
                    1 for r in vrows
                    if not (r.get("match") or {}).get("within_tolerance", True)
                )
                extra = f", {unmatched} unmatched" if unmatched else ""
                parts.append(
                    f"{VARIANT_SHORT[variant_id]} VMAF {fmt(mean([quality_vmaf(r) for r in vrows]))}, "
                    f"CER {fmt(mean([quality_cer(r) for r in vrows]), '.3f')}, "
                    f"encode {fmt(mean([enc_ms(r) for r in vrows]))} ms/f, "
                    f"achieved {fmt(mean([r['bitrate']['encoded_kbps'] for r in vrows]), '.0f')} kbit/s{extra}"
                )
            a(f"- {width}x{height}@{fps} {point}: " + "; ".join(parts) + ".")
    a("")

    for width, height, fps in PRESETS:
        for multiplier, point in POINTS:
            preset_rows = [
                r for r in rows
                if (r["width"], r["height"], r["fps"]) == (width, height, fps)
                and r["sweep_point"] == point
            ]
            if not preset_rows:
                continue
            anchor_rows = [r for r in preset_rows if r["variant"] == ANCHOR]
            a(f"### {width}x{height}@{fps} — {point} (anchor target {fmt(anchor_rows[0]['target_kbps'], '.0f')} kbit/s)")
            a("")
            a("| Variant | n | Matched achieved kbps mean (range) | Max Δ vs anchor | VMAF mean / min | SSIM mean | OCR CER mean / max | Text MAE | Encode ms/f mean / max | Encode CPU ms/f | Decode ms/f |")
            a("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
            for variant_id in VARIANT_IDS:
                vrows = [r for r in preset_rows if r["variant"] == variant_id]
                if not vrows:
                    continue
                kbps = [r["bitrate"]["encoded_kbps"] for r in vrows]
                deltas = [abs((r.get("match") or {}).get("achieved_delta_pct") or 0.0) for r in vrows]
                a(
                    f"| {VARIANT_SHORT[variant_id]} | {len(vrows)} | "
                    f"{fmt(mean(kbps), '.0f')} ({fmt(min(kbps), '.0f')}–{fmt(max(kbps), '.0f')}) | "
                    f"{fmt(max(deltas), '.1f')}% | "
                    f"{fmt(mean([quality_vmaf(r) for r in vrows]))} / {fmt(min(v for v in [quality_vmaf(r) for r in vrows] if v is not None) if any(quality_vmaf(r) is not None for r in vrows) else None)} | "
                    f"{fmt(mean([quality_ssim(r) for r in vrows]), '.4f')} | "
                    f"{fmt(mean([quality_cer(r) for r in vrows]), '.3f')} / {fmt(max((quality_cer(r) for r in vrows if quality_cer(r) is not None), default=None), '.3f')} | "
                    f"{fmt(mean([quality_mae(r) for r in vrows]), '.2f')} | "
                    f"{fmt(mean([enc_ms(r) for r in vrows]))} / {fmt(max((enc_ms(r) for r in vrows if enc_ms(r) is not None), default=None))} | "
                    f"{fmt(mean([enc_cpu_ms(r) for r in vrows]))} | "
                    f"{fmt(mean([dec_ms(r) for r in vrows]))} |"
                )
            a("")
            a("Per fixture (achieved kbps, VMAF, CER):")
            a("")
            a("| Fixture | VP8 screen achieved / VMAF / CER | VP9 screen achieved (Δ) / VMAF / CER | VP9 default achieved (Δ) / VMAF / CER | VP8 enc ms/f → VP9 screen enc ms/f |")
            a("|---|---|---|---|---|")
            fixtures_order = [n for n in fixtures.FIXTURE_NAMES]
            for fixture in fixtures_order:
                cells = []
                enc_cells = []
                for variant_id in VARIANT_IDS:
                    row = find_row(rows, fixture, width, height, fps, variant_id, point)
                    if row is None:
                        cells.append("—")
                        enc_cells.append("—")
                        continue
                    delta = (row.get("match") or {}).get("achieved_delta_pct") or 0.0
                    delta_text = "" if variant_id == ANCHOR else f"{delta:+.1f}% "
                    delta_note = f" ({delta_text.strip()})" if delta_text else ""
                    cells.append(
                        f"{fmt(row['bitrate']['encoded_kbps'], '.0f')}k{delta_note} / "
                        f"{fmt(quality_vmaf(row), '.1f')} / {fmt(quality_cer(row), '.3f')}"
                    )
                    enc_cells.append(fmt(enc_ms(row)))
                a(f"| {fixture} | {cells[0]} | {cells[1]} | {cells[2]} | {enc_cells[0]} → {enc_cells[1]} |")
            a("")

    unmatched_rows = [
        r for r in rows
        if r["variant"] != ANCHOR and not (r.get("match") or {}).get("within_tolerance", True)
    ]
    if unmatched_rows:
        a("### Unmatched achieved-bitrate rows")
        a("")
        for r in unmatched_rows:
            m = r.get("match") or {}
            a(
                f"- {r['fixture']} {r['width']}x{r['height']}@{r['fps']} {r['sweep_point']} "
                f"{VARIANT_SHORT[r['variant']]}: anchor {fmt(m.get('anchor_achieved_kbps'), '.1f')} kbit/s, "
                f"closest {fmt(r['bitrate']['encoded_kbps'], '.1f')} kbit/s "
                f"({fmt(m.get('achieved_delta_pct'), '+.1f')}%) at target {r['target_kbps']} kbit/s"
            )
        a("")
    a("## Limitations")
    a("")
    a("- Matching is achieved-bitrate matching per fixture on 2 s clips; clips are deterministic UI fixtures, not live capture, and high-motion/4:4:4/10-bit content is out of scope.")
    a("- On some fixtures VP9's CBR rate control cannot spend as many bits as VP8 at any searched target (content cap) or jumps between discrete rates; those rows are listed above and are conservative for VP9 where its achieved bitrate is lower.")
    a("- VP8 anchor is anchored at production/0.25× configured targets; VP9 matched targets are chosen by measured bitrate, so configured target differs from the production preset. Reported achieved bitrates are the comparison basis.")
    a("- Matching tolerance is 3% of achieved bitrate: integer 1 kbit/s target granularity and discontinuous CBR rate-control steps at low targets can leave a ~2% residual (visible per row in the JSON `match.achieved_delta_pct` and in the table). Failure to match within 3% leaves the closest measured row and sets `match.within_tolerance` false.")
    a("- Encode/decode timing includes ffmpeg process startup (single-threaded encoders, software Y4M decode); power, capture, packetization, and app presentation are not included.")
    a("")
    a("## Result files")
    a("- `codec-sweep.json` — raw per-clip rows, match metadata, environment, and reference OCR.")
    a("- `codec-sweep.md` — this report.")
    a("")
    os.makedirs(os.path.dirname(os.path.abspath(out_path)), exist_ok=True)
    with open(out_path, "w") as f:
        f.write("\n".join(out) + "\n")
    return out_path


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", default=".scratch/screen-share/baseline/codec-sweep.json")
    parser.add_argument("--md", default=".scratch/screen-share/baseline/codec-sweep.md")
    parser.add_argument("--work", default=tempfile.mkdtemp(prefix="screen-codec-sweep-"))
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
    model_path = metrics.find_vmaf_v1_model()
    data = {
        "schema": 1,
        "kind": "screen-codec-equal-bitrate-sweep",
        "environment": bench.environment_info(),
        "method": {
            "anchor": "vp8_screen1 at multiplier * production preset target",
            "match_variants": MATCH_VARIANTS,
            "sweep_points": [{"multiplier": m, "label": label} for m, label in POINTS],
            "presets": [{"width": w, "height": h, "fps": f, "target_kbps": bench.PRESET_KBPS[(w, h, f)]} for w, h, f in PRESETS],
            "tolerance_fraction": TOLERANCE,
            "matching": "encode-only target search per fixture; full metrics measured at matched target",
        },
        "reference_ocr": {},
        "results": [],
        "errors": [],
    }
    if args.resume and os.path.exists(args.out):
        with open(args.out) as f:
            previous = json.load(f)
        if previous.get("schema") == 1:
            for key in ("results", "reference_ocr", "errors", "environment", "method"):
                if key in previous:
                    data[key] = previous[key]
            print(f"resume: {len(data['results'])} existing rows from {args.out}")

    done = {row_key(r) for r in data["results"] if r.get("status") == "ok"}
    tmpdir = os.path.realpath(tempfile.mkdtemp(prefix="sq-codec-metrics-"))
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
                    for multiplier, point in POINTS:
                        anchor_target = int(round(base_kbps * multiplier))
                        anchor_key = (name, width, height, fps, ANCHOR, point, args.seconds)
                        anchor_row = None
                        if args.resume and anchor_key in done:
                            anchor_row = next(
                                (r for r in data["results"] if row_key(r) == anchor_key and r.get("status") == "ok"),
                                None,
                            )
                        if anchor_row is None:
                            print(f"anchor {name} {width}x{height}@{fps} {point} target={anchor_target}k", flush=True)
                            anchor_row = bench.benchmark_clip(
                                meta, bench.variant_by_id(ANCHOR), anchor_target, multiplier,
                                ref_y4m, args.work, model_path, tmpdir,
                            )
                            anchor_row["sweep_point"] = point
                            if anchor_row.get("status") == "ok":
                                anchor_row["match"] = {
                                    "role": "anchor",
                                    "anchor_target_kbps": anchor_target,
                                    "anchor_achieved_kbps": anchor_row["bitrate"]["encoded_kbps"],
                                    "achieved_delta_pct": 0.0,
                                    "within_tolerance": True,
                                }
                            else:
                                data["errors"].append({"key": list(anchor_key), "status": anchor_row.get("status"), "error": anchor_row.get("error")})
                            data["results"].append(anchor_row)
                            bench.save_results(args.out, data)
                            if anchor_row.get("status") != "ok":
                                continue
                            done.add(anchor_key)
                        anchor_achieved = anchor_row["bitrate"]["encoded_kbps"]

                        for variant_id in MATCH_VARIANTS:
                            key = (name, width, height, fps, variant_id, point, args.seconds)
                            if args.resume and key in done:
                                print(f"skip done {name} {width}x{height}@{fps} {point} {variant_id}")
                                continue
                            variant = bench.variant_by_id(variant_id)
                            print(
                                f"match {name} {width}x{height}@{fps} {point} {variant_id} to {anchor_achieved}k",
                                flush=True,
                            )
                            try:
                                target, cache, probes, best_kbps, delta = find_matched_target(
                                    variant, anchor_achieved, ref_y4m, duration_s(meta), args.work
                                )
                                row = bench.benchmark_clip(
                                    meta, variant, target, multiplier,
                                    ref_y4m, args.work, model_path, tmpdir,
                                )
                            except Exception as exc:
                                target, probes, best_kbps, delta = None, 0, None, None
                                row = {
                                    "fixture": name,
                                    "width": width,
                                    "height": height,
                                    "fps": fps,
                                    "seconds": args.seconds,
                                    "frames": meta["frames"],
                                    "variant": variant_id,
                                    "variant_description": variant["description"],
                                    "codec": variant["codec"],
                                    "target_kbps": None,
                                    "rate_multiplier": multiplier,
                                    "sweep_point": point,
                                    "status": "exception",
                                    "error": f"{type(exc).__name__}: {exc}",
                                }
                            row["sweep_point"] = point
                            if row.get("status") == "ok":
                                row["match"] = {
                                    "role": "matched",
                                    "anchor_target_kbps": anchor_target,
                                    "anchor_achieved_kbps": anchor_achieved,
                                    "matched_target_kbps": target,
                                    "probe_achieved_kbps": best_kbps,
                                    "probe_count": probes,
                                    "probe_cache": {str(k): v for k, v in sorted(cache.items())},
                                    "achieved_kbps": row["bitrate"]["encoded_kbps"],
                                    "achieved_delta_pct": round(
                                        100.0 * (row["bitrate"]["encoded_kbps"] - anchor_achieved) / anchor_achieved, 2
                                    ),
                                    "within_tolerance": abs(row["bitrate"]["encoded_kbps"] - anchor_achieved) / anchor_achieved <= TOLERANCE,
                                }
                            else:
                                data["errors"].append({"key": list(key), "status": row.get("status"), "error": row.get("error")})
                            data["results"].append(row)
                            bench.save_results(args.out, data)
                            print(
                                f"  ok target={target}k achieved={row.get('bitrate', {}).get('encoded_kbps')}k "
                                f"delta={row.get('match', {}).get('achieved_delta_pct')}% probes={probes} "
                                f"vmaf={(row.get('quality') or {}).get('vmaf_v1', {}).get('mean')} "
                                f"cer={(row.get('ocr') or {}).get('cer')}",
                                flush=True,
                            )
                            if row.get("status") == "ok":
                                done.add(key)
                finally:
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
    data["environment"]["captured_at"] = datetime.datetime.now(datetime.timezone.utc).isoformat()
    bench.save_results(args.out, data)
    generate_report(data, args.md)
    print(f"wrote {args.out} ({len(data['results'])} rows, {len(data['errors'])} errors) and {args.md}")


if __name__ == "__main__":
    main()
