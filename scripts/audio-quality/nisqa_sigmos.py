#!/usr/bin/env python3
"""Score the harness denoiser fixtures with NISQA v2 and SIGMOS (P.804).

Runs in the separate temp venv created by nisqa_sigmos.sh. Reuses the main
run.sh fixtures, Rust dfn3 tool and ONNX denoiser wrappers so the audio scored
here is identical to the harness outputs; weights stay outside the repo.
"""
from __future__ import annotations

import argparse
import datetime as dt
import hashlib
import json
import platform
import subprocess
import sys
import urllib.request
from pathlib import Path

import numpy as np
import onnxruntime as ort
import scipy.fft
import soundfile as sf
import torch
from importlib.metadata import version

HERE = Path(__file__).resolve().parent
REPO_ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))

import harness  # noqa: E402
from denoisers import load_stream  # noqa: E402

MODELS = {
    "nisqa": {
        "filename": "nisqa.tar",
        "url": "https://raw.githubusercontent.com/gabrielmittag/NISQA/master/weights/nisqa.tar",
        "sha256": "7ec4cf937514dd3f8860b21e66fabd8ca87a168572675ef8d979c4c4ad2e805c",
        "license": "Code MIT; model weights CC BY-NC-SA 4.0 (non-commercial; offline evaluation only)",
        "source": "gabrielmittag/NISQA v2.0 multidimensional (NISQA_DIM)",
    },
    "sigmos": {
        "filename": "model-sigmos_1697718653_41d092e8-epo-200.onnx",
        "url": (
            "https://media.githubusercontent.com/media/microsoft/SIG-Challenge/main/"
            "ICASSP2024/sigmos/model-sigmos_1697718653_41d092e8-epo-200.onnx"
        ),
        "sha256": "f939dcc1945055a435565b4369e27dafd0f87df3cea4e2ff6eb81225e52cc53b",
        "license": "MIT (Microsoft SIG-Challenge, ICASSP 2024)",
        "source": "microsoft/SIG-Challenge ICASSP2024/sigmos",
    },
}

DENOISER_MODELS = ("none", "dfn3", "dpdfnet2", "gigaedge")


def cpu_name() -> str:
    try:
        return subprocess.check_output(
            ["sysctl", "-n", "machdep.cpu.brand_string"], text=True
        ).strip()
    except Exception:
        return platform.processor() or platform.machine()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def ensure_models(models_dir: Path) -> dict[str, Path]:
    models_dir.mkdir(parents=True, exist_ok=True)
    paths = {}
    for name, meta in MODELS.items():
        path = models_dir / meta["filename"]
        if not path.exists():
            print(f"downloading {name} weights to {path}", file=sys.stderr)
            urllib.request.urlretrieve(meta["url"], path)
        actual = sha256_file(path)
        if actual != meta["sha256"]:
            raise RuntimeError(f"{name} weights sha256 mismatch: {actual} != {meta['sha256']}")
        paths[name] = path
    return paths


class SigMOS:
    """Direct port of Microsoft SIG-Challenge ICASSP2024 sigmos.py inference."""

    def __init__(self, model_path: Path):
        options = ort.SessionOptions()
        options.inter_op_num_threads = 1
        options.intra_op_num_threads = 1
        self.session = ort.InferenceSession(str(model_path), sess_options=options)
        self.frame_size = 480
        self.window_length = 960
        self.dft_size = 960
        self.window = np.sqrt(np.hanning(self.window_length + 1)[:-1]).astype(np.float32)

    def score(self, audio: np.ndarray, sr: int = 48000) -> dict[str, float]:
        import librosa

        if sr != 48000:
            audio = librosa.resample(audio, orig_sr=sr, target_sr=48000, res_type="fft")
        audio = np.asarray(audio, dtype=np.float32)
        last_frame = len(audio) % self.frame_size
        if last_frame == 0:
            last_frame = self.frame_size
        padded = np.pad(
            audio,
            ((self.window_length - self.frame_size, self.window_length - last_frame),),
        )
        frames = librosa.util.frame(
            padded,
            frame_length=self.window_length,
            hop_length=self.frame_size,
            axis=0,
        )
        spec = scipy.fft.rfft(frames * self.window, n=self.dft_size).astype(np.complex64)
        compress = 0.3
        values = spec.view(np.float32).reshape(spec.shape + (2,)).swapaxes(-1, -2)
        power = np.maximum((values * values).sum(axis=-2, keepdims=True), 1e-12)
        values = np.power(power, (compress - 1) / 2) * values
        magnitude = np.power(power, compress / 2)
        features = np.concatenate((magnitude, values), axis=-2)
        features = np.transpose(features, (1, 0, 2))
        features = np.expand_dims(features, 0)
        inputs = {tensor.name: features for tensor in self.session.get_inputs()}
        output = self.session.run(None, inputs)[0][0]
        keys = ["MOS_COL", "MOS_DISC", "MOS_LOUD", "MOS_NOISE", "MOS_REVERB", "MOS_SIG", "MOS_OVRL"]
        return {key: round(float(value), 4) for key, value in zip(keys, output)}


def run_nisqa(model_path: Path, audio_dir: Path, output_dir: Path) -> dict[str, dict]:
    from nisqa.NISQA_model import nisqaModel

    output_dir.mkdir(parents=True, exist_ok=True)
    torch.set_num_threads(1)
    args = {
        "mode": "predict_dir",
        "pretrained_model": str(model_path),
        "data_dir": str(audio_dir),
        "output_dir": str(output_dir),
        "num_workers": 0,
        "bs": 10,
        "ms_channel": None,
        "tr_bs_val": 10,
        "tr_num_workers": 0,
    }
    model = nisqaModel(args)
    frame = model.predict()
    scores = {}
    for _, row in frame.iterrows():
        scores[Path(row["deg"]).stem] = {
            "mos_pred": round(float(row["mos_pred"]), 4),
            "noi_pred": round(float(row["noi_pred"]), 4),
            "dis_pred": round(float(row["dis_pred"]), 4),
            "col_pred": round(float(row["col_pred"]), 4),
            "loud_pred": round(float(row["loud_pred"]), 4),
        }
    return scores


def mean_metrics(per_condition: dict[str, dict]) -> dict[str, dict]:
    means = {}
    for model in DENOISER_MODELS:
        rows = [entry["metrics"][model] for entry in per_condition.values()]
        means[model] = {}
        for family in ("nisqa", "sigmos"):
            for key in rows[0][family]:
                means[model][f"{family}.{key}"] = round(
                    float(np.mean([row[family][key] for row in rows])), 4
                )
    return means


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tools-dir", type=Path, required=True)
    parser.add_argument("--denoiser-models-dir", type=Path, required=True)
    parser.add_argument("--models-dir", type=Path, required=True)
    parser.add_argument("--fixtures-dir", type=Path, default=HERE / "fixtures")
    parser.add_argument("--work-dir", type=Path, default=REPO_ROOT / "tmp")
    parser.add_argument("--baseline-dir", type=Path, required=True)
    parser.add_argument("--repeats", type=int, default=1)
    args = parser.parse_args()

    work_dir = args.work_dir
    audio_dir = work_dir / "audio"
    audio_dir.mkdir(parents=True, exist_ok=True)
    weights = ensure_models(args.models_dir)

    refs = {
        key: harness.load_fixture(args.fixtures_dir / f"clean_{key}.wav")
        for key in "abc"
    }
    conditions = harness.build_conditions(refs)

    def extend(signal: np.ndarray) -> np.ndarray:
        return np.concatenate(
            [signal[: harness.WARMUP], signal, np.zeros(harness.TAIL, dtype=np.float32)]
        ).astype(np.float32)

    calibration_input = extend(refs["a"])
    raw_calibration: dict[str, np.ndarray] = {}
    raw_calibration["dfn3"], _ = harness.run_dfn3(
        args.tools_dir, work_dir, calibration_input, repeats=0
    )
    streams = {}
    denoiser_paths = {
        "dpdfnet2": args.denoiser_models_dir / "dpdfnet2_48khz_hr.onnx",
        "gigaedge": args.denoiser_models_dir / "gigaedge_quality48.onnx",
    }
    for model in ("dpdfnet2", "gigaedge"):
        streams[model] = load_stream(model, denoiser_paths)
        raw_calibration[model] = streams[model].process(calibration_input)
    measured_lags = {
        model: harness.estimate_lag(calibration_input, raw, max_lag=3200)
        for model, raw in raw_calibration.items()
    }
    assert measured_lags == {"dfn3": 1440, "dpdfnet2": 1920, "gigaedge": 768}, measured_lags

    for condition_name, condition in conditions.items():
        noisy = condition["input"]
        outputs = {"none": noisy}
        extended = extend(noisy)
        raw, _ = harness.run_dfn3(args.tools_dir, work_dir, extended, repeats=0)
        outputs["dfn3"] = harness.align_trim(
            raw, harness.WARMUP + measured_lags["dfn3"], harness.SEG_LEN
        )
        for model in ("dpdfnet2", "gigaedge"):
            streams[model].reset()
            raw = streams[model].process(extended)
            streams[model].reset()
            outputs[model] = harness.align_trim(
                raw, harness.WARMUP + measured_lags[model], harness.SEG_LEN
            )
        for model, samples in outputs.items():
            path = audio_dir / f"{condition_name}__{model}.wav"
            sf.write(path, samples, harness.SR, subtype="FLOAT")

    sigmos = SigMOS(weights["sigmos"])
    sigmos_scores = {}
    for path in sorted(audio_dir.glob("*.wav")):
        audio, sr = sf.read(path, dtype="float32")
        sigmos_scores[path.stem] = sigmos.score(audio, sr)
    nisqa_scores = run_nisqa(weights["nisqa"], audio_dir, work_dir / "nisqa")

    scored = {}
    for condition_name in conditions:
        entry = {
            "reference_fixture": conditions[condition_name]["reference_fixture"],
            "noise": conditions[condition_name]["noise"],
            "snr_db": conditions[condition_name]["snr_db"],
            "metrics": {},
        }
        if "note" in conditions[condition_name]:
            entry["note"] = conditions[condition_name]["note"]
        for model in DENOISER_MODELS:
            stem = f"{condition_name}__{model}"
            if stem not in nisqa_scores or stem not in sigmos_scores:
                raise RuntimeError(f"missing score for {stem}")
            entry["metrics"][model] = {
                "nisqa": nisqa_scores[stem],
                "sigmos": sigmos_scores[stem],
            }
        scored[condition_name] = entry

    report = {
        "schema_version": 1,
        "generated_at": dt.datetime.now(dt.timezone.utc).isoformat(timespec="seconds"),
        "environment": {
            "platform": platform.platform(),
            "machine": platform.machine(),
            "cpu": cpu_name(),
            "python": platform.python_version(),
            "torch": torch.__version__,
            "nisqa": version("nisqa"),
            "onnxruntime": ort.__version__,
            "numpy": np.__version__,
            "librosa": version("librosa"),
            "scipy": version("scipy"),
            "soundfile": version("soundfile"),
        },
        "models": {
            name: {
                **{k: v for k, v in meta.items() if k != "url"},
                "url": meta["url"],
                "bytes": weights[name].stat().st_size,
                "sha256_verified": meta["sha256"],
            }
            for name, meta in MODELS.items()
        },
        "delay_lags_samples": measured_lags,
        "conditions": scored,
        "means_over_conditions": mean_metrics(scored),
        "notes": [
            "Same 6 deterministic conditions and 4 variants (input/DFN3/DPDFNet2/GigaEdge) as harness.py, "
            "aligned with each model's measured algorithmic delay and 0.48 s warm-up.",
            "NISQA v2 (NISQA_DIM) outputs overall mos_pred plus noisiness/discontinuity/coloration/loudness; "
            "model weights are CC BY-NC-SA 4.0 (non-commercial), so this is an offline reference score only.",
            "SIGMOS outputs ITU-T P.804 dimensions; model is MIT-licensed Microsoft SIG-Challenge ONNX, "
            "run with the same 48 kHz STFT as the reference (960 window, 480 hop).",
            "Fixtures are macOS say TTS + synthetic noise; no real recorded calls or blind listening.",
        ],
    }

    args.baseline_dir.mkdir(parents=True, exist_ok=True)
    json_path = args.baseline_dir / "nisqa-sigmos-baseline.json"
    json_path.write_text(json.dumps(report, indent=2) + "\n")
    print(f"wrote {json_path}")

    print("\n| Condition | Model | NISQA MOS | NISQA Noi/Dis/Col/Loud | SIGMOS OVRL | SIGMOS SIG/NOISE/COL/DISC/LOUD/REVERB |")
    print("|---|---|---:|---|---:|---|")
    for condition_name, entry in scored.items():
        for model in DENOISER_MODELS:
            nisqa = entry["metrics"][model]["nisqa"]
            sig = entry["metrics"][model]["sigmos"]
            print(
                f"| {condition_name} | {model} | {nisqa['mos_pred']:.3f} | "
                f"{nisqa['noi_pred']:.2f}/{nisqa['dis_pred']:.2f}/{nisqa['col_pred']:.2f}/{nisqa['loud_pred']:.2f} | "
                f"{sig['MOS_OVRL']:.3f} | "
                f"{sig['MOS_SIG']:.2f}/{sig['MOS_NOISE']:.2f}/{sig['MOS_COL']:.2f}/"
                f"{sig['MOS_DISC']:.2f}/{sig['MOS_LOUD']:.2f}/{sig['MOS_REVERB']:.2f} |"
            )
    print("\nMeans over 6 conditions:")
    for model, values in report["means_over_conditions"].items():
        print(f"  {model}: " + ", ".join(f"{k}={v:.3f}" for k, v in values.items()))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
