"""Streaming wrappers and model download for the 48 kHz denoiser evaluation."""
from __future__ import annotations

import hashlib
import time
import urllib.request
from pathlib import Path

import numpy as np
import onnxruntime as ort

MODELS = {
    "dpdfnet2": {
        "url": "https://huggingface.co/Ceva-IP/DPDFNet/resolve/"
        "dd6818d00f50c836fed43a6243ebe49116de5964/onnx/dpdfnet2_48khz_hr.onnx",
        "sha256": "7f0575a5cec0ba4ffd8f8bd657e06d007e4ccdd955d76faab922b9d3291dc14b",
        "filename": "dpdfnet2_48khz_hr.onnx",
    },
    "gigaedge": {
        "url": "https://huggingface.co/ai-sage/GigaEdge-Enhance/resolve/"
        "f1553bd1859bcef52d0037a0ebe4d17da293548e/quality48/onnx/model.onnx",
        "sha256": "ff227f44600ca71fb54b4902c5ebe698ce812a110c2d4b400f96d959a69dde85",
        "filename": "gigaedge_quality48.onnx",
    },
}

SR = 48000
DPDFNET_WIN = 960
DPDFNET_HOP = 480
GIGAEDGE_WIN = 1536
GIGAEDGE_HOP = 768


def ensure_models(models_dir: Path) -> dict[str, Path]:
    models_dir.mkdir(parents=True, exist_ok=True)
    paths = {}
    for name, info in MODELS.items():
        path = models_dir / info["filename"]
        if not path.is_file() or sha256_file(path) != info["sha256"]:
            tmp = path.with_suffix(".part")
            print(f"downloading {name} -> {path}", flush=True)
            urllib.request.urlretrieve(info["url"], tmp)
            if sha256_file(tmp) != info["sha256"]:
                tmp.unlink(missing_ok=True)
                raise RuntimeError(f"sha256 mismatch for {info['url']}")
            tmp.replace(path)
        paths[name] = path
    return paths


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for block in iter(lambda: handle.read(1 << 20), b""):
            digest.update(block)
    return digest.hexdigest()


def _session(path: Path) -> ort.InferenceSession:
    options = ort.SessionOptions()
    options.intra_op_num_threads = 1
    options.inter_op_num_threads = 1
    options.graph_optimization_level = ort.GraphOptimizationLevel.ORT_ENABLE_ALL
    return ort.InferenceSession(
        str(path), sess_options=options, providers=["CPUExecutionProvider"]
    )


def _vorbis_window(length: int) -> np.ndarray:
    indices = np.arange(length, dtype=np.float64)
    s = np.sin(0.5 * np.pi * (indices + 0.5) / (length / 2))
    return np.sin(0.5 * np.pi * s * s).astype(np.float32)


def _periodic_hann(length: int) -> np.ndarray:
    n = np.arange(length, dtype=np.float64)
    return (0.5 - 0.5 * np.cos(2.0 * np.pi * n / length)).astype(np.float32)


class DPdfNetStream:
    """Mirrors dpdfnet 0.1.x StreamEnhancer causal STFT and state handling."""

    name = "dpdfnet2_48khz_hr"
    hop = DPDFNET_HOP
    win = DPDFNET_WIN
    stream_lag_samples = DPDFNET_HOP

    def __init__(self, onnx_path: Path):
        self.session = _session(onnx_path)
        meta = self.session.get_modelmeta().custom_metadata_map
        state_size = int(meta["state_size"])
        erb_size = int(meta["erb_norm_state_size"])
        spec_size = int(meta["spec_norm_state_size"])
        erb_init = np.array(
            [float(x) for x in meta["erb_norm_init"].split(",")], dtype=np.float32
        )
        spec_init = np.array(
            [float(x) for x in meta["spec_norm_init"].split(",")], dtype=np.float32
        )
        self.init_state = np.zeros(state_size, dtype=np.float32)
        self.init_state[:erb_size] = erb_init
        self.init_state[erb_size : erb_size + spec_size] = spec_init
        self.window = _vorbis_window(self.win)
        self.inputs = [item.name for item in self.session.get_inputs()]
        self.outputs = [item.name for item in self.session.get_outputs()]
        self.reset()

    def reset(self) -> None:
        self.state = self.init_state.copy()
        self.in_buf = np.zeros(0, dtype=np.float32)
        self.out_tail = np.zeros(self.win, dtype=np.float32)

    def process(
        self,
        x: np.ndarray,
        timings: list[float] | None = None,
        infer_timings: list[float] | None = None,
    ) -> np.ndarray:
        x = np.asarray(x, dtype=np.float32).reshape(-1)
        n = x.shape[0]
        out = np.zeros(n, dtype=np.float32)
        hop = self.hop
        for offset in range(0, n, hop):
            chunk = x[offset : offset + hop]
            if chunk.shape[0] < hop:
                break
            started = time.perf_counter()
            self.in_buf = np.concatenate((self.in_buf, chunk))
            # Match dpdfnet StreamEnhancer: the first call returns no output; the
            # next call returns frame 0's first hop, i.e. returned chunks are
            # concatenated from output offset 0.
            frame_slot = max(0, offset // hop - 1)
            while self.in_buf.shape[0] >= self.win:
                windowed = self.in_buf[: self.win] * self.window
                spec = np.fft.rfft(windowed, n=self.win)
                spec_ri = np.stack(
                    [spec.real.astype(np.float32), spec.imag.astype(np.float32)], axis=-1
                )[None, None, :, :]
                infer_started = time.perf_counter()
                spec_e, self.state = self.session.run(
                    self.outputs,
                    {self.inputs[0]: spec_ri, self.inputs[1]: self.state},
                )
                if infer_timings is not None:
                    infer_timings.append((time.perf_counter() - infer_started) * 1000.0)
                ri = spec_e[0, 0]
                time_frame = (
                    np.fft.irfft(ri[:, 0] + 1j * ri[:, 1], n=self.win) * self.window
                ).astype(np.float32)
                self.out_tail[:] += time_frame
                committed = self.out_tail[:hop].copy()
                self.out_tail[: self.win - hop] = self.out_tail[hop:]
                self.out_tail[self.win - hop :] = 0.0
                start = frame_slot * hop
                if start < n:
                    end = min(start + hop, n)
                    out[start:end] = committed[: end - start]
                frame_slot += 1
                self.in_buf = self.in_buf[hop:]
            if timings is not None:
                timings.append((time.perf_counter() - started) * 1000.0)
        return out


class GigaEdgeStream:
    """Mirrors the GigaEdge Enhance quality48 ONNX streaming reference
    (32 ms periodic-Hann frame, 16 ms hop, complex mask decompression)."""

    name = "gigaedge_quality48"
    hop = GIGAEDGE_HOP
    win = GIGAEDGE_WIN
    stream_lag_samples = GIGAEDGE_HOP

    def __init__(self, onnx_path: Path):
        self.session = _session(onnx_path)
        self.window = _periodic_hann(self.win)
        self.inputs = {item.name: item for item in self.session.get_inputs()}
        self.outputs = [item.name for item in self.session.get_outputs()]
        self.mask_name = next(name for name in self.outputs if "mask" in name)
        self.state_names = {
            "hidden": "prev_fb_hidden_in",
            "fb_psd": "prev_fb_snr_noise_psd_in",
            "fb_pg": "prev_fb_snr_noise_pg_in",
            "sb_psd": "prev_sb_snr_noise_psd_in",
            "sb_pg": "prev_sb_snr_noise_pg_in",
            "conv1": "prev_fb_conv1_buf_in",
            "conv3": "prev_fb_conv3_buf_in",
        }
        self.out_by_in = {
            "prev_fb_hidden_in": "cur_fb_hidden_out",
            "prev_fb_snr_noise_psd_in": "cur_fb_snr_noise_psd_out",
            "prev_fb_snr_noise_pg_in": "cur_fb_snr_noise_pg_out",
            "prev_sb_snr_noise_psd_in": "cur_sb_snr_noise_psd_out",
            "prev_sb_snr_noise_pg_in": "cur_sb_snr_noise_pg_out",
            "prev_fb_conv1_buf_in": "cur_fb_conv1_buf_out",
            "prev_fb_conv3_buf_in": "cur_fb_conv3_buf_out",
        }
        self.reset()

    def reset(self) -> None:
        self.state = {
            "prev_fb_hidden_in": np.zeros((2, 1, 256), dtype=np.float32),
            "prev_fb_snr_noise_psd_in": np.zeros((1, 160), dtype=np.float32),
            "prev_fb_snr_noise_pg_in": np.zeros((1, 160), dtype=np.float32),
            "prev_sb_snr_noise_psd_in": np.zeros((1, 160), dtype=np.float32),
            "prev_sb_snr_noise_pg_in": np.zeros((1, 160), dtype=np.float32),
            "prev_fb_conv1_buf_in": np.zeros((1, 320, 2), dtype=np.float32),
            "prev_fb_conv3_buf_in": np.zeros((1, 320, 2), dtype=np.float32),
        }
        self.ola_tail = np.zeros(self.hop, dtype=np.float32)

    def _decompress_mask(self, mask: np.ndarray) -> np.ndarray:
        # Output is [1, F, T, 2] (complex real/imag); clamp and atanh decompress.
        ri = np.asarray(mask, dtype=np.float32)[0, :, 0, :]  # [769, 2]
        clamped = np.clip(ri, -9.9, 9.9)
        # C++: -K * log((K - mask) / (K + mask)) with K = 10.
        expanded = -10.0 * np.log((10.0 - clamped) / (10.0 + clamped))
        real = expanded[:, 0]
        imag = expanded[:, 1]
        mag = np.hypot(real, imag)
        scale = np.maximum(mag, 1.0)
        return (real / scale) + 1j * (imag / scale)

    def process(
        self,
        x: np.ndarray,
        timings: list[float] | None = None,
        infer_timings: list[float] | None = None,
    ) -> np.ndarray:
        x = np.asarray(x, dtype=np.float32).reshape(-1)
        n = x.shape[0]
        out = np.zeros(n, dtype=np.float32)
        hop = self.hop
        num_chunks = n // hop
        for k in range(num_chunks):
            started = time.perf_counter()
            # Chunk k completes a frame starting at (k-1)*hop when k >= 1.
            if k >= 1:
                start = (k - 1) * hop
                frame = x[start : start + self.win]
                if frame.shape[0] == self.win:
                    windowed = frame * self.window
                    noisy_spec = np.fft.rfft(windowed, n=self.win).astype(np.complex64)
                    mag = np.abs(noisy_spec).astype(np.float32).reshape(1, 1, self.win // 2 + 1, 1)
                    feed = {"noisy_mag_in": mag}
                    feed.update(self.state)
                    infer_started = time.perf_counter()
                    results = self.session.run(self.outputs, feed)
                    if infer_timings is not None:
                        infer_timings.append((time.perf_counter() - infer_started) * 1000.0)
                    by_name = dict(zip(self.outputs, results))
                    mask = self._decompress_mask(by_name[self.mask_name])
                    enhanced_spec = noisy_spec.astype(np.complex64) * mask
                    frame_time = (
                        np.fft.irfft(enhanced_spec, n=self.win).astype(np.float32)
                        * self.window
                    )
                    hop_out = self.ola_tail + frame_time[:hop]
                    self.ola_tail = frame_time[hop:].copy()
                    for input_name in self.state:
                        self.state[input_name] = by_name[self.out_by_in[input_name]]
                    slot_start = k * hop
                    end = min(slot_start + hop, n)
                    out[slot_start:end] = hop_out[: end - slot_start]
            if timings is not None:
                timings.append((time.perf_counter() - started) * 1000.0)
        return out


def load_stream(model: str, model_paths: dict[str, Path]):
    if model == "dpdfnet2":
        return DPdfNetStream(model_paths["dpdfnet2"])
    if model == "gigaedge":
        return GigaEdgeStream(model_paths["gigaedge"])
    raise ValueError(f"unknown ONNX denoiser {model}")
