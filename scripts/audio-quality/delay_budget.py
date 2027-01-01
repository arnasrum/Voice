"""Mouth-to-ear delay budget under the repository's impairment profiles.

Replays the exact deterministic arrival model from
`crates/protocol/src/impairment.rs` and the jitter-buffer target/startup logic
from `crates/client/src/audio/playback.rs` (constants are pinned here and
checked against the source when available). Network / jitter-buffer delay is
simulated per packet; capture, suppression, encode and output stages are
explicit assumptions because device buffers cannot be measured statically.
"""
from __future__ import annotations

import re
from pathlib import Path

import numpy as np

FRAME_MS = 20
FRAME_NS = FRAME_MS * 1_000_000

# From crates/client/src/audio/playback.rs.
START_PACKETS = 2
START_DELAY_MS = 40
MIN_TARGET_DELAY_MS = 40
MAX_TARGET_DELAY_MS = 200
TARGET_DECREASE_STEP_MS = 2
QUEUE_PACKETS = 20
JITTER_MULTIPLIER = 4
MAX_JITTER_SAMPLE_MS = 40
PAUSE_DELAY_MS = 240
MAX_PACKET_AGE_MS = 500
DISCONTINUITY_PACKETS = 12

# Stage assumptions (not measurable statically). 48 kHz device paths pass
# through without resampling; 44.1/96 kHz adds the resampler's fixed filter
# lookahead (ticket 09 measured ~0.4-0.8 ms).
ASSUMPTIONS = {
    "capture_device_buffer_ms": 10.0,
    "capture_resampler_ms_48k": 0.0,
    "capture_resampler_ms_other": 0.5,
    "capture_frame_assembly_ms": 20.0,
    "encode_lookahead_ms": 6.5,
    "output_feeder_cushion_ms": 20.0,
    "output_callback_period_ms": 10.0,
    "output_device_hardware_ms": 10.0,
    "suppression_off_lookahead_ms": 0.0,
    "suppression_enabled_lookahead_ms": 30.0,
    "notes": (
        "Device callback period, hardware capture/playback latency, and output "
        "cushion are assumptions, not measurements. Capture frame assembly is "
        "one 20 ms Opus frame. The selected profile latency is treated as the "
        "sender-to-receiver one-way network latency including relay."
    ),
}

G114_TRANSPARENT_MS = 150
G114_PLANNING_MS = 400


def _splitmix64(value: int) -> int:
    mask = (1 << 64) - 1
    value = (value + 0x9E3779B97F4A7C15) & mask
    mixed = value
    mixed = ((mixed ^ (mixed >> 30)) * 0xBF58476D1CE4E5B9) & mask
    mixed = ((mixed ^ (mixed >> 27)) * 0x94D049BB133111EB) & mask
    return (mixed ^ (mixed >> 31)) & mask


def _ordered_every(every: int | None, index: int) -> bool:
    return bool(every) and (index + 1) % every == 0


def impairment_arrivals(profile: dict, frames: int, payload_bytes: list[int] | None = None) -> list[dict]:
    latency_ns = int(profile.get("latency_ms", 0) * 1_000_000)
    jitter_ns = int(profile.get("jitter_ms", 0) * 1_000_000)
    seed = int(profile.get("seed", 0))
    loss_every = profile.get("loss_every")
    loss_burst = max(1, int(profile.get("loss_burst", 1)))
    loss_offset = int(profile.get("loss_offset", 0))
    duplicate_every = profile.get("duplicate_every")
    duplicate_delay_ns = int(profile.get("duplicate_delay_ms", 0) * 1_000_000)
    reorder_every = profile.get("reorder_every")
    reorder_delay_ns = int(profile.get("reorder_delay_ms", 0) * 1_000_000)
    bandwidth = profile.get("bandwidth_bps")
    sizes = payload_bytes or [80] * frames

    link_free = 0
    scheduled = []
    for index in range(frames):
        if loss_every and loss_every > 0 and index >= loss_offset and (index - loss_offset) % loss_every < loss_burst:
            continue
        sent = FRAME_NS * index
        if bandwidth:
            wire_bits = (sizes[index] + 12) * 8
            serialization = wire_bits * 1_000_000_000 // bandwidth
            start = max(sent, link_free)
            link_free = start + serialization
            serialized_at = link_free
        else:
            serialized_at = sent
        if jitter_ns:
            jitter = _splitmix64(seed ^ index) % (jitter_ns + 1)
        else:
            jitter = 0
        reorder = reorder_delay_ns if _ordered_every(reorder_every, index) else 0
        at = serialized_at + latency_ns + jitter + reorder
        scheduled.append((at, index * 2, index, sizes[index]))
        if _ordered_every(duplicate_every, index):
            scheduled.append((at + duplicate_delay_ns, index * 2 + 1, index, sizes[index]))
    scheduled.sort(key=lambda item: (item[0], item[1]))
    return [
        {"at_ns": at, "sequence": index, "size": size}
        for at, _, index, size in scheduled
    ]


def simulate_arrivals(profile: dict, frames: int, payload_bytes: list[int] | None = None) -> dict:
    arrivals = impairment_arrivals(profile, frames, payload_bytes)
    max_at = arrivals[-1]["at_ns"] if arrivals else 0
    max_ticks = int((max_at + FRAME_NS - 1) // FRAME_NS) + 120

    queue: list[dict] = []
    next_arrival = 0
    started = False
    next_seq = 0
    high_water = None
    last_arrival = None  # (seq, at_ns)
    jitter_ns = 0
    target_ns = MIN_TARGET_DELAY_MS * 1_000_000
    last_received_ns = None
    played: list[dict] = []
    plc_frames = 0
    duplicates = 0
    dropped_late = 0
    first_played_ms = None
    pcm_samples = 0.0
    phase = 0.0
    drift_speed = 1.0
    playout_frames = 0
    stopped = False

    def observe_arrival(sequence: int, received_ns: int) -> None:
        nonlocal last_arrival, jitter_ns, target_ns
        if last_arrival is not None:
            last_seq, last_received = last_arrival
            delta = (sequence - last_seq) & 0xFFFF
            if delta >= 0x8000:
                delta -= 0x10000
            steps = abs(delta)
            if 0 < steps <= QUEUE_PACKETS:
                expected_ns = FRAME_NS * steps
                actual_ns = max(0, received_ns - last_received)
                if delta > 0:
                    deviation = abs(actual_ns - expected_ns)
                else:
                    deviation = actual_ns + expected_ns
                deviation = min(deviation, MAX_JITTER_SAMPLE_MS * 1_000_000)
                if deviation > jitter_ns:
                    jitter_ns += (deviation - jitter_ns) // 16
                else:
                    jitter_ns -= (jitter_ns - deviation) // 32
        last_arrival = (sequence, received_ns)
        raw = MIN_TARGET_DELAY_MS * 1_000_000 + jitter_ns * JITTER_MULTIPLIER
        raw = min(raw, MAX_TARGET_DELAY_MS * 1_000_000)
        if raw > target_ns:
            target_ns = raw
        elif target_ns > raw:
            target_ns = max(target_ns - TARGET_DECREASE_STEP_MS * 1_000_000, raw)

    def push(packet: dict) -> None:
        nonlocal duplicates, dropped_late, last_received_ns
        sequence = packet["sequence"]
        received_ns = packet["at_ns"]
        if high_water is not None:
            offset = (sequence - high_water) & 0xFFFF
            if offset >= 0x8000:
                offset -= 0x10000
            if offset < 0:
                dropped_late += 1
                return
        if any(queued["sequence"] == sequence for queued in queue):
            duplicates += 1
            return
        position = 0
        for queued in queue:
            offset = (queued["sequence"] - sequence) & 0xFFFF
            if offset >= 0x8000:
                offset -= 0x10000
            if offset < 0:
                position += 1
            else:
                break
        observe_arrival(sequence, received_ns)
        last_received_ns = received_ns if last_received_ns is None else max(last_received_ns, received_ns)
        if len(queue) >= QUEUE_PACKETS:
            queue.pop(0)
        queue.insert(position, packet)

    def update_drift(now_ns: int) -> None:
        nonlocal drift_speed
        if playout_frames < 8:
            return
        buffered_ms = FRAME_MS * len(queue)
        target_ms = target_ns / 1_000_000
        error_ms = abs(buffered_ms - target_ms)
        if error_ms <= 10:
            desired = 1.0
        else:
            correction = min(0.02, max(-0.02, (error_ms - 10) / 1000.0 * 0.5))
            desired = 1.0 + correction if buffered_ms > target_ms else 1.0 - correction
        if target_ms > MIN_TARGET_DELAY_MS + FRAME_MS:
            staged_ms = FRAME_MS * (pcm_samples / 960.0)
            deficit_ms = max(0.0, target_ms - (buffered_ms + staged_ms + FRAME_MS))
            speed = max(1.0 - deficit_ms / 1000.0 * 3.0, 0.90)
            desired = min(desired, speed)
        drift_speed += (desired - drift_speed) * 0.1
        if abs(drift_speed - 1.0) < 0.0001:
            drift_speed = 1.0

    def decode_one_frame(now_ns: int, play_time_ms: float) -> None:
        nonlocal next_seq, high_water, plc_frames, stopped, first_played_ms
        if stopped:
            return
        if queue and queue[0]["sequence"] == next_seq:
            packet = queue.pop(0)
            high_water = max(high_water, next_seq) if high_water is not None else next_seq
            if first_played_ms is None:
                first_played_ms = now_ns / 1_000_000
            if 25 <= packet["sequence"] < frames - 5:
                played.append(
                    {
                        "sequence": packet["sequence"],
                        "network_ms": (packet["at_ns"] - packet["sequence"] * FRAME_NS) / 1e6,
                        "buffer_ms": play_time_ms - packet["at_ns"] / 1e6,
                    }
                )
        else:
            plc_frames += 1
        next_seq = (next_seq + 1) & 0xFFFF
        if next_seq >= frames:
            stopped = True

    for tick in range(max_ticks):
        if stopped:
            break
        now_ns = tick * FRAME_NS
        while next_arrival < len(arrivals) and arrivals[next_arrival]["at_ns"] <= now_ns:
            push(arrivals[next_arrival])
            next_arrival += 1
        if not started:
            if not queue:
                continue
            first_received = queue[0]["at_ns"]
            if len(queue) < START_PACKETS and now_ns - first_received < START_DELAY_MS * 1_000_000:
                continue
            started = True
            next_seq = queue[0]["sequence"]
            high_water = next_seq
        if not queue and last_received_ns is not None and now_ns - last_received_ns >= PAUSE_DELAY_MS * 1_000_000:
            started = False
            queue.clear()
            last_arrival = None
            jitter_ns = 0
            target_ns = MIN_TARGET_DELAY_MS * 1_000_000
            last_received_ns = None
            high_water = None
            next_seq = 0
            pcm_samples = 0.0
            phase = 0.0
            drift_speed = 1.0
            playout_frames = 0
            continue
        update_drift(now_ns)
        speed = drift_speed
        if abs(speed - 1.0) < 1e-9 and abs(phase) < 1e-6 and pcm_samples == 0:
            decode_one_frame(now_ns, now_ns / 1_000_000)
        else:
            for _ in range(960):
                if stopped:
                    break
                while pcm_samples < 2:
                    play_time_ms = now_ns / 1_000_000 + pcm_samples / (speed * 48.0)
                    decode_one_frame(now_ns, play_time_ms)
                    pcm_samples += 960.0
                    if stopped:
                        break
                if stopped:
                    break
                phase += speed
                while phase >= 1.0:
                    phase -= 1.0
                    pcm_samples -= 1.0
        playout_frames += 1

    network = np.array([item["network_ms"] for item in played], dtype=np.float64)
    buffer = np.array([item["buffer_ms"] for item in played], dtype=np.float64)
    if network.size == 0:
        raise RuntimeError(f"no packets played for profile {profile.get('name')}")

    fixed_common = (
        ASSUMPTIONS["capture_device_buffer_ms"]
        + ASSUMPTIONS["capture_resampler_ms_48k"]
        + ASSUMPTIONS["capture_frame_assembly_ms"]
        + ASSUMPTIONS["encode_lookahead_ms"]
        + ASSUMPTIONS["output_feeder_cushion_ms"]
        + ASSUMPTIONS["output_callback_period_ms"]
        + ASSUMPTIONS["output_device_hardware_ms"]
    )
    variable = network + buffer
    totals = {}
    for label, suppression in (
        ("suppression_off", ASSUMPTIONS["suppression_off_lookahead_ms"]),
        ("suppression_enabled", ASSUMPTIONS["suppression_enabled_lookahead_ms"]),
    ):
        total = fixed_common + suppression + variable
        totals[label] = {
            "p50_ms": float(np.percentile(total, 50)),
            "p95_ms": float(np.percentile(total, 95)),
            "min_ms": float(total.min()),
            "max_ms": float(total.max()),
        }
    p95_enabled = totals["suppression_enabled"]["p95_ms"]
    p50_enabled = totals["suppression_enabled"]["p50_ms"]
    return {
        "profile": profile,
        "frames": frames,
        "received_played": len(played),
        "plc_frames": plc_frames,
        "duplicates_dropped": duplicates,
        "late_packets_dropped": dropped_late,
        "first_played_ms": first_played_ms,
        "fixed_stages_ms": {
            "capture_device_buffer_ms": ASSUMPTIONS["capture_device_buffer_ms"],
            "capture_resampler_ms": ASSUMPTIONS["capture_resampler_ms_48k"],
            "capture_frame_assembly_ms": ASSUMPTIONS["capture_frame_assembly_ms"],
            "suppression_lookahead_off_ms": ASSUMPTIONS["suppression_off_lookahead_ms"],
            "suppression_lookahead_enabled_ms": ASSUMPTIONS["suppression_enabled_lookahead_ms"],
            "encode_lookahead_ms": ASSUMPTIONS["encode_lookahead_ms"],
            "output_feeder_cushion_ms": ASSUMPTIONS["output_feeder_cushion_ms"],
            "output_callback_period_ms": ASSUMPTIONS["output_callback_period_ms"],
            "output_device_hardware_ms": ASSUMPTIONS["output_device_hardware_ms"],
        },
        "network_ms": {
            "p50_ms": float(np.percentile(network, 50)),
            "p95_ms": float(np.percentile(network, 95)),
        },
        "jitter_buffer_ms": {
            "p50_ms": float(np.percentile(buffer, 50)),
            "p95_ms": float(np.percentile(buffer, 95)),
        },
        "total_ms": totals,
        "g114": {
            "transparent_target_ms": G114_TRANSPARENT_MS,
            "planning_limit_ms": G114_PLANNING_MS,
            "p50_exceeds_transparent": p50_enabled > G114_TRANSPARENT_MS,
            "p95_exceeds_transparent": p95_enabled > G114_TRANSPARENT_MS,
            "p95_exceeds_planning": p95_enabled > G114_PLANNING_MS,
        },
    }

def profiles(max_payload_bytes: int = 80) -> list[dict]:
    max_wire_bits = (max_payload_bytes + 12) * 8
    bandwidth_cap = max_wire_bits * 50 * 110 // 100
    return [
        {
            "name": "lan_baseline",
            "source": "existing_harness_profile",
            "latency_ms": 12,
            "seed": 0,
        },
        {
            "name": "wan_latency_80",
            "source": "existing_harness_profile",
            "latency_ms": 80,
            "seed": 0,
        },
        {
            "name": "jitter_reorder_duplicates",
            "source": "existing_harness_profile",
            "latency_ms": 15,
            "jitter_ms": 12,
            "reorder_every": 11,
            "reorder_delay_ms": 25,
            "duplicate_every": 13,
            "duplicate_delay_ms": 25,
            "seed": 42,
        },
        {
            "name": "loss_single",
            "source": "existing_harness_profile",
            "latency_ms": 12,
            "loss_every": 15,
            "loss_offset": 14,
            "loss_burst": 1,
            "seed": 0,
        },
        {
            "name": "loss_burst",
            "source": "existing_harness_profile",
            "latency_ms": 12,
            "loss_every": 40,
            "loss_offset": 20,
            "loss_burst": 3,
            "seed": 0,
        },
        {
            "name": "bandwidth_cap",
            "source": "existing_harness_profile",
            "latency_ms": 10,
            "bandwidth_bps": bandwidth_cap,
            "seed": 0,
        },
        {
            "name": "stress_jitter_40ms",
            "source": "derived_stress_profile",
            "latency_ms": 20,
            "jitter_ms": 40,
            "seed": 7,
        },
        {
            "name": "stress_latency_250_jitter_40ms",
            "source": "derived_stress_profile",
            "latency_ms": 250,
            "jitter_ms": 40,
            "seed": 7,
        },
    ]


def check_source_constants(repo_root: Path) -> None:
    """Fail loudly if playback.rs constants drift from this model."""
    path = repo_root / "crates/client/src/audio/playback.rs"
    if not path.is_file():
        return
    text = path.read_text()
    expected = {
        "START_PACKETS": r"const START_PACKETS: usize = (\d+);",
        "START_DELAY": r"const START_DELAY: Duration = Duration::from_millis\((\d+)\);",
        "MIN_TARGET_DELAY": r"const MIN_TARGET_DELAY: Duration = Duration::from_millis\((\d+)\);",
        "MAX_TARGET_DELAY": r"const MAX_TARGET_DELAY: Duration = Duration::from_millis\((\d+)\);",
        "TARGET_DECREASE_STEP": r"const TARGET_DECREASE_STEP: Duration = Duration::from_millis\((\d+)\);",
        "QUEUE_PACKETS": r"const QUEUE_PACKETS: usize = (\d+);",
        "JITTER_MULTIPLIER": r"const JITTER_MULTIPLIER: u32 = (\d+);",
        "MAX_JITTER_SAMPLE": r"const MAX_JITTER_SAMPLE: Duration = Duration::from_millis\((\d+)\);",
        "PAUSE_DELAY": r"const PAUSE_DELAY: Duration = Duration::from_millis\((\d+)\);",
        "MAX_PACKET_AGE": r"const MAX_PACKET_AGE: Duration = Duration::from_millis\((\d+)\);",
        "DISCONTINUITY_PACKETS": r"const DISCONTINUITY_PACKETS: i16 = (\d+);",
    }
    actual = {
        "START_PACKETS": START_PACKETS,
        "START_DELAY": START_DELAY_MS,
        "MIN_TARGET_DELAY": MIN_TARGET_DELAY_MS,
        "MAX_TARGET_DELAY": MAX_TARGET_DELAY_MS,
        "TARGET_DECREASE_STEP": TARGET_DECREASE_STEP_MS,
        "QUEUE_PACKETS": QUEUE_PACKETS,
        "JITTER_MULTIPLIER": JITTER_MULTIPLIER,
        "MAX_JITTER_SAMPLE": MAX_JITTER_SAMPLE_MS,
        "PAUSE_DELAY": PAUSE_DELAY_MS,
        "MAX_PACKET_AGE": MAX_PACKET_AGE_MS,
        "DISCONTINUITY_PACKETS": DISCONTINUITY_PACKETS,
    }
    for name, pattern in expected.items():
        match = re.search(pattern, text)
        if match and int(match.group(1)) != actual[name]:
            raise RuntimeError(
                f"playback.rs {name}={match.group(1)} differs from delay model {actual[name]}"
            )


def build_delay_budget(repo_root: Path, max_payload_bytes: int, encode_lookahead_ms: float) -> dict:
    check_source_constants(repo_root)
    original = ASSUMPTIONS["encode_lookahead_ms"]
    ASSUMPTIONS["encode_lookahead_ms"] = encode_lookahead_ms
    try:
        results = [
            simulate_arrivals(profile, frames=500, payload_bytes=[max_payload_bytes] * 500)
            for profile in profiles(max_payload_bytes)
        ]
    finally:
        ASSUMPTIONS["encode_lookahead_ms"] = original
    return {
        "assumptions": dict(ASSUMPTIONS),
        "encode_lookahead_measurement_source": "libopus OPUS_GET_LOOKAHEAD (opus_loss tool)",
        "profiles": results,
    }
