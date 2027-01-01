#!/usr/bin/env python3
"""Offline RTP loss-recovery model for the screen-share stream.

This is a MODEL, not a live client measurement. It takes real encoded frame
sizes (from the production-like VP8 screen-mode encoder in bench.py), applies
deterministic impairment profiles matching crates/protocol/src/impairment.rs,
and simulates frame loss, viewer PLI/keyframe fallback, and the ticket-09
NACK + 120 ms / 128-packet reorder window so the lossy-network matrix has a
reproducible baseline until a live/loopback client harness is run.

Model assumptions (all simplifications):
  * RTP packets carry 1150 payload bytes + 12-byte header; frame granularity
    follows the encoded frame sizes from ffprobe.
  * Publisher packets are paced at the channel target bitrate with a strict
    byte leaky bucket (production Pacer gives a 2-MTU burst credit; omitted).
  * Viewers display frames when decoded, at most one frame per frame interval;
    freeze is the observed inter-display gap minus one frame interval.
  * Viewer PLI reaches the server in one one-way delay, server coalesces keyframe
    requests over 500 ms, and the publisher forces the next captured frame to
    be a keyframe with the observed keyframe size. Keyframe encoding time is
    assumed to be the frame's capture instant.
  * NACK retransmission succeeds if RTT <= 120 ms and the packet is within the
    last 128 sent packets; otherwise the frame falls back to PLI/keyframe.
  * Jitter is a deterministic per-packet delay; depacketizer reorder detection
    is approximated by the frame-completion deadline and the model ignores
    out-of-order gap heuristics between adjacent packets.
  * Bandwidth caps without loss, multi-viewer/heterogeneous links, encoder
    reaction of fps/bitrate (rate.rs), and audio health are NOT modeled.

Usage:
  python3 scripts/screen-quality/recovery_model.py \
      --out .scratch/screen-share/baseline/recovery-model.json
"""
import argparse
import datetime
import json
import math
import os
import shutil
import subprocess
import sys
import tempfile

import bench
import fixtures
import metrics

MASK64 = (1 << 64) - 1
PAYLOAD_PER_PACKET = 1150
RTP_HEADER_BYTES = 12
KEYFRAME_COALESCE_NS = 500_000_000
REORDER_WINDOW_NS = 120_000_000
NACK_CACHE_PACKETS = 128

PROFILES = {
    "clean": {},
    "loss1": {"loss_pct": 1.0},
    "loss3": {"loss_pct": 3.0},
    "loss5": {"loss_pct": 5.0},
    "loss10": {"loss_pct": 10.0},
    "burst3of30": {"loss_burst_size": 3, "loss_burst_gap": 30},
    "loss3_rtt50": {"loss_pct": 3.0, "rtt_ms": 50.0},
    "loss3_rtt100": {"loss_pct": 3.0, "rtt_ms": 100.0},
    "loss3_rtt150": {"loss_pct": 3.0, "rtt_ms": 150.0},
    "loss3_jitter30": {"loss_pct": 3.0, "jitter_ms": 30.0},
    "loss5_rtt50": {"loss_pct": 5.0, "rtt_ms": 50.0},
    "loss5_rtt100": {"loss_pct": 5.0, "rtt_ms": 100.0},
}


def splitmix64(value):
    value = (value + 0x9E3779B97F4A7C15) & MASK64
    mixed = value
    mixed = ((mixed ^ (mixed >> 30)) * 0xBF58476D1CE4E5B9) & MASK64
    mixed = ((mixed ^ (mixed >> 27)) * 0x94D049BB133111EB) & MASK64
    return (mixed ^ (mixed >> 31)) & MASK64


def dropped(profile, index, seed):
    burst_gap = profile.get("loss_burst_gap", 0)
    burst_size = profile.get("loss_burst_size", 0)
    if burst_gap > 0 and burst_size > 0 and index % burst_gap < burst_size:
        return True
    pct = profile.get("loss_pct", 0.0)
    if pct > 0.0:
        return (splitmix64(seed ^ index) % 10000) < pct * 100.0
    return False


def make_packets(size_bytes, start_ns, next_free_ns, target_bps):
    """Split a frame into RTP packets paced at target_bps.

    Returns (packets, new_next_free_ns). Packet dicts hold finish_ns and the
    packet's wire size; payload chunking follows a 1150-byte payload cap.
    """
    packets = []
    remaining = max(1, int(size_bytes))
    while remaining > 0:
        chunk = min(PAYLOAD_PER_PACKET, remaining)
        remaining -= chunk
        wire_bytes = chunk + RTP_HEADER_BYTES
        start = max(start_ns, next_free_ns)
        serialization_ns = (wire_bytes * 8 * 1_000_000_000) // target_bps
        finish = start + serialization_ns
        next_free_ns = finish
        packets.append({"wire_bytes": wire_bytes, "finish_ns": finish})
    return packets, next_free_ns


def simulate(frames, fps, target_bps, keyframe_bytes, profile, strategy, seed=1):
    """Simulate one strategy for one impairment profile.

    strategy: "keyframe_only" (no NACK/reorder) or
              "nack_reorder_120ms" (ticket-09 NACK cache + 120 ms reorder).
    """
    interval_ns = int(1_000_000_000 / fps)
    one_way_ns = int(float(profile.get("rtt_ms", 0.0)) * 1_000_000 / 2.0)
    jitter_ns = int(float(profile.get("jitter_ms", 0.0)) * 1_000_000)
    nack = strategy == "nack_reorder_120ms"
    rtt_ns = int(float(profile.get("rtt_ms", 0.0)) * 1_000_000)

    next_free_ns = 0
    packet_index = 0
    decoder_valid = True
    pending_failure = None
    forced_index = None
    last_keyframe_request_ns = -10**18
    next_free_forced = None

    viewer_display_ns = None
    last_displayed_frame = None
    freeze_total_ns = 0
    max_freeze_ns = 0
    freeze_events = []
    pli_attempts = 0
    keyframe_requests = 0
    forced_keyframes = 0
    affected_frames = 0
    recovered_frames = 0
    decoded_frames = 0
    recovered_frame_indices = set()
    original_keyframes = sum(1 for f in frames if f["keyframe"])

    # Precompute keyframe packets using the same pacing start rule at the end;
    # the true keyframe finish time is recomputed when the frame is processed.
    for i, frame in enumerate(frames):
        frame_time_ns = i * interval_ns
        forced_now = forced_index is not None and i >= forced_index
        size_bytes = keyframe_bytes if forced_now else frame["size"]
        is_keyframe = bool(frame["keyframe"]) or forced_now
        packets, next_free_ns = make_packets(
            size_bytes, frame_time_ns, next_free_ns, target_bps
        )
        if forced_now:
            forced_keyframes += 1
            forced_index = None

        # Evaluate packets on the impaired path.
        packet_start_index = packet_index
        packet_index += len(packets)
        any_lost = False
        frame_complete = True
        arrivals = []
        max_arrival = 0
        baseline_finish = max(p["finish_ns"] for p in packets)
        clean_complete = baseline_finish + one_way_ns
        # NACK cache is bounded by packet count at detection time; the latest
        # packet sequence is packet_index - 1.
        latest_sent = packet_index - 1
        for offset, packet in enumerate(packets):
            pidx = packet_start_index + offset
            jitter = (
                splitmix64(seed ^ pidx) % (jitter_ns + 1) if jitter_ns > 0 else 0
            )
            base_arrival = packet["finish_ns"] + one_way_ns
            if dropped(profile, pidx, seed):
                any_lost = True
                if nack and rtt_ns <= REORDER_WINDOW_NS and latest_sent - pidx < NACK_CACHE_PACKETS:
                    arrival = base_arrival + rtt_ns + jitter
                else:
                    frame_complete = False
                    arrival = None
            else:
                arrival = base_arrival + jitter
            if arrival is not None:
                arrivals.append(arrival)
                if arrival > max_arrival:
                    max_arrival = arrival
        if any_lost:
            affected_frames += 1
        if frame_complete and any_lost and nack:
            recovered_frames += 1
            recovered_frame_indices.add(i)

        if decoder_valid and frame_complete:
            # Frame can be decoded; display at max packet arrival, but not
            # faster than one frame interval after the previous display.
            if viewer_display_ns is None:
                display_ns = max_arrival
            else:
                display_ns = max(max_arrival, viewer_display_ns + interval_ns)
            gap = display_ns - viewer_display_ns if viewer_display_ns is not None else 0
            if viewer_display_ns is not None:
                extra = gap - interval_ns
                if extra > 1_000_000:  # >1 ms of stall beyond normal cadence
                    freeze_total_ns += extra
                    max_freeze_ns = max(max_freeze_ns, extra)
                    event = {
                        "start_frame": pending_failure["fail_frame"] if pending_failure else last_displayed_frame,
                        "recovery_frame": i,
                        "stall_ms": round(gap / 1e6, 1),
                        "freeze_ms": round(extra / 1e6, 1),
                        "cause": (
                            pending_failure["cause"] if pending_failure
                            else ("retransmit-delay" if i in recovered_frame_indices else "pacing-or-jitter")
                        ),
                    }
                    if pending_failure and pending_failure.get("pli_attempts"):
                        event["pli_attempts"] = pending_failure["pli_attempts"]
                        event["forced_keyframe"] = pending_failure.get("forced_keyframe", False)
                    freeze_events.append(event)
            viewer_display_ns = display_ns
            last_displayed_frame = i
            decoded_frames += 1
            pending_failure = None
            decoder_valid = True
            continue

        # Frame not displayable (lost packet(s) or decoder waiting for keyframe).
        if decoder_valid:
            # First failure after a valid stream: viewer requests PLI; server
            # coalesces keyframe requests at 500 ms.
            decoder_valid = False
            detection_ns = clean_complete + (REORDER_WINDOW_NS if nack else 0)
            pli_attempts += 1
            server_recv_ns = detection_ns + one_way_ns
            request_ns = max(server_recv_ns, last_keyframe_request_ns + KEYFRAME_COALESCE_NS)
            last_keyframe_request_ns = request_ns
            keyframe_requests += 1
            publisher_recv_ns = request_ns + one_way_ns
            forced_index = max(i + 1, int(math.ceil(publisher_recv_ns / interval_ns)))
            pending_failure = {
                "fail_frame": i,
                "cause": "keyframe-fallback",
                "pli_attempts": 1,
                "forced_keyframe": True,
                "failure_time_ns": detection_ns,
            }
        else:
            # Still waiting for a keyframe: viewer keeps asking; server coalesces.
            pli_attempts += 1
            if pending_failure:
                pending_failure["pli_attempts"] += 1
            if is_keyframe and frame_complete:
                # A natural or forced keyframe arrived: decoder resynchronises.
                pass
            elif frame_time_ns + interval_ns >= last_keyframe_request_ns + KEYFRAME_COALESCE_NS:
                request_ns = max(
                    frame_time_ns + one_way_ns,
                    last_keyframe_request_ns + KEYFRAME_COALESCE_NS,
                )
                last_keyframe_request_ns = request_ns
                keyframe_requests += 1
                publisher_recv_ns = request_ns + one_way_ns
                forced_index = max(i + 1, int(math.ceil(publisher_recv_ns / interval_ns)))

        # A keyframe that completes while the decoder is waiting resynchronises.
        if not decoder_valid and is_keyframe and frame_complete:
            if viewer_display_ns is None:
                display_ns = max_arrival
            else:
                display_ns = max(max_arrival, viewer_display_ns + interval_ns)
            gap = display_ns - viewer_display_ns if viewer_display_ns is not None else 0
            if viewer_display_ns is not None:
                extra = gap - interval_ns
                if extra > 1_000_000:
                    freeze_total_ns += extra
                    max_freeze_ns = max(max_freeze_ns, extra)
                    freeze_events.append(
                        {
                            "start_frame": pending_failure["fail_frame"] if pending_failure else last_displayed_frame,
                            "recovery_frame": i,
                            "stall_ms": round(gap / 1e6, 1),
                            "freeze_ms": round(extra / 1e6, 1),
                            "cause": "keyframe-fallback",
                            "pli_attempts": pending_failure.get("pli_attempts", 0) if pending_failure else 0,
                            "forced_keyframe": forced_now,
                        }
                    )
            viewer_display_ns = display_ns
            last_displayed_frame = i
            decoded_frames += 1
            pending_failure = None
            decoder_valid = True
            forced_index = None

    duration_s = len(frames) / float(fps)
    return {
        "profile": profile,
        "strategy": strategy,
        "frames": len(frames),
        "duration_s": round(duration_s, 3),
        "packets": packet_index,
        "affected_frames": affected_frames,
        "recovered_frames": recovered_frames,
        "recovered_frame_fraction": round(
            recovered_frames / affected_frames, 4
        ) if affected_frames else 0.0,
        "decoded_frames": decoded_frames,
        "viewer_pli_attempts": pli_attempts,
        "viewer_pli_per_s": round(pli_attempts / duration_s, 2),
        "keyframe_requests": keyframe_requests,
        "keyframe_requests_per_s": round(keyframe_requests / duration_s, 2),
        "forced_keyframes": forced_keyframes,
        "keyframe_rate_per_min": round(
            (original_keyframes + forced_keyframes) / duration_s * 60.0, 1
        ),
        "extra_keyframe_bytes": forced_keyframes * keyframe_bytes,
        "extra_keyframe_egress_fraction": round(
            forced_keyframes * keyframe_bytes / max(1, sum(f["size"] for f in frames)), 4
        ),
        "freeze_ms_total": round(freeze_total_ns / 1e6, 1),
        "freeze_ms_per_s": round(freeze_total_ns / 1e6 / duration_s, 1),
        "max_freeze_ms": round(max_freeze_ns / 1e6, 1),
        "freeze_fraction": round(freeze_total_ns / 1e9 / duration_s, 4),
        "freeze_events": freeze_events,
    }


def generate_trace(args, tmpdir):
    """Render fixture, encode production-like VP8, return frames + bitrate."""
    out_dir = tmpdir
    meta = fixtures.render_fixture(
        args.fixture, args.width, args.height, args.fps, args.seconds, out_dir
    )
    variant = bench.variant_by_id(args.variant)
    base_kbps = bench.PRESET_KBPS.get((args.width, args.height, args.fps))
    if base_kbps is None:
        # Fall back to the same bits-per-pixel/frame scaling as 1080p30.
        base_kbps = int(round(2400 * (args.width * args.height * args.fps) / (1920 * 1080 * 30)))
    target_kbps = int(round(base_kbps * args.rate_multiplier))
    encoded = os.path.join(tmpdir, "trace.webm")
    cmd = [
        "ffmpeg", "-hide_banner", "-nostdin", "-loglevel", "error", "-y",
        "-i", meta["y4m"],
    ] + bench.build_encode_args(variant, target_kbps, encoded)
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if proc.returncode != 0:
        raise RuntimeError(proc.stderr.decode("utf-8", "replace")[-500:])
    packets = metrics.probe_packets(encoded)
    frames = [
        {"size": packet["size"], "keyframe": packet["keyframe"]}
        for packet in packets
    ]
    keyframes = [f["size"] for f in frames if f["keyframe"]]
    keyframe_bytes = int(round(sum(keyframes) / len(keyframes))) if keyframes else max(
        (f["size"] for f in frames), default=0
    )
    if args.keep_video:
        shutil.copy(encoded, args.keep_video)
    stream = {
        "fixture": args.fixture,
        "width": args.width,
        "height": args.height,
        "fps": args.fps,
        "seconds": args.seconds,
        "variant": args.variant,
        "target_kbps": target_kbps,
        "encoded_bytes": sum(f["size"] for f in frames),
        "encoded_kbps": round(
            sum(f["size"] for f in frames) * 8 / (len(frames) / args.fps) / 1000.0, 1
        ),
        "frames": len(frames),
        "observed_keyframes": len(keyframes),
        "keyframe_bytes_model": keyframe_bytes,
        "packetization": {
            "payload_per_packet": PAYLOAD_PER_PACKET,
            "rtp_header_bytes": RTP_HEADER_BYTES,
        },
    }
    os.remove(encoded)
    y4m = meta["y4m"]
    if os.path.exists(y4m):
        os.remove(y4m)
    return frames, target_kbps, stream


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--out", default=".scratch/screen-share/baseline/recovery-model.json")
    parser.add_argument("--fixture", default="video")
    parser.add_argument("--width", type=int, default=1280)
    parser.add_argument("--height", type=int, default=720)
    parser.add_argument("--fps", type=int, default=30)
    parser.add_argument("--seconds", type=float, default=6.0)
    parser.add_argument("--variant", default="vp8_screen1")
    parser.add_argument("--rate-multiplier", type=float, default=1.0)
    parser.add_argument("--profiles", default=",".join(PROFILES))
    parser.add_argument("--keep-video")
    args = parser.parse_args()

    tmpdir = tempfile.mkdtemp(prefix="sq-recovery-")
    try:
        frames, target_kbps, stream = generate_trace(args, tmpdir)
        target_bps = target_kbps * 1000
        profiles = {}
        profile_names = [p for p in args.profiles.split(",") if p]
        for name in profile_names:
            if name not in PROFILES:
                raise SystemExit(f"unknown profile {name}; choose from {sorted(PROFILES)}")
            profile = PROFILES[name]
            row = {}
            for strategy in ("keyframe_only", "nack_reorder_120ms"):
                result = simulate(
                    frames, args.fps, target_bps, stream["keyframe_bytes_model"],
                    profile, strategy, seed=1,
                )
                row[strategy] = result
            profiles[name] = row
    finally:
        shutil.rmtree(tmpdir, ignore_errors=True)

    env = bench.environment_info()
    out = {
        "schema": 1,
        "kind": "offline-rtp-recovery-model",
        "note": (
            "MODELED from real encoded VP8 frame sizes and deterministic profiles; "
            "NOT a live client measurement. Live lossy-network matrix (client recovery, "
            "audio health, bitrate/fps reaction) still needs a live/loopback client."
        ),
        "generated_at": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "environment": env,
        "model_parameters": {
            "keyframe_coalesce_ms": KEYFRAME_COALESCE_NS / 1e6,
            "nack_reorder_window_ms": REORDER_WINDOW_NS / 1e6,
            "nack_cache_packets": NACK_CACHE_PACKETS,
            "strategy_keyframe_only": "pre-ticket-09 behavior: any missing frame packet forces PLI/keyframe recovery",
            "strategy_nack_reorder_120ms": "ticket-09 behavior: NACK cache + 120 ms reorder window, then PLI/keyframe",
            "freeze_definition": "sum of inter-display gaps beyond one frame interval; freeze_ms_per_s normalizes over clip duration",
        },
        "stream": stream,
        "profiles": profiles,
    }
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    tmp = args.out + ".tmp"
    with open(tmp, "w") as f:
        json.dump(out, f, indent=2, sort_keys=True)
        f.write("\n")
    os.replace(tmp, args.out)
    print(f"wrote {args.out}")
    for name, row in profiles.items():
        k = row["keyframe_only"]
        n = row["nack_reorder_120ms"]
        print(
            f"{name:16s} keyframe-only freeze={k['freeze_ms_total']:7.1f}ms max={k['max_freeze_ms']:6.1f}ms "
            f"| nack freeze={n['freeze_ms_total']:7.1f}ms max={n['max_freeze_ms']:6.1f}ms "
            f"recovered={n['recovered_frame_fraction']}"
        )


if __name__ == "__main__":
    main()
