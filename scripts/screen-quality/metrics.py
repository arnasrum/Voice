#!/usr/bin/env python3
"""Objective quality metrics for the screen-share benchmark.

VMAF (model v1 if present), SSIM, PSNR through ffmpeg; OCR character error
rate through tesseract; luma/text-region pixel difference through numpy.
All decode-side metrics are computed on I420 frames decoded from the encoded
file against the generated reference Y4M.
"""
import glob
import json
import os
import re
import shutil
import subprocess
import tempfile

import numpy as np
from PIL import Image


def find_vmaf_v1_model():
    """Locate a VMAF v1 model JSON, preferring the 5d0h 1080p model."""
    env = os.environ.get("VMAF_V1_MODEL")
    if env and os.path.exists(env):
        return env
    roots = [
        "/opt/homebrew/Cellar/libvmaf",
        "/usr/local/Cellar/libvmaf",
        "/opt/homebrew/share/libvmaf",
        "/usr/local/share/libvmaf",
        "/usr/share/libvmaf",
        "/usr/local/share/vmaf",
    ]
    patterns = [
        "*/share/libvmaf/model/vmaf_v1.0.16/vmaf_v1.0.16_5d0h.json",
        "model/vmaf_v1.0.16/vmaf_v1.0.16_5d0h.json",
        "model/vmaf_v1*/vmaf_v1*.json",
        "**/vmaf_v1.0.16_5d0h.json",
        "**/vmaf_v1*.json",
    ]
    for root in roots:
        if not os.path.isdir(root):
            continue
        for pattern in patterns:
            hits = sorted(glob.glob(os.path.join(root, pattern), recursive=True))
            if hits:
                return hits[0]
    return None


def find_vmaf_v0_model():
    for root in [
        "/opt/homebrew/Cellar/libvmaf",
        "/usr/local/Cellar/libvmaf",
        "/opt/homebrew/share/libvmaf",
        "/usr/local/share/libvmaf",
        "/usr/share/libvmaf",
    ]:
        if not os.path.isdir(root):
            continue
        for pattern in ["**/vmaf_v0.6.1.json", "**/vmaf_float_v0.6.1.json"]:
            hits = sorted(glob.glob(os.path.join(root, pattern), recursive=True))
            if hits:
                return hits[0]
    return None


def parse_y4m_header(path):
    with open(path, "rb") as f:
        header = f.readline().decode("ascii", "replace").strip()
    width = int(re.search(r"\bW(\d+)", header).group(1))
    height = int(re.search(r"\bH(\d+)", header).group(1))
    fps_field = re.search(r"\bF(\d+):(\d+)", header)
    fps = int(fps_field.group(1)) / float(fps_field.group(2)) if fps_field else None
    return width, height, fps


def y4m_frame_count(path, width, height):
    """Count frames without reading pixel data."""
    header_len = 0
    with open(path, "rb") as f:
        header_len = len(f.readline())
    frame_payload = width * height * 3 // 2
    # ffmpeg and fixtures.py both write "FRAME\n" markers (6 bytes).
    size = os.path.getsize(path) - header_len
    stride = 6 + frame_payload
    return size // stride, size % stride


def y4m_luma_frame(path, index, width, height):
    """Read one frame's Y plane from a Y4M file."""
    with open(path, "rb") as f:
        f.readline()
        base = f.tell()
        stride = 6 + width * height * 3 // 2
        f.seek(base + index * stride)
        marker = f.readline()
        if not marker.startswith(b"FRAME"):
            raise ValueError(f"{path}: frame {index} marker missing: {marker!r}")
        return np.frombuffer(f.read(width * height), dtype=np.uint8).reshape(height, width).copy()


def run_ffmpeg(args, timeout=600):
    proc = subprocess.run(
        ["ffmpeg", "-hide_banner", "-nostdin", *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
    )
    out = proc.stdout.decode("utf-8", "replace")
    err = proc.stderr.decode("utf-8", "replace")
    return proc.returncode, out + "\n" + err


def vmaf(decoded_y4m, ref_y4m, model_path, workdir, timeout=600):
    if not model_path:
        return None, "VMAF model unavailable"
    log_path = os.path.realpath(os.path.join(workdir, "vmaf.json"))
    if os.path.exists(log_path):
        os.remove(log_path)
    rc, log = run_ffmpeg(
        [
            "-loglevel", "error",
            "-i", decoded_y4m,
            "-i", ref_y4m,
            "-lavfi",
            f"libvmaf=model=path={model_path}:n_threads=4:log_fmt=json:log_path={log_path}",
            "-f", "null", "-",
        ],
        timeout=timeout,
    )
    if rc != 0 or not os.path.exists(log_path):
        return None, f"libvmaf failed: {log.strip()[:400]}"
    with open(log_path) as f:
        data = json.load(f)
    pooled = data.get("pooled_metrics", {}).get("vmaf", {})
    return {
        "mean": pooled.get("mean"),
        "min": pooled.get("min"),
        "max": pooled.get("max"),
        "harmonic_mean": pooled.get("harmonic_mean"),
        "model": os.path.basename(model_path),
    }, None


def ssim_psnr(decoded_y4m, ref_y4m, timeout=600):
    rc, log = run_ffmpeg(
        [
            "-loglevel", "info",
            "-i", decoded_y4m,
            "-i", ref_y4m,
            "-filter_complex",
            "[0:v]split[d1][d2];[1:v]split[r1][r2];"
            "[d1][r1]ssim[ssim];[d2][r2]psnr[psnr]",
            "-map", "[ssim]", "-f", "null", "-",
            "-map", "[psnr]", "-f", "null", "-",
        ],
        timeout=timeout,
    )
    if rc != 0:
        return {"ssim": None, "psnr": None, "error": log.strip()[:400]}
    ssim_match = re.search(r"SSIM Y:([\d.]+).*?All:([\d.]+)", log)
    psnr_match = re.search(
        r"PSNR y:([\d.inf]+) u:([\d.inf]+) v:([\d.inf]+) average:([\d.inf]+)", log
    )
    result = {"ssim": None, "psnr": None}
    if ssim_match:
        result["ssim"] = float(ssim_match.group(2))
    if psnr_match:
        result["psnr"] = float(psnr_match.group(1))
        result["psnr_avg"] = float(psnr_match.group(4))
    return result


def decode_to_y4m(encoded_path, out_y4m, timeout=600):
    return run_ffmpeg(
        [
            "-loglevel", "error",
            "-y",
            "-i", encoded_path,
            "-pix_fmt", "yuv420p",
            "-c:v", "rawvideo",
            "-f", "yuv4mpegpipe",
            out_y4m,
        ],
        timeout=timeout,
    )


def extract_frame_png(y4m_path, index, out_png, timeout=120):
    rc, log = run_ffmpeg(
        [
            "-loglevel", "error",
            "-y",
            "-i", y4m_path,
            "-vf", f"select=eq(n\\,{index})",
            "-frames:v", "1",
            "-pix_fmt", "rgb24",
            out_png,
        ],
        timeout=timeout,
    )
    return rc == 0 and os.path.exists(out_png), log


def probe_packets(encoded_path, timeout=120):
    proc = subprocess.run(
        [
            "ffprobe", "-v", "error", "-select_streams", "v:0",
            "-show_entries", "packet=size,flags", "-of", "csv=p=0", encoded_path,
        ],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=timeout,
    )
    frames = []
    for line in proc.stdout.decode("utf-8", "replace").splitlines():
        line = line.strip()
        if not line:
            continue
        parts = line.split(",")
        if len(parts) < 2:
            continue
        size = int(parts[0])
        flags = parts[1]
        frames.append({"size": size, "keyframe": "K" in flags})
    return frames


def normalize_text(text):
    return " ".join(text.split())


def edit_distance(a, b):
    if len(a) < len(b):
        a, b = b, a
    previous = list(range(len(b) + 1))
    for i, ca in enumerate(a, 1):
        current = [i]
        for j, cb in enumerate(b, 1):
            current.append(
                min(previous[j] + 1, current[j - 1] + 1, previous[j - 1] + (ca != cb))
            )
        previous = current
    return previous[-1]


def ocr_crop(image_path, box, upscale=2):
    """Run tesseract on the cropped box; returns (text, error)."""
    tesseract = shutil.which("tesseract")
    if not tesseract:
        return None, "tesseract not installed"
    img = Image.open(image_path).convert("RGB")
    x0, y0, x1, y1 = [int(v) for v in box]
    x0, y0 = max(0, x0), max(0, y0)
    x1, y1 = min(img.width, x1), min(img.height, y1)
    if x1 <= x0 or y1 <= y0:
        return None, f"empty crop {box}"
    crop = img.crop((x0, y0, x1, y1))
    if upscale > 1:
        crop = crop.resize((crop.width * upscale, crop.height * upscale), Image.LANCZOS)
    tmpdir = tempfile.mkdtemp(prefix="sq-ocr-")
    try:
        crop_path = os.path.realpath(os.path.join(tmpdir, "crop.png"))
        crop.save(crop_path)
        proc = subprocess.run(
            [tesseract, crop_path, "stdout", "--psm", "6", "-l", "eng"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            timeout=30,
        )
        text = proc.stdout.decode("utf-8", "replace")
        if proc.returncode != 0:
            err = proc.stderr.decode("utf-8", "replace").strip()[:200]
            return None, f"tesseract exit {proc.returncode}: {err}"
        return normalize_text(text), None
    finally:
        shutil.rmtree(tmpdir, ignore_errors=True)


def ocr_metrics(frame_png, regions):
    """Compute OCR CER for a list of {region, box, text} regions."""
    if not regions:
        return {"available": False, "reason": "no OCR regions"}
    if not shutil.which("tesseract"):
        return {"available": False, "reason": "tesseract not installed"}
    details = []
    total_edits = 0
    total_chars = 0
    for region in regions:
        truth = normalize_text(region["text"])
        text, error = ocr_crop(frame_png, region["box"])
        if text is None:
            return {"available": False, "reason": error}
        edits = edit_distance(text, truth)
        total_edits += edits
        total_chars += max(1, len(truth))
        details.append(
            {
                "region": region.get("region"),
                "cer": round(edits / max(1, len(truth)), 4),
                "edits": edits,
                "chars": len(truth),
                "ocr_text": text,
            }
        )
    return {
        "available": True,
        "cer": round(total_edits / max(1, total_chars), 4),
        "regions": details,
    }


def text_region_diff(decoded_y4m, ref_y4m, width, height, frame_index, boxes):
    """Luma difference inside the OCR boxes at one frame."""
    if not boxes:
        return {}
    dec = y4m_luma_frame(decoded_y4m, frame_index, width, height).astype(np.int16)
    ref = y4m_luma_frame(ref_y4m, frame_index, width, height).astype(np.int16)
    mask = np.zeros((height, width), dtype=bool)
    for box in boxes:
        x0, y0, x1, y1 = [int(v) for v in box]
        x0, y0 = max(0, x0), max(0, y0)
        x1, y1 = min(width, x1), min(height, y1)
        if x1 > x0 and y1 > y0:
            mask[y0:y1, x0:x1] = True
    if not mask.any():
        return {}
    diff = np.abs(dec[mask] - ref[mask])
    signed = (dec[mask] - ref[mask]).astype(np.float32)
    return {
        "box_luma_mae": round(float(diff.mean()), 3),
        "box_luma_bias": round(float(signed.mean()), 3),
        "box_luma_p95": int(np.percentile(diff, 95)),
        "box_luma_frac_gt12": round(float((diff > 12).mean()), 4),
        "frame_luma_mae": round(float(np.abs(dec - ref).mean()), 3),
    }
