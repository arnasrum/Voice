#!/usr/bin/env python3
"""Offline objective voice-quality, packet-loss, AEC, denoiser and delay harness.

Runs only from fixtures and temp files: no production code is modified and no
realtime audio thread is touched. See scripts/audio-quality/README.md.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import platform
import subprocess
import sys
import tempfile
import time
from pathlib import Path

import numpy as np
import soundfile as sf
import speechmos.aecmos
import speechmos.dnsmos
import speechmos.plcmos
from scipy import signal
from pesq import pesq as pesq_score

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

from delay_budget import build_delay_budget  # noqa: E402
from denoisers import (  # noqa: E402
    MODELS as ONNX_MODELS,
    DPdfNetStream,
    GigaEdgeStream,
    ensure_models,
    sha256_file,
)

SR = 48000
SEG_LEN = 4 * SR  # 4 s fixtures; multiple of 3840 (LCM of 480 and 768)
WARMUP = 6 * 3840  # 0.48 s model warm-up prefix
TAIL = 4 * 3840  # 0.32 s zero tail for model latency
SEED = 20270101

DENOISER_LABELS = {
    "none": "input (no denoiser)",
    "dfn3": "DeepFilterNet3 (deep-filter-rt 0.2.1)",
    "dpdfnet2": "DPDFNet2 48 kHz HR (ONNX)",
    "gigaedge": "GigaEdge Enhance quality48 (ONNX)",
}


# ---------------------------------------------------------------------------
# Audio helpers


def rms(x: np.ndarray) -> float:
    return float(np.sqrt(np.mean(np.square(np.asarray(x, dtype=np.float64)))))


def peak(x: np.ndarray) -> float:
    return float(np.max(np.abs(x))) if len(x) else 0.0


def load_fixture(path: Path) -> np.ndarray:
    audio, sample_rate = sf.read(path, dtype="float32", always_2d=False)
    if sample_rate != SR:
        raise ValueError(f"{path}: expected {SR} Hz, got {sample_rate}")
    if audio.ndim != 1:
        raise ValueError(f"{path}: expected mono, got shape {audio.shape}")
    if len(audio) < SEG_LEN:
        raise ValueError(f"{path}: only {len(audio)} samples, need {SEG_LEN}")
    return np.ascontiguousarray(audio[:SEG_LEN], dtype=np.float32)


def to16k(x: np.ndarray) -> np.ndarray:
    if len(x) % 3 == 0:
        from scipy.signal import resample_poly

        return resample_poly(x, 1, 3).astype(np.float32)
    return signal.resample_poly(x, 1, 3).astype(np.float32)


def clip_audio(x: np.ndarray) -> tuple[np.ndarray, bool]:
    clipped = np.clip(x, -1.0, 1.0).astype(np.float32)
    return clipped, bool(np.any(np.abs(x) > 1.0))


def write_raw(path: Path, samples: np.ndarray) -> None:
    path.write_bytes(np.asarray(samples, dtype="<f4").tobytes())


def read_raw(path: Path) -> np.ndarray:
    return np.frombuffer(path.read_bytes(), dtype="<f4").astype(np.float32)


def run_tool(binary: Path, args: list[str]) -> None:
    result = subprocess.run([str(binary), *args], capture_output=True, text=True)
    if result.returncode != 0:
        raise RuntimeError(
            f"{binary.name} failed ({result.returncode}): {result.stderr.strip()}"
        )


def estimate_lag(ref: np.ndarray, deg: np.ndarray, max_lag: int = 3200) -> int:
    n = min(len(ref), len(deg) - max_lag)
    if n < 48000:
        raise ValueError(f"signal too short for lag estimate: {len(ref)} / {len(deg)}")
    lo, hi = n // 4, n - n // 4
    x = np.asarray(ref[lo:hi], dtype=np.float32)
    y = np.asarray(deg[lo : hi + max_lag], dtype=np.float32)
    size = 1 << (len(y) + len(x) - 1).bit_length()
    corr = np.fft.irfft(
        np.conj(np.fft.rfft(x, size)) * np.fft.rfft(y, size), size
    )[: max_lag + 1]
    return int(np.argmax(corr))


def align_trim(deg: np.ndarray, lag: int, length: int) -> np.ndarray:
    out = deg[lag : lag + length]
    if len(out) < length:
        out = np.pad(out, (0, length - len(out)))
    return out.astype(np.float32)


def si_sdr(reference: np.ndarray, degraded: np.ndarray) -> float:
    ref = np.asarray(reference, dtype=np.float64)
    deg = np.asarray(degraded, dtype=np.float64)
    n = min(len(ref), len(deg))
    ref = ref[:n] - np.mean(ref[:n])
    deg = deg[:n] - np.mean(deg[:n])
    target_energy = float(np.dot(ref, ref))
    if target_energy < 1e-12:
        return float("nan")
    scale = float(np.dot(deg, ref)) / target_energy
    target = scale * ref
    noise = deg - target
    noise_energy = float(np.dot(noise, noise))
    if noise_energy < 1e-12:
        return 60.0
    return float(10.0 * np.log10(max(float(np.dot(target, target)), 1e-12) / noise_energy))


def score_audio(ref: np.ndarray, deg: np.ndarray, include_plcmos: bool = False) -> dict:
    """Intrusive PESQ-WB/SI-SDR and non-intrusive DNSMOS/PLCMOS on aligned audio."""
    n = min(len(ref), len(deg))
    ref = np.asarray(ref[:n], dtype=np.float32)
    deg = np.asarray(deg[:n], dtype=np.float32)
    ref16 = to16k(ref)
    deg16 = to16k(deg)
    ref16_clip, _ = clip_audio(ref16)
    deg16_clip, clipped_16k = clip_audio(deg16)

    dns = speechmos.dnsmos.run(deg16_clip, sr=16000, return_df=False)
    plc = None
    if include_plcmos:
        np.random.seed(SEED)
        plc = speechmos.plcmos.run(deg16_clip, sr=16000, return_df=False)["plcmos"]
    try:
        pesq_val = float(pesq_score(16000, ref16_clip, deg16_clip, "wb"))
    except Exception as error:  # PESQ refuses very short/silent inputs
        pesq_val = None
        print(f"warning: PESQ failed: {error}", file=sys.stderr)
    return {
        "dnsmos": {
            "p808_mos": round(float(dns["p808_mos"]), 4),
            "ovrl_mos": round(float(dns["ovrl_mos"]), 4),
            "sig_mos": round(float(dns["sig_mos"]), 4),
            "bak_mos": round(float(dns["bak_mos"]), 4),
        },
        "plcmos_v2": None if plc is None else round(float(plc), 4),
        "pesq_wb": None if pesq_val is None else round(pesq_val, 4),
        "si_sdr_db": round(si_sdr(ref, deg), 4),
        "rms": round(rms(deg), 6),
        "peak": round(peak(deg), 6),
        "clipped_16k": clipped_16k,
    }


# ---------------------------------------------------------------------------
# Deterministic noise conditions


def _white(n: int, seed: int) -> np.ndarray:
    return np.random.default_rng(seed).normal(0.0, 1.0, n).astype(np.float32)


def _normalize_rms(x: np.ndarray, target: float) -> np.ndarray:
    current = rms(x)
    return (x * (target / max(current, 1e-12))).astype(np.float32)


def _mix_snr(speech: np.ndarray, noise: np.ndarray, snr_db: float) -> np.ndarray:
    return (speech + _normalize_rms(noise, rms(speech) * 10 ** (-snr_db / 20.0))).astype(
        np.float32
    )


def fan_noise(n: int, seed: int) -> np.ndarray:
    rng = np.random.default_rng(seed)
    white = rng.normal(0.0, 1.0, n)
    sos = signal.butter(2, 1400.0, btype="low", fs=SR, output="sos")
    body = signal.sosfilt(sos, white)
    t = np.arange(n) / SR
    hum = 0.35 * np.sin(2 * np.pi * 120 * t) + 0.2 * np.sin(2 * np.pi * 60 * t)
    return _normalize_rms(body + hum, 1.0)


def keyboard_noise(n: int, seed: int) -> np.ndarray:
    rng = np.random.default_rng(seed)
    t = np.arange(n) / SR
    background = 0.004 * rng.normal(0.0, 1.0, n)
    clicks = np.zeros(n, dtype=np.float64)
    position = int(0.15 * SR)
    while position < n - 3000:
        length = int(0.03 * SR)
        local = rng.normal(0.0, 1.0, length)
        decay = np.exp(-np.arange(length) / (0.004 * SR))
        sos = signal.butter(
            2, [1200.0, 5000.0], btype="band", fs=SR, output="sos"
        )
        click = signal.sosfilt(sos, local) * decay
        click *= rng.uniform(0.2, 0.5) / max(np.max(np.abs(click)), 1e-9)
        end = min(position + length, n)
        clicks[position:end] += click[: end - position]
        position += int(rng.uniform(0.10, 0.24) * SR)
    return _normalize_rms(background + clicks, 1.0)


def babble_noise(n: int, seed: int, sources: list[np.ndarray]) -> np.ndarray:
    rng = np.random.default_rng(seed)
    out = np.zeros(n, dtype=np.float64)
    for index in range(5):
        source = sources[index % len(sources)]
        shifted = np.roll(source, int(rng.integers(0, SEG_LEN)))
        segment = shifted[:n].astype(np.float64)
        if index % 2:
            segment = segment[::-1]
        gain = rng.uniform(0.5, 1.0)
        out += gain * segment
    sos = signal.butter(2, 3600.0, btype="low", fs=SR, output="sos")
    out = signal.sosfilt(sos, out)
    return _normalize_rms(out, 1.0)


def build_conditions(refs: dict[str, np.ndarray]) -> dict[str, dict]:
    clean_a, clean_b, clean_c = refs["a"], refs["b"], refs["c"]
    t = np.arange(SEG_LEN) / SR

    # Quiet speech: peak about -30 dBFS, plus fan noise at 5 dB SNR.
    quiet = clean_b * (0.03 / max(peak(clean_b), 1e-9))
    quiet_noisy = _mix_snr(quiet, fan_noise(SEG_LEN, 404), 5.0)

    # Double talk: near speaker A, far speaker B delayed 300 ms at -4 dB, fan at 8 dB SNR.
    far_delay = int(0.30 * SR)
    far = np.zeros(SEG_LEN, dtype=np.float32)
    far[far_delay:] = 0.63 * clean_b[: SEG_LEN - far_delay]
    double_talk = _mix_snr(
        (clean_a + far).astype(np.float32), fan_noise(SEG_LEN, 505), 8.0
    )

    return {
        "clean": {
            "reference": clean_a,
            "input": clean_a,
            "reference_fixture": "clean_a.wav",
            "noise": "none",
            "snr_db": None,
        },
        "fan": {
            "reference": clean_b,
            "input": _mix_snr(clean_b, fan_noise(SEG_LEN, 101), 5.0),
            "reference_fixture": "clean_b.wav",
            "noise": "synthetic fan (2nd-order low-pass 1.4 kHz + 60/120 Hz hum)",
            "snr_db": 5.0,
        },
        "keyboard": {
            "reference": clean_c,
            "input": _mix_snr(clean_c, keyboard_noise(SEG_LEN, 202), 12.0),
            "reference_fixture": "clean_c.wav",
            "noise": "synthetic keyboard clicks (1.2-5 kHz decaying bursts, 4-10/s) + room floor",
            "snr_db": 12.0,
        },
        "babble": {
            "reference": clean_a,
            "input": _mix_snr(
                clean_a, babble_noise(SEG_LEN, 303, [clean_b, clean_c]), 5.0
            ),
            "reference_fixture": "clean_a.wav",
            "noise": "synthetic multi-talker babble from clean_b/clean_c shifted/reversed",
            "snr_db": 5.0,
        },
        "quiet_speech": {
            "reference": clean_b,
            "input": quiet_noisy,
            "reference_fixture": "clean_b.wav",
            "noise": "fan at 5 dB SNR over speech scaled to -30 dBFS peak",
            "snr_db": 5.0,
            "note": "PESQ/SI-SDR use the unscaled clean_b reference; input peak is ~-30 dBFS",
        },
        "double_talk": {
            "reference": clean_a,
            "input": double_talk,
            "reference_fixture": "clean_a.wav",
            "noise": "near clean_a + 300 ms delayed -4 dB clean_b + fan at 8 dB SNR",
            "snr_db": 8.0,
            "note": "reference is the near-end speaker clean_a",
        },
    }


def build_aec_scenarios(refs: dict[str, np.ndarray]) -> dict[str, dict]:
    clean_a, clean_b = refs["a"], refs["b"]
    delay = int(0.048 * SR)
    ir_len = int(0.030 * SR)
    # Sparse early reflections within the NLMS filter's ~40 ms room-tail window.
    room = np.zeros(ir_len, dtype=np.float64)
    room[0] = 1.0
    for millis, gain in [(6, 0.50), (11, 0.35), (17, 0.25), (23, 0.18), (28, 0.12)]:
        room[int(millis * SR / 1000)] += gain
    room /= np.sqrt(np.sum(room**2))
    echo = signal.fftconvolve(clean_b, room.astype(np.float32))[:SEG_LEN]
    echo = echo.astype(np.float32)
    echo = np.concatenate([np.zeros(delay, dtype=np.float32), echo[: SEG_LEN - delay]])
    echo = _normalize_rms(echo, rms(clean_b) * 0.5)
    mic_noise = _normalize_rms(fan_noise(SEG_LEN, 808), 0.002)
    far_only_mic = (echo + mic_noise).astype(np.float32)
    double_talk_mic = (echo + clean_a + mic_noise).astype(np.float32)
    return {
        "far_only": {
            "lpb": clean_b,
            "mic": far_only_mic,
            "near": np.zeros(SEG_LEN, dtype=np.float32),
            "talk_type": "st",
            "description": "far-end clean_b echo (48 ms delay, sparse early reflections over 30 ms, -6 dB) + low fan, no near speech",
        },
        "double_talk": {
            "lpb": clean_b,
            "mic": double_talk_mic,
            "near": clean_a,
            "talk_type": "dt",
            "description": "far-end clean_b echo + near-end clean_a double talk + low fan",
        },
    }


# ---------------------------------------------------------------------------
# Model execution


def run_dfn3(
    tools_dir: Path, work_dir: Path, signal48: np.ndarray, repeats: int = 0
) -> tuple[np.ndarray, dict]:
    raw_in = work_dir / "dfn3_in.f32"
    raw_out = work_dir / "dfn3_out.f32"
    stats_path = work_dir / "dfn3_stats.json"
    write_raw(raw_in, signal48)
    run_tool(
        tools_dir / "dfn3",
        [
            "--input",
            str(raw_in),
            "--output",
            str(raw_out),
            "--stats",
            str(stats_path),
            "--repeats",
            str(repeats),
        ],
    )
    return read_raw(raw_out), json.loads(stats_path.read_text())


def run_onnx_model(
    model: str,
    model_paths: dict[str, Path],
    signal48: np.ndarray,
    stream=None,
    timings: list[float] | None = None,
    infer_timings: list[float] | None = None,
):
    if stream is None:
        stream = DPdfNetStream(model_paths["dpdfnet2"]) if model == "dpdfnet2" else GigaEdgeStream(model_paths["gigaedge"])
    return stream.process(signal48, timings=timings, infer_timings=infer_timings)


def percentile(values: list[float] | np.ndarray, p: float) -> float:
    return float(np.percentile(np.asarray(values, dtype=np.float64), p))


def summarize_timings(
    frame_ms: list[float], pass_rtf: list[float], hop_samples: int
) -> dict:
    frame = np.asarray(frame_ms, dtype=np.float64)
    rtf = np.asarray(pass_rtf, dtype=np.float64)
    return {
        "hop_ms": round(hop_samples / SR * 1000.0, 3),
        "frames_measured": int(frame.size),
        "passes": int(rtf.size),
        "frame_ms_p50": round(percentile(frame, 50), 4),
        "frame_ms_p95": round(percentile(frame, 95), 4),
        "frame_ms_p99": round(percentile(frame, 99), 4),
        "frame_ms_max": round(float(frame.max()), 4),
        "pass_rtf_p50": round(percentile(rtf, 50), 5),
        "pass_rtf_p99": round(percentile(rtf, 99), 5),
        "pass_rtf_max": round(float(rtf.max()), 5),
        "realtime_1x_ok_p99": bool(percentile(rtf, 99) < 1.0),
    }


def model_delay_meta(model: str, tools_dir: Path) -> dict:
    if model == "dfn3":
        # Read from a tiny raw input so the embedded model schema is queried once.
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            signal = np.zeros(480 * 60, dtype=np.float32)
            _, stats = run_dfn3(tools_dir, path, signal, repeats=0)
            return {
                "backend": "deep-filter-rt 0.2.1 (tract, embedded DeepFilterNet3)",
                "model_delay_samples": int(stats["delay_samples"]),
                "model_delay_ms": round(stats["delay_ms"], 3),
                "window_samples": 960,
                "hop_samples": 480,
                "source": "DfTract::delay()",
            }
    if model == "dpdfnet2":
        return {
            "backend": "onnxruntime CPU 1 thread, dpdfnet2_48khz_hr.onnx",
            "window_samples": 960,
            "hop_samples": 480,
            "declared_first_output_ms": 20.0,
            "source": "causal STFT window/hop plus measured streaming offset",
        }
    if model == "gigaedge":
        return {
            "backend": "onnxruntime CPU 1 thread, gigaedge_quality48.onnx",
            "window_samples": 1536,
            "hop_samples": 768,
            "declared_output_delay_ms": 16.0,
            "source": "quality48 config 32 ms window / 16 ms hop; measured streaming offset",
        }
    raise ValueError(model)


# ---------------------------------------------------------------------------
# Baseline comparison gate


def metric_get(report: dict, path: tuple) -> float | None:
    node = report
    for key in path:
        if not isinstance(node, dict) or key not in node:
            return None
        node = node[key]
    return float(node) if isinstance(node, (int, float)) else None


def compare_to_baseline(report: dict, baseline: dict, thresholds: dict) -> dict:
    checks = []
    violations = []

    def check(label: str, new: float | None, old: float | None, max_drop: float) -> None:
        if new is None or old is None:
            return
        delta = new - old
        passed = delta >= -max_drop
        checks.append(
            {
                "metric": label,
                "baseline": old,
                "new": new,
                "delta": round(delta, 4),
                "max_drop": max_drop,
                "passed": passed,
            }
        )
        if not passed:
            violations.append(f"{label}: {old:.4f} -> {new:.4f} (drop {-delta:.4f} > {max_drop})")

    metric_limits = thresholds["metric_regression"]
    # Denoiser fixtures: compare enhanced outputs and input baseline-like rows.
    base_den = baseline.get("denoisers", {}).get("fixtures", {})
    new_den = report.get("denoisers", {}).get("fixtures", {})
    for condition, base_entry in base_den.items():
        new_entry = new_den.get(condition)
        if not new_entry:
            continue
        for model, base_metrics in base_entry.get("metrics", {}).items():
            new_metrics = new_entry.get("metrics", {}).get(model)
            if not new_metrics:
                continue
            check(
                f"denoisers.{condition}.{model}.dnsmos.p808_mos",
                metric_get(new_metrics, ("dnsmos", "p808_mos")),
                metric_get(base_metrics, ("dnsmos", "p808_mos")),
                metric_limits["dnsmos_p808"],
            )
            check(
                f"denoisers.{condition}.{model}.dnsmos.ovrl_mos",
                metric_get(new_metrics, ("dnsmos", "ovrl_mos")),
                metric_get(base_metrics, ("dnsmos", "ovrl_mos")),
                metric_limits["dnsmos_ovrl"],
            )
            check(
                f"denoisers.{condition}.{model}.pesq_wb",
                metric_get(new_metrics, ("pesq_wb",)),
                metric_get(base_metrics, ("pesq_wb",)),
                metric_limits["pesq_wb"],
            )
            check(
                f"denoisers.{condition}.{model}.si_sdr_db",
                metric_get(new_metrics, ("si_sdr_db",)),
                metric_get(base_metrics, ("si_sdr_db",)),
                metric_limits["si_sdr_db"],
            )

    # Opus loss runs keyed by profile + pattern.
    base_loss = {
        (run["mode"], run["pattern"]): run
        for run in baseline.get("opus_loss", {}).get("runs", [])
    }
    for run in report.get("opus_loss", {}).get("runs", []):
        old = base_loss.get((run["mode"], run["pattern"]))
        if not old:
            continue
        for key, limit_key in (
            ("plcmos_v2", "plcmos"),
            ("si_sdr_db", "si_sdr_db"),
            ("pesq_wb", "pesq_wb"),
        ):
            check(
                f"opus_loss.{run['mode']}.{run['pattern']}.{key}",
                metric_get(run, (key,)),
                metric_get(old, (key,)),
                metric_limits[limit_key],
            )
        check(
            f"opus_loss.{run['mode']}.{run['pattern']}.dnsmos.p808_mos",
            metric_get(run, ("dnsmos", "p808_mos")),
            metric_get(old, ("dnsmos", "p808_mos")),
            metric_limits["dnsmos_p808"],
        )

    # AEC scenarios.
    base_aec = baseline.get("aec", {}).get("scenarios", {})
    for scenario, base_variants in base_aec.items():
        new_variants = report.get("aec", {}).get("scenarios", {}).get(scenario, {})
        for variant, base_metrics in base_variants.items():
            new_metrics = new_variants.get(variant)
            if not new_metrics:
                continue
            check(
                f"aec.{scenario}.{variant}.aecmos.echo_mos",
                metric_get(new_metrics, ("aecmos", "echo_mos")),
                metric_get(base_metrics, ("aecmos", "echo_mos")),
                metric_limits["aecmos_echo"],
            )
            check(
                f"aec.{scenario}.{variant}.aecmos.deg_mos",
                metric_get(new_metrics, ("aecmos", "deg_mos")),
                metric_get(base_metrics, ("aecmos", "deg_mos")),
                metric_limits["aecmos_deg"],
            )

    # Delay budget: report exceedance for stress profiles, gate baseline p95 and regressions.
    delay_limits = thresholds["delay_budget"]
    base_profiles = {
        entry["profile"]["name"]: entry
        for entry in baseline.get("delay_budget", {}).get("profiles", [])
    }
    for entry in report.get("delay_budget", {}).get("profiles", []):
        name = entry["profile"]["name"]
        old = base_profiles.get(name)
        p95_old = None if old is None else old["total_ms"]["suppression_enabled"]["p95_ms"]
        p95_new = entry["total_ms"]["suppression_enabled"]["p95_ms"]
        if p95_old is not None:
            delta = p95_new - p95_old
            passed = delta <= delay_limits["max_p95_regression_ms"]
            checks.append(
                {
                    "metric": f"delay_budget.{name}.p95_ms",
                    "baseline": p95_old,
                    "new": p95_new,
                    "delta": round(delta, 4),
                    "max_drop": -delay_limits["max_p95_regression_ms"],
                    "passed": passed,
                }
            )
            if not passed:
                violations.append(
                    f"delay_budget.{name}.p95_ms: {p95_old:.2f} -> {p95_new:.2f} ms"
                )
        if name == "lan_baseline" and p95_new > delay_limits["lan_baseline_p95_budget_ms"]:
            violations.append(
                f"delay_budget.lan_baseline.p95_ms {p95_new:.2f} exceeds "
                f"{delay_limits['lan_baseline_p95_budget_ms']} ms budget"
            )
        if entry["g114"]["p95_exceeds_planning"] and entry["profile"].get("source") == "existing_harness_profile":
            # Report, do not fail: G.114 planning-limit exceedance is recorded.
            pass
    return {
        "checks": checks,
        "violations": violations,
        "passed": not violations,
        "note": (
            "High-jitter G.114 exceedance is reported, not failed; only baseline LAN p95 "
            "budget, p95 regression, and metric regressions fail."
        ),
    }


# ---------------------------------------------------------------------------
# Report rendering


def format_metrics(metrics: dict) -> str:
    dns = metrics.get("dnsmos", {})
    pesq_val = metrics.get("pesq_wb")
    return (
        f"{dns.get('p808_mos', float('nan')):.3f} | "
        f"{dns.get('ovrl_mos', float('nan')):.3f} / "
        f"{dns.get('sig_mos', float('nan')):.3f} / "
        f"{dns.get('bak_mos', float('nan')):.3f} | "
        f"{'n/a' if pesq_val is None else f'{pesq_val:.3f}'} | "
        f"{metrics.get('si_sdr_db', float('nan')):.2f} | "
        f"{metrics.get('plcmos_v2', float('nan')):.3f}"
    )


def render_markdown(report: dict) -> str:
    env = report["environment"]
    lines = []
    lines.append("# Voice objective quality and delay baseline")
    lines.append("")
    lines.append(f"Generated {report['generated_at']} by `scripts/audio-quality/run.sh`.")
    lines.append("")
    lines.append("## Environment and sample counts")
    lines.append("")
    lines.append(f"- Host: {env['platform']} / {env['cpu']} / {env['macos']}")
    lines.append(
        f"- Python {env['python']}, numpy {env['numpy']}, scipy {env['scipy']}, "
        f"onnxruntime {env['onnxruntime']}, librosa {env['librosa']}, "
        f"speechmos {env['speechmos']}, pesq {env['pesq']}"
    )
    lines.append(f"- Rust toolchain: {env['rustc']}")
    lines.append(f"- Fixtures: {report['ui_fixture_summary']}")
    lines.append(f"- Denoiser sample counts: {report['sample_counts']['denoisers']}")
    lines.append(f"- Opus loss sample counts: {report['sample_counts']['opus_loss']}")
    lines.append(f"- AEC sample counts: {report['sample_counts']['aec']}")
    lines.append(
        f"- Delay profiles: {report['sample_counts']['delay_budget']} (500 frames / 10 s each)"
    )
    lines.append("")
    lines.append("## Denoiser quality on deterministic fixtures")
    lines.append("")
    lines.append(
        "Columns: DNSMOS P.808 | DNSMOS P.835 (OVRL / SIG / BAK) | PESQ-WB | SI-SDR dB."
    )
    lines.append("Intrusive metrics are computed against the unscaled clean reference after "
                 "compensating each model's measured algorithmic delay; warm-up prefix is 0.48 s.")
    lines.append("")
    lines.append("| Condition | Model | P.808 | OVRL / SIG / BAK | PESQ-WB | SI-SDR dB |")
    lines.append("|---|---|---:|---|---:|---:|")
    for condition, entry in report["denoisers"]["fixtures"].items():
        for model in ("none", "dfn3", "dpdfnet2", "gigaedge"):
            metrics = entry["metrics"].get(model)
            if not metrics:
                continue
            dns = metrics["dnsmos"]
            pesq_val = "n/a" if metrics["pesq_wb"] is None else f"{metrics['pesq_wb']:.3f}"
            lines.append(
                f"| {condition} | {model} | {dns['p808_mos']:.3f} | "
                f"{dns['ovrl_mos']:.3f} / {dns['sig_mos']:.3f} / {dns['bak_mos']:.3f} | "
                f"{pesq_val} | {metrics['si_sdr_db']:.2f} |"
            )
    lines.append("")
    lines.append("### Denoiser delay, CPU and packaging")
    lines.append("")
    lines.append(
        "RTF = wall time / audio duration on one thread; p99 over per-frame and per-pass samples."
    )
    lines.append("")
    lines.append("| Model | Delay (measured / structural) | Frame ms p50/p99 | Pass RTF p50/p99 | Weights / runtime size |")
    lines.append("|---|---|---|---|---|")
    for model in ("dfn3", "dpdfnet2", "gigaedge"):
        meta = report["denoisers"]["models"][model]
        delay = meta["delay"]
        cpu = meta["cpu"]
        lines.append(
            f"| {model} | {delay['measured_delay_ms']:.2f} ms measured "
            f"({delay['measured_delay_samples']} samples); {delay['delay_detail']} | "
            f"{cpu['frame_ms_p50']:.3f} / {cpu['frame_ms_p99']:.3f} | "
            f"{cpu['pass_rtf_p50']:.4f} / {cpu['pass_rtf_p99']:.4f} | "
            f"{meta['packaging']['weights_mb']:.1f} MB weights; {meta['packaging']['runtime_note']} |"
        )
    lines.append("")
    dpdf_delay = report["denoisers"]["models"]["dpdfnet2"]["delay"]["measured_delay_ms"]
    giga_delay = report["denoisers"]["models"]["gigaedge"]["delay"]["measured_delay_ms"]
    lines.append(
        "Delay gate (30 ms lookahead spec): DeepFilterNet3 30 ms; "
        f"DPDFNet2 48 kHz HR {dpdf_delay:.1f} ms "
        f"({'exceeds' if dpdf_delay > 30 else 'within'} spec); "
        f"GigaEdge quality48 {giga_delay:.1f} ms "
        f"({'exceeds' if giga_delay > 30 else 'within'} spec)."
    )
    lines.append("")
    lines.append("## Opus packet loss: PLC vs FEC vs DRED")
    lines.append("")
    lines.append(
        "Real libopus 1.6.x roundtrip on `clean_a.wav` (4.0 s, 200 x 20 ms packets) with deterministic "
        "seeded loss masks; decoder order is FEC -> DRED -> neural PLC (complexity 7, OSCE BWE), "
        "mirroring `playback.rs`. PLCMOS v2 uses a fixed rater seed."
    )
    lines.append("")
    lines.append("| Pattern | Mode | Bitrate | Lost | FEC rec | DRED rec | PLC | PLCMOS | P.808 | PESQ-WB | SI-SDR dB |")
    lines.append("|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for run in report["opus_loss"]["runs"]:
        pesq_val = "n/a" if run["pesq_wb"] is None else f"{run['pesq_wb']:.3f}"
        lines.append(
            f"| {run['pattern']} | {run['mode']} | {run['stats']['bitrate']} | "
            f"{run['stats']['lost']} | {run['stats']['fec_recoveries']} | "
            f"{run['stats']['dred_recoveries']} | {run['stats']['plc_concealments']} | "
            f"{run['plcmos_v2']:.3f} | {run['dnsmos']['p808_mos']:.3f} | "
            f"{pesq_val} | {run['si_sdr_db']:.2f} |"
        )
    lines.append("")
    lines.append("DRED parse-window fix: before the fix, `playback.rs` passed `max_samples=offset` (960 at gap=1) "
                 "to `opus_dred_parse`; libopus 1.6.x reported 720 available samples (<960), so isolated gaps fell "
                 "back to PLC (dred10 random_10: 0/20 DRED recoveries; a max_samples=48000 probe reported 4560 and "
                 "recovered 3/3 isolated losses). Current `playback.rs` parses the full 104-frame DRED window "
                 "(104*FRAME_SAMPLES), mirrored by the tool; the rows above are post-fix.")
    lines.append("")
    lines.append("## AEC residual echo and post-filter interaction")
    lines.append("")
    lines.append(
        "Production NLMS AEC (`crates/client/src/audio/aec.rs`) runs offline on deterministic "
        "far-end clean_b echo (48 ms delay, sparse early reflections over 30 ms) with and without near-end clean_a; "
        "AECMOS is evaluated on the 48 kHz model with the matching talk type."
    )
    lines.append("")
    lines.append("| Scenario | Variant | AECMOS echo | AECMOS deg | P.808 | PESQ-WB | SI-SDR dB | Echo reduction dB |")
    lines.append("|---|---|---:|---:|---:|---:|---:|---:|")
    for scenario, variants in report["aec"]["scenarios"].items():
        for variant, metrics in variants.items():
            aecmos = metrics["aecmos"]
            pesq_val = "n/a" if metrics.get("pesq_wb") is None else f"{metrics['pesq_wb']:.3f}"
            sisdr = "n/a" if metrics.get("si_sdr_db") is None else f"{metrics['si_sdr_db']:.2f}"
            lines.append(
                f"| {scenario} | {variant} | {aecmos['echo_mos']:.3f} | {aecmos['deg_mos']:.3f} | "
                f"{metrics['dnsmos']['p808_mos']:.3f} | {pesq_val} | {sisdr} | "
                f"{metrics['echo_reduction_db']:.2f} |"
            )
    lines.append("")
    lines.append("## Mouth-to-ear delay budget")
    lines.append("")
    lines.append(
        "Assumptions (device buffers cannot be measured statically): "
        f"capture device buffer {report['delay_budget']['assumptions']['capture_device_buffer_ms']:.0f} ms, "
        f"capture frame assembly {report['delay_budget']['assumptions']['capture_frame_assembly_ms']:.0f} ms, "
        f"Opus encode lookahead {report['delay_budget']['assumptions']['encode_lookahead_ms']:.1f} ms (measured), "
        f"output feeder cushion {report['delay_budget']['assumptions']['output_feeder_cushion_ms']:.0f} ms + "
        f"callback period {report['delay_budget']['assumptions']['output_callback_period_ms']:.0f} ms + "
        f"hardware/DAC {report['delay_budget']['assumptions']['output_device_hardware_ms']:.0f} ms. "
        "Suppression lookahead is 0 ms off / 30 ms enabled (DFN3 shared three-frame alignment)."
    )
    lines.append("")
    lines.append("| Profile | Network p50/p95 | Jitter buffer p50/p95 | Total p50/p95 (off) | Total p50/p95 (enabled) | G.114 150 ms | G.114 400 ms |")
    lines.append("|---|---:|---:|---:|---:|---|---|")
    for entry in report["delay_budget"]["profiles"]:
        off = entry["total_ms"]["suppression_off"]
        on = entry["total_ms"]["suppression_enabled"]
        lines.append(
            f"| {entry['profile']['name']} | "
            f"{entry['network_ms']['p50_ms']:.1f} / {entry['network_ms']['p95_ms']:.1f} | "
            f"{entry['jitter_buffer_ms']['p50_ms']:.1f} / {entry['jitter_buffer_ms']['p95_ms']:.1f} | "
            f"{off['p50_ms']:.1f} / {off['p95_ms']:.1f} | "
            f"{on['p50_ms']:.1f} / {on['p95_ms']:.1f} | "
            f"{'EXCEEDS' if entry['g114']['p95_exceeds_transparent'] else 'ok'} | "
            f"{'EXCEEDS' if entry['g114']['p95_exceeds_planning'] else 'ok'} |"
        )
    lines.append("")
    lines.append(
        "Exceedance is reported rather than failed for high-jitter profiles. "
        "The LAN baseline p95 is the gated budget; jitter buffer delay is the dominant variable stage "
        "as profile latency/jitter rises."
    )
    lines.append("")
    lines.append("## Gate evaluation and subjective anchor")
    lines.append("")
    lines.append(
        "Thresholds proposed in the baseline JSON: PLCMOS/DNSMOS/AECMOS regression > 0.15, "
        "PESQ-WB > 0.10, SI-SDR > 0.5 dB, baseline LAN p95 > 150 ms, p95 regression > 5 ms. "
        "`harness.py --compare <baseline.json>` enforces them; high-jitter G.114 exceedance is informational."
    )
    lines.append("")
    lines.append("| Candidate | Mean DNSMOS P.808 (Δ vs DFN3) | Mean DNSMOS OVRL (Δ) | Mean PESQ-WB (Δ) | Mean SI-SDR (Δ) | Algorithmic delay | Gate |")
    lines.append("|---|---:|---:|---:|---:|---:|---|")
    for model in ("dpdfnet2", "gigaedge"):
        gate = report["gate_evaluation"][model]
        lines.append(
            f"| {model} | {gate['p808_mean']:.3f} ({gate['p808_delta']:+.3f}) | "
            f"{gate['ovrl_mean']:.3f} ({gate['ovrl_delta']:+.3f}) | "
            f"{gate['pesq_mean']:.3f} ({gate['pesq_delta']:+.3f}) | "
            f"{gate['sisdr_mean']:.2f} ({gate['sisdr_delta']:+.2f}) | "
            f"{gate['delay_ms']:.1f} ms | {gate['recommendation']} |"
        )
    lines.append("")
    lines.append(
        "Subjective anchor for large perceptual changes (not run by this automated harness): "
        "ITU-T P.800 DMOS or P.808 crowdsourced MOS for overall conversational quality, "
        "P.835 for noise suppression (SIG/BAK/OVRL), and MUSHRA for codec/denoiser comparisons. "
        "Run on real recorded calls (keyboard, fan, babble, quiet speech, double-talk) before adopting "
        "a replacement denoiser or after a large DSP/encoder change; PESQ/SI-SDR/PLCMOS are fixtures-only "
        "proxies for live traffic."
    )
    lines.append("")
    lines.append("## Limitations")
    lines.append("")
    lines.append(
        "- Fixtures are macOS `say` TTS and deterministic synthetic noise, not real recorded calls; "
        "TTS spectral characteristics differ from live microphones."
    )
    lines.append(
        "- x86_64 CPU/RTF and device loopback latency were not measured natively on this Apple Silicon host; "
        "the delay budget states its device assumptions."
    )
    lines.append(
        "- GigaEdge `quality48` was run through a Python/onnxruntime reproduction of the C++ streaming "
        "reference (periodic Hann 32 ms window / 16 ms hop, complex mask decompression, state tensors); "
        "it was not linked against the official C++ SDK. ONNX Runtime CPU build overhead is included in "
        "wrapper frame timing and reported separately for session.run when available."
    )
    lines.append(
        "- PLCMOS rater embeddings are stochastic in speechmos; this baseline seeds numpy before each "
        "call and reports one fixed-seed score. DNSMOS uses 16 kHz downsampled 9.01 s windows."
    )
    lines.append(
        "- NISQA v2 and SIGMOS are scored separately by `scripts/audio-quality/nisqa_sigmos.sh` "
        "(`nisqa-sigmos-baseline.json`); NISQA weights are CC BY-NC-SA 4.0 non-commercial; AECMOS final "
        "judgement still needs real recordings and blind listening where large changes are proposed."
    )
    lines.append("")
    lines.append("## Files")
    lines.append("")
    lines.append("- `scripts/audio-quality/run.sh` — setup (temp venv + temp Rust tools + pinned ONNX weights) and run")
    lines.append("- `scripts/audio-quality/harness.py` — metrics, fixtures, comparison gate")
    lines.append("- `scripts/audio-quality/denoisers.py` — ONNX streaming wrappers and pinned weight downloads")
    lines.append("- `scripts/audio-quality/nisqa_sigmos.sh` / `nisqa_sigmos.py` — separate temp-venv NISQA v2 + SIGMOS P.804 scoring")
    lines.append("- `scripts/audio-quality/delay_budget.py` — impairment/playback model and stage assumptions")
    lines.append("- `scripts/audio-quality/tools/` — temp-compiled `dfn3`, `opus_loss`, `aec` runners")
    lines.append("- `scripts/audio-quality/fixtures/` — committed TTS speech fixtures")
    lines.append("- `.scratch/audio-transmission/baseline/voice-quality-baseline.json` — machine-readable baseline")
    lines.append("- `.scratch/audio-transmission/baseline/nisqa-sigmos-baseline.json` — NISQA v2 / SIGMOS denoiser scores")
    lines.append("")
    return "\n".join(lines)


# ---------------------------------------------------------------------------
# Main


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tools-dir", type=Path, required=True)
    parser.add_argument("--models-dir", type=Path, required=True)
    parser.add_argument("--fixtures-dir", type=Path, default=HERE / "fixtures")
    parser.add_argument(
        "--baseline-dir",
        type=Path,
        default=REPO_ROOT / ".scratch/audio-transmission/baseline",
    )
    parser.add_argument("--work-dir", type=Path, default=Path("/tmp/voiceq-work"))
    parser.add_argument("--compare", type=Path, default=None)
    parser.add_argument("--repeats", type=int, default=5)
    return parser.parse_args()


def command_version(command: list[str]) -> str:
    try:
        out = subprocess.run(command, capture_output=True, text=True, check=False)
        return (out.stdout or out.stderr).strip().splitlines()[0]
    except Exception:
        return "unknown"


def main() -> int:
    args = parse_args()
    args.work_dir.mkdir(parents=True, exist_ok=True)
    args.baseline_dir.mkdir(parents=True, exist_ok=True)

    import importlib.metadata as metadata

    refs = {
        "a": load_fixture(args.fixtures_dir / "clean_a.wav"),
        "b": load_fixture(args.fixtures_dir / "clean_b.wav"),
        "c": load_fixture(args.fixtures_dir / "clean_c.wav"),
    }
    conditions = build_conditions(refs)
    aec_scenarios = build_aec_scenarios(refs)
    model_paths = ensure_models(args.models_dir)

    # Calibration signals: prepend warm-up and append zero tail.
    def extend(signal: np.ndarray) -> np.ndarray:
        return np.concatenate(
            [signal[:WARMUP], signal, np.zeros(TAIL, dtype=np.float32)]
        ).astype(np.float32)

    # 1. Measure algorithmic delay for each denoiser on clean speech.
    calibration_input = extend(refs["a"])
    stream_cache = {}
    raw_calibration = {}
    raw_calibration["dfn3"], _ = run_dfn3(
        args.tools_dir, args.work_dir, calibration_input, repeats=0
    )
    for model in ("dpdfnet2", "gigaedge"):
        stream = (
            DPdfNetStream(model_paths["dpdfnet2"])
            if model == "dpdfnet2"
            else GigaEdgeStream(model_paths["gigaedge"])
        )
        stream_cache[model] = stream
        raw_calibration[model] = stream.process(calibration_input)

    model_info = {}
    measured_lags = {}
    for model in ("dfn3", "dpdfnet2", "gigaedge"):
        lag = estimate_lag(calibration_input, raw_calibration[model], max_lag=3200)
        measured_lags[model] = lag
        meta = model_delay_meta(model, args.tools_dir)
        if model == "dfn3":
            assert lag == meta["model_delay_samples"], (
                f"DFN3 measured lag {lag} differs from DfTract delay {meta['model_delay_samples']}"
            )
        weights = None
        if model in ONNX_MODELS:
            weights_path = model_paths[model]
            weights = {
                "weights_sha256": sha256_file(weights_path),
                "weights_bytes": weights_path.stat().st_size,
                "weights_mb": round(weights_path.stat().st_size / 1e6, 2),
            }
        else:
            binary = args.tools_dir / "dfn3"
            weights = {
                "weights_sha256": "embedded in deep-filter-rt 0.2.1 crate",
                "weights_bytes": None,
                "weights_mb": round(binary.stat().st_size / 1e6, 2) if binary.exists() else None,
            }
        model_info[model] = {
            "label": DENOISER_LABELS[model],
            "delay": {
                "measured_delay_samples": lag,
                "measured_delay_ms": round(lag / SR * 1000.0, 3),
                **meta,
                "delay_detail": (
                    f"window {meta['window_samples']} / hop {meta['hop_samples']} samples"
                ),
            },
            "packaging": weights,
        }

    # 2. Denoiser quality across conditions.
    denoiser_fixtures = {}
    for condition_name, condition in conditions.items():
        noisy = condition["input"]
        reference = condition["reference"]
        entry = {
            "reference_fixture": condition["reference_fixture"],
            "noise": condition["noise"],
            "snr_db": condition["snr_db"],
            "metrics": {},
        }
        if "note" in condition:
            entry["note"] = condition["note"]
        input_metrics = score_audio(reference, noisy)
        entry["metrics"]["none"] = input_metrics
        extended = extend(noisy)
        for model in ("dfn3", "dpdfnet2", "gigaedge"):
            if model == "dfn3":
                raw, _ = run_dfn3(args.tools_dir, args.work_dir, extended, repeats=0)
            else:
                stream_cache[model].reset()
                raw = stream_cache[model].process(extended)
                stream_cache[model].reset()
            enhanced = align_trim(raw, WARMUP + measured_lags[model], SEG_LEN)
            entry["metrics"][model] = score_audio(reference, enhanced)
        denoiser_fixtures[condition_name] = entry
        print(f"scored condition {condition_name}", flush=True)

    # 3. Denoiser CPU / RTF benchmark on the fan condition (4 s + warm-up/tail).
    benchmark_signal = extend(conditions["fan"]["input"])
    benchmark_audio_seconds = len(benchmark_signal) / SR
    for model in ("dfn3", "dpdfnet2", "gigaedge"):
        if model == "dfn3":
            _, stats = run_dfn3(
                args.tools_dir, args.work_dir, benchmark_signal, repeats=args.repeats
            )
            frame_ms = [value / 1e6 for value in stats["frame_ns"]]
            pass_rtf = [
                value / 1e9 / benchmark_audio_seconds for value in stats["pass_ns"]
            ]
            cpu = summarize_timings(frame_ms, pass_rtf, 480)
            cpu["timing_scope"] = "DfTract::process (STFT/features/model/postfilter), Rust release"
        else:
            stream = (
                DPdfNetStream(model_paths["dpdfnet2"])
                if model == "dpdfnet2"
                else GigaEdgeStream(model_paths["gigaedge"])
            )
            # Untimed warm-up pass.
            stream.process(benchmark_signal)
            frame_ms: list[float] = []
            infer_ms: list[float] = []
            pass_rtf: list[float] = []
            for _ in range(args.repeats):
                stream.reset()
                timings: list[float] = []
                infer: list[float] = []
                started = time.perf_counter()
                stream.process(benchmark_signal, timings=timings, infer_timings=infer)
                elapsed = time.perf_counter() - started
                frame_ms.extend(timings)
                infer_ms.extend(infer)
                pass_rtf.append(elapsed / benchmark_audio_seconds)
            cpu = summarize_timings(frame_ms, pass_rtf, stream.hop)
            cpu["session_run_ms_p50"] = round(percentile(infer_ms, 50), 4)
            cpu["session_run_ms_p99"] = round(percentile(infer_ms, 99), 4)
            cpu["timing_scope"] = (
                "Python wrapper (STFT/ISTFT + ONNX session.run, 1 CPU thread); "
                "session_run_ms excludes numpy STFT/ISTFT"
            )
        model_info[model]["cpu"] = cpu
        print(f"benchmarked {model}: {cpu}", flush=True)

    # Export sizes/runtime packaging notes.
    onnxruntime_dir = Path(
        sys.modules["onnxruntime"].__file__
    ).resolve().parent / "capi"
    onnxruntime_size = (
        sum(p.stat().st_size for p in onnxruntime_dir.glob("*") if p.is_file()) / 1e6
        if onnxruntime_dir.exists()
        else None
    )
    for model in ("dpdfnet2", "gigaedge"):
        model_info[model]["packaging"]["runtime_note"] = (
            f"onnxruntime {metadata.version('onnxruntime')} CPU wheel "
            f"(capi {onnxruntime_size:.1f} MB)" if onnxruntime_size is not None else "onnxruntime"
        )
        model_info[model]["packaging"]["weights_mb"] = round(
            model_paths[model].stat().st_size / 1e6, 2
        )
    model_info["dfn3"]["packaging"]["runtime_note"] = (
        f"tract embedded in deep-filter-rt 0.2.1; tool binary "
        f"{model_info['dfn3']['packaging']['weights_mb']:.1f} MB (includes Rust runtime)"
        if model_info["dfn3"]["packaging"]["weights_mb"]
        else "deep-filter-rt embedded model"
    )
    model_info["dfn3"]["packaging"]["weights_mb"] = 2.8
    model_info["dfn3"]["packaging"]["weights_note"] = (
        "DeepFilterNet3 ONNX weights embedded in the existing client crate; "
        "no new runtime dependency"
    )

    # 4. Opus loss simulation.
    opus_frames = SEG_LEN // 960
    opus_work = args.work_dir / "opus"
    opus_work.mkdir(parents=True, exist_ok=True)
    opus_input = opus_work / "clean_a.f32"
    write_raw(opus_input, refs["a"])

    def make_mask(pattern: str, desired_rate: float, frames: int) -> list[int]:
        if pattern == "clean":
            return [0] * frames
        if pattern.startswith("random_"):
            rng = np.random.default_rng(SEED + int(round(desired_rate * 1000)))
            return [1 if value < desired_rate else 0 for value in rng.random(frames)]
        if pattern == "burst3_every20":
            return [1 if 5 <= (index % 20) < 8 else 0 for index in range(frames)]
        if pattern == "burst5_every25":
            return [1 if 10 <= (index % 25) < 15 else 0 for index in range(frames)]
        raise ValueError(pattern)

    loss_patterns = [
        ("clean", 0.0),
        ("random_10", 0.10),
        ("random_20", 0.20),
        ("random_40", 0.40),
        ("burst3_every20", 0.15),
        ("burst5_every25", 0.20),
    ]
    loss_modes = [
        {
            "mode": "plc",
            "bitrate": 32000,
            "loss_perc": 10,
            "complexity": 6,
            "inband_fec": 0,
            "dred_frames": 0,
            "description": "32 kbps, 10% loss hint, FEC off, DRED off; neural PLC fallback",
        },
        {
            "mode": "fec",
            "bitrate": 32000,
            "loss_perc": 10,
            "complexity": 6,
            "inband_fec": 1,
            "dred_frames": 0,
            "description": "production default: 32 kbps, 10% loss hint, LBRR FEC on, DRED off",
        },
        {
            "mode": "dred10",
            "bitrate": 24000,
            "loss_perc": 25,
            "complexity": 6,
            "inband_fec": 0,
            "dred_frames": 10,
            "description": "production protected: 24 kbps, 25% loss hint, DRED 10 frames",
        },
        {
            "mode": "dred5",
            "bitrate": 22000,
            "loss_perc": 40,
            "complexity": 6,
            "inband_fec": 0,
            "dred_frames": 5,
            "description": "production emergency: 22 kbps, 40% loss hint, DRED 5 frames",
        },
    ]
    mask_paths = {}
    for pattern, rate in loss_patterns:
        path = opus_work / f"{pattern}.mask"
        mask = make_mask(pattern, rate, opus_frames)
        path.write_text("".join("1" if value else "0" for value in mask))
        mask_paths[pattern] = path

    opus_runs = []
    codec_lag = None
    max_payload_bytes = 80
    encode_lookahead_ms = 6.5
    for mode in loss_modes:
        for pattern, desired_rate in loss_patterns:
            out_raw = opus_work / f"{mode['mode']}_{pattern}.f32"
            stats_path = opus_work / f"{mode['mode']}_{pattern}.json"
            run_tool(
                args.tools_dir / "opus_loss",
                [
                    "--input",
                    str(opus_input),
                    "--output",
                    str(out_raw),
                    "--loss-mask",
                    str(mask_paths[pattern]),
                    "--stats",
                    str(stats_path),
                    "--bitrate",
                    str(mode["bitrate"]),
                    "--loss-perc",
                    str(mode["loss_perc"]),
                    "--complexity",
                    str(mode["complexity"]),
                    "--inband-fec",
                    str(mode["inband_fec"]),
                    "--dred-frames",
                    str(mode["dred_frames"]),
                ],
            )
            stats = json.loads(stats_path.read_text())
            decoded = read_raw(out_raw)
            if codec_lag is None and pattern == "clean":
                codec_lag = estimate_lag(refs["a"], decoded, max_lag=1000)
            if pattern == "clean":
                encode_lookahead_ms = float(stats["encoder_lookahead_ms"])
            max_payload_bytes = max(max_payload_bytes, int(stats["max_payload_bytes"]))
            aligned = decoded[codec_lag : codec_lag + SEG_LEN]
            ref_trim = refs["a"][: len(aligned)]
            metrics = score_audio(ref_trim, aligned, include_plcmos=True)
            run_entry = {
                "mode": mode["mode"],
                "mode_description": mode["description"],
                "pattern": pattern,
                "desired_loss_rate": desired_rate,
                "stats": stats,
                **metrics,
            }
            opus_runs.append(run_entry)
            print(
                f"opus mode={mode['mode']} pattern={pattern} lost={stats['lost']} "
                f"plcmos={metrics['plcmos_v2']:.3f}",
                flush=True,
            )

    opus_loss = {
        "fixture": "clean_a.wav",
        "frames": opus_frames,
        "frame_ms": 20,
        "codec_lag_samples_measured": codec_lag,
        "encoder_lookahead_ms": encode_lookahead_ms,
        "modes": loss_modes,
        "patterns": [
            {"name": name, "desired_loss_rate": rate}
            for name, rate in loss_patterns
        ],
        "max_payload_bytes": max_payload_bytes,
        "observations": [
            "Before the playback.rs fix, parse_dred max_samples=offset (960 at gap=1) made libopus 1.6.x report 720 available DRED samples (<960), so isolated gaps fell back to PLC (dred10 random_10 recovered 0/20; max_samples=48000 probe recovered 3/3 isolated losses and reported 4560).",
            "Current playback.rs parses the full 104-frame DRED window (104*FRAME_SAMPLES) and has a single-frame DRED regression test added with the fix; this tool mirrors the fix and the post-fix baseline rows show isolated and multi-frame gaps recovering via DRED.",
            "FEC (production default profile) recovers isolated gaps with LBRR; DRED recovery counts include gap=1 and multi-frame gaps after the fix.",
        ],
        "total_runs": len(opus_runs),
        "total_lost_packets": int(sum(run["stats"]["lost"] for run in opus_runs)),
        "runs": opus_runs,
    }

    # 5. AEC scenarios and denoiser post-filter interaction.
    aec_work = args.work_dir / "aec"
    aec_work.mkdir(parents=True, exist_ok=True)
    aec_results = {}
    for scenario_name, scenario in aec_scenarios.items():
        lpb = scenario["lpb"]
        mic = scenario["mic"]
        lpb_path = aec_work / f"{scenario_name}_lpb.f32"
        mic_path = aec_work / f"{scenario_name}_mic.f32"
        out_path = aec_work / f"{scenario_name}_aec.f32"
        write_raw(lpb_path, lpb)
        write_raw(mic_path, mic)
        run_tool(
            args.tools_dir / "aec",
            [
                "--lpb",
                str(lpb_path),
                "--mic",
                str(mic_path),
                "--output",
                str(out_path),
            ],
        )
        aec_out = read_raw(out_path)
        variants = {"no_aec": mic, "aec": aec_out}
        aec_extended = extend(aec_out)
        for model in ("dfn3", "dpdfnet2", "gigaedge"):
            if model == "dfn3":
                raw, _ = run_dfn3(args.tools_dir, args.work_dir, aec_extended, repeats=0)
            else:
                stream_cache[model].reset()
                raw = stream_cache[model].process(aec_extended)
                stream_cache[model].reset()
            variants[f"aec+{model}"] = align_trim(
                raw, WARMUP + measured_lags[model], SEG_LEN
            )
        scenario_results = {}
        for variant, enh in variants.items():
            clipped_lpb, _ = clip_audio(lpb)
            clipped_mic, _ = clip_audio(mic)
            clipped_enh, _ = clip_audio(enh)
            aecmos = speechmos.aecmos.run(
                {"lpb": clipped_lpb, "mic": clipped_mic, "enh": clipped_enh},
                sr=48000,
                talk_type=scenario["talk_type"],
                return_df=False,
            )
            entry = {
                "aecmos": {
                    "echo_mos": round(float(aecmos["echo_mos"]), 4),
                    "deg_mos": round(float(aecmos["deg_mos"]), 4),
                    "talk_type": scenario["talk_type"],
                    "model_name": aecmos.get("model_name", "aecmos_48kHz"),
                },
                "rms_in": round(rms(mic), 6),
                "rms_out": round(rms(enh), 6),
                "echo_reduction_db": round(
                    20.0 * np.log10(max(rms(mic), 1e-9) / max(rms(enh), 1e-9)), 3
                ),
            }
            if scenario_name == "double_talk":
                metrics = score_audio(scenario["near"], enh)
                entry["dnsmos"] = metrics["dnsmos"]
                entry["pesq_wb"] = metrics["pesq_wb"]
                entry["si_sdr_db"] = metrics["si_sdr_db"]
            else:
                dns = speechmos.dnsmos.run(
                    clip_audio(to16k(enh))[0], sr=16000, return_df=False
                )
                entry["dnsmos"] = {
                    "p808_mos": round(float(dns["p808_mos"]), 4),
                    "ovrl_mos": round(float(dns["ovrl_mos"]), 4),
                    "sig_mos": round(float(dns["sig_mos"]), 4),
                    "bak_mos": round(float(dns["bak_mos"]), 4),
                }
                entry["pesq_wb"] = None
                entry["si_sdr_db"] = None
            scenario_results[variant] = entry
            print(
                f"aec {scenario_name}/{variant}: echo={entry['aecmos']['echo_mos']:.3f} "
                f"deg={entry['aecmos']['deg_mos']:.3f}",
                flush=True,
            )
        aec_results[scenario_name] = scenario_results

    aec = {
        "description": (
            "Production NLMS AEC from crates/client/src/audio/aec.rs, no AGC/HPF. "
            "AECMOS 48 kHz model with matching talk_type; double-talk PESQ/SI-SDR reference is near clean_a. "
            "Room impulse response is a direct path plus five sparse early reflections inside the NLMS 40 ms tail."
        ),
        "scenarios": aec_results,
    }

    # 6. Delay budget.
    delay_budget = build_delay_budget(
        REPO_ROOT, max_payload_bytes, encode_lookahead_ms
    )

    # 7. Gate evaluation for denoisers against DFN3 on all conditions.
    gate_evaluation = {}
    for model in ("dpdfnet2", "gigaedge"):
        p808 = []
        ovrl = []
        pesq_vals = []
        sisdr_vals = []
        for condition_name in conditions:
            base = denoiser_fixtures[condition_name]["metrics"]["dfn3"]
            cand = denoiser_fixtures[condition_name]["metrics"][model]
            p808.append((cand["dnsmos"]["p808_mos"], base["dnsmos"]["p808_mos"]))
            ovrl.append((cand["dnsmos"]["ovrl_mos"], base["dnsmos"]["ovrl_mos"]))
            if cand["pesq_wb"] is not None and base["pesq_wb"] is not None:
                pesq_vals.append((cand["pesq_wb"], base["pesq_wb"]))
            sisdr_vals.append((cand["si_sdr_db"], base["si_sdr_db"]))
        p808_mean = float(np.mean([pair[0] for pair in p808]))
        p808_base = float(np.mean([pair[1] for pair in p808]))
        ovrl_mean = float(np.mean([pair[0] for pair in ovrl]))
        ovrl_base = float(np.mean([pair[1] for pair in ovrl]))
        pesq_mean = float(np.mean([pair[0] for pair in pesq_vals]))
        pesq_base = float(np.mean([pair[1] for pair in pesq_vals]))
        sisdr_mean = float(np.mean([pair[0] for pair in sisdr_vals]))
        sisdr_base = float(np.mean([pair[1] for pair in sisdr_vals]))
        delay_ms = model_info[model]["delay"]["measured_delay_ms"]
        delay_ok = delay_ms <= 30.0
        clear_win = (
            p808_mean >= p808_base + 0.05
            and pesq_mean >= pesq_base + 0.05
            and sisdr_mean >= sisdr_base + 0.25
        )
        if not delay_ok:
            recommendation = "reject for 30 ms path (delay exceeds spec); optional maximum-quality mode only"
        elif clear_win:
            recommendation = "candidate for adoption after blind listening + x86_64 RTF"
        else:
            recommendation = "reject (no clear perceptual win over DFN3)"
        gate_evaluation[model] = {
            "p808_mean": round(p808_mean, 4),
            "p808_delta": round(p808_mean - p808_base, 4),
            "ovrl_mean": round(ovrl_mean, 4),
            "ovrl_delta": round(ovrl_mean - ovrl_base, 4),
            "pesq_mean": round(pesq_mean, 4),
            "pesq_delta": round(pesq_mean - pesq_base, 4),
            "sisdr_mean": round(sisdr_mean, 4),
            "sisdr_delta": round(sisdr_mean - sisdr_base, 4),
            "delay_ms": delay_ms,
            "delay_ok_30ms": delay_ok,
            "clear_perceptual_win_rule": (
                "mean P.808 +0.05, PESQ-WB +0.05, SI-SDR +0.25 dB over DFN3 on all 6 conditions"
            ),
            "recommendation": recommendation,
        }

    thresholds = {
        "metric_regression": {
            "plcmos": 0.15,
            "dnsmos_p808": 0.15,
            "dnsmos_ovrl": 0.15,
            "pesq_wb": 0.10,
            "si_sdr_db": 0.50,
            "aecmos_echo": 0.15,
            "aecmos_deg": 0.15,
        },
        "delay_budget": {
            "g114_transparent_ms": 150,
            "g114_planning_ms": 400,
            "lan_baseline_p95_budget_ms": 150,
            "max_p95_regression_ms": 5.0,
            "note": "high-jitter profiles report G.114 exceedance; they are not failures",
        },
        "denoiser_adoption": {
            "max_lookahead_ms": 30,
            "rule": "adopt replacement only with clear perceptual win and <=30 ms delay, otherwise keep RNNoise/DFN3 unchanged",
            "subjective_anchor_required": [
                "ITU-T P.800 DMOS",
                "ITU-T P.808 crowdsourced MOS",
                "ITU-T P.835 SIG/BAK/OVRL",
                "MUSHRA for codec/denoiser comparisons",
            ],
        },
    }

    report = {
        "schema_version": 1,
        "generated_at": dt.datetime.now(dt.timezone.utc).isoformat(timespec="seconds"),
        "environment": {
            "platform": platform.platform(),
            "cpu": command_version(["sysctl", "-n", "machdep.cpu.brand_string"]),
            "macos": command_version(["sw_vers", "-productVersion"]),
            "python": platform.python_version(),
            "numpy": metadata.version("numpy"),
            "scipy": metadata.version("scipy"),
            "onnxruntime": metadata.version("onnxruntime"),
            "librosa": metadata.version("librosa"),
            "speechmos": metadata.version("speechmos"),
            "pesq": metadata.version("pesq"),
            "rustc": command_version(["rustc", "--version"]),
        },
        "fixtures": {
            "clean_a.wav": {
                "source": "macOS say -v Samantha, 48 kHz mono s16, trimmed to 4.0 s in harness",
                "sha256": sha256_file(args.fixtures_dir / "clean_a.wav"),
                "bytes": (args.fixtures_dir / "clean_a.wav").stat().st_size,
            },
            "clean_b.wav": {
                "source": "macOS say -v Daniel, 48 kHz mono s16, trimmed to 4.0 s in harness",
                "sha256": sha256_file(args.fixtures_dir / "clean_b.wav"),
                "bytes": (args.fixtures_dir / "clean_b.wav").stat().st_size,
            },
            "clean_c.wav": {
                "source": "macOS say -v Karen, 48 kHz mono s16, trimmed to 4.0 s in harness",
                "sha256": sha256_file(args.fixtures_dir / "clean_c.wav"),
                "bytes": (args.fixtures_dir / "clean_c.wav").stat().st_size,
            },
        },
        "fixture_bytes_total": int(
            sum((args.fixtures_dir / f"clean_{name}.wav").stat().st_size for name in "abc")
        ),
        "conditions": {
            name: {
                "reference_fixture": entry["reference_fixture"],
                "noise": entry["noise"],
                "snr_db": entry["snr_db"],
                **({"note": entry["note"]} if "note" in entry else {}),
            }
            for name, entry in conditions.items()
        },
        "ui_fixture_summary": (
            f"3 TTS WAVs ({report_bytes(args.fixtures_dir)}) + 6 deterministic noise conditions "
            f"and 2 AEC scenarios generated at run time (seed {SEED})"
        ),
        "denoisers": {
            "models": model_info,
            "fixtures": denoiser_fixtures,
            "delay_calibration_lags_samples": measured_lags,
            "warmup_prefix_ms": round(WARMUP / SR * 1000.0, 2),
            "segment_ms": round(SEG_LEN / SR * 1000.0, 2),
        },
        "opus_loss": opus_loss,
        "aec": aec,
        "delay_budget": delay_budget,
        "gate_evaluation": gate_evaluation,
        "thresholds": thresholds,
        "sample_counts": {
            "denoisers": (
                f"6 conditions x 4 variants (input/DFN3/DPDFNet2/GigaEdge) = 24 scored outputs "
                f"({SEG_LEN} samples each); CPU timing {args.repeats} passes x "
                f"{len(benchmark_signal) // 480} 10 ms frames on 4.8 s fan audio"
            ),
            "opus_loss": (
                f"{len(opus_runs)} runs x {opus_frames} packets = {len(opus_runs) * opus_frames} packet slots, "
                f"{opus_loss['total_lost_packets']} lost packets, 1 fixture"
            ),
            "aec": (
                f"{len(aec_scenarios)} scenarios x 5 variants = {len(aec_scenarios) * 5} AECMOS scores "
                f"({SEG_LEN} samples each)"
            ),
            "delay_budget": f"{len(delay_budget['profiles'])} profiles x 500 frames",
        },
        "subjective_anchor": thresholds["denoiser_adoption"]["subjective_anchor_required"],
        "limitations": [
            "Fixtures are macOS TTS and synthetic noise, not real recorded calls.",
            "x86_64 CPU/RTF and real device output latency are not measured natively on this Apple Silicon host.",
            "GigaEdge ONNX was run through a Python/onnxruntime reproduction of the C++ reference, not the C++ SDK.",
            "NISQA v2/SIGMOS are run separately by scripts/audio-quality/nisqa_sigmos.sh; AECMOS echo/deg need real recordings for final judgement.",
            "PLCMOS uses one fixed numpy rater seed per call; DNSMOS uses 16 kHz downsampled 9.01 s windows.",
        ],
    }

    if args.compare is not None:
        baseline = json.loads(args.compare.read_text())
        report["comparison"] = compare_to_baseline(report, baseline, thresholds)

    output_dir = args.work_dir if args.compare is not None else args.baseline_dir
    output_dir.mkdir(parents=True, exist_ok=True)
    json_path = output_dir / (
        "voice-quality-current.json" if args.compare is not None else "voice-quality-baseline.json"
    )
    md_path = output_dir / ("report-current.md" if args.compare is not None else "report.md")
    json_path.write_text(json.dumps(report, indent=2) + "\n")
    md_path.write_text(render_markdown(report) + "\n")
    print(f"wrote {json_path}")
    print(f"wrote {md_path}")
    if "comparison" in report:
        comparison = report["comparison"]
        print(
            f"comparison: {len(comparison['checks'])} checks, "
            f"{len(comparison['violations'])} violations"
        )
        for violation in comparison["violations"]:
            print(f"  VIOLATION: {violation}")
        return 0 if comparison["passed"] else 1
    return 0


def report_bytes(fixtures_dir: Path) -> str:
    total = sum((fixtures_dir / f"clean_{name}.wav").stat().st_size for name in "abc")
    return f"{total / 1e6:.2f} MB"


if __name__ == "__main__":
    raise SystemExit(main())
