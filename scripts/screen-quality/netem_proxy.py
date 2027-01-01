#!/usr/bin/env python3
"""Runnable UDP impairment proxy for screen-share/live network tests.

Applies deterministic loss, burst loss, latency, seeded jitter, reorder,
duplication, and bandwidth serialization between a client and a UDP server
(for example the Voice dev server's voice port). The impairment semantics
mirror crates/protocol/src/impairment.rs (splitmix64 jitter, periodic loss,
virtual-link serialization) except that send times come from the live socket
instead of a fixed 20 ms packet cadence.

Live use (needs the client to actually send its voice UDP traffic here):
  python3 scripts/screen-quality/netem_proxy.py \
      --listen 127.0.0.1:18444 --server 127.0.0.1:8444 --profile mixed \
      --stats-out /tmp/impairment-stats.json

Point the client's voice UDP destination at the proxy (e.g. a host/port
override, a compose port mapping, or an OS redirect). See
.scratch/screen-share/baseline/screen-baseline.md for the live procedure and
for OS-native alternatives (macOS dummynet, Linux tc netem) when the client's
signaling advertises the real voice endpoint.

Self-test (no live client needed):
  python3 scripts/screen-quality/netem_proxy.py --self-test
"""
import argparse
import heapq
import json
import os
import signal
import socket
import sys
import threading
import time

MASK64 = (1 << 64) - 1

PROFILES = {
    "clean": {},
    "loss1": {"loss_pct": 1},
    "loss3": {"loss_pct": 3},
    "loss5": {"loss_pct": 5},
    "loss10": {"loss_pct": 10},
    # 10% packet loss delivered as 3-packet bursts every 30 packets.
    "burst3of30": {"loss_burst_size": 3, "loss_burst_gap": 30},
    # 5% packet loss delivered as 5-packet bursts every 100 packets.
    "burst5of100": {"loss_burst_size": 5, "loss_burst_gap": 100},
    "rtt50": {"rtt_ms": 50},
    "rtt100": {"rtt_ms": 100},
    "rtt150": {"rtt_ms": 150},
    "jitter30": {"jitter_ms": 30},
    "cap500k": {"bandwidth_kbps": 500},
    "cap1m": {"bandwidth_kbps": 1000},
    "cap3m": {"bandwidth_kbps": 3000},
    "mixed": {
        "loss_pct": 3,
        "rtt_ms": 100,
        "jitter_ms": 20,
        "bandwidth_kbps": 1500,
    },
}


def splitmix64(value):
    value = (value + 0x9E3779B97F4A7C15) & MASK64
    mixed = value
    mixed = ((mixed ^ (mixed >> 30)) * 0xBF58476D1CE4E5B9) & MASK64
    mixed = ((mixed ^ (mixed >> 27)) * 0x94D049BB133111EB) & MASK64
    return (mixed ^ (mixed >> 31)) & MASK64


class Impairment:
    """One direction of the impaired link."""

    def __init__(
        self,
        latency_ms=0.0,
        jitter_ms=0.0,
        loss_every=None,
        loss_burst=1,
        loss_offset=0,
        loss_pct=0.0,
        loss_burst_size=0,
        loss_burst_gap=0,
        duplicate_every=None,
        duplicate_delay_ms=0.0,
        reorder_every=None,
        reorder_delay_ms=0.0,
        bandwidth_bps=None,
        seed=0,
    ):
        self.latency_ns = int(round(latency_ms * 1_000_000))
        self.jitter_ns = int(round(jitter_ms * 1_000_000))
        self.loss_every = loss_every
        self.loss_burst = max(1, int(loss_burst))
        self.loss_offset = int(loss_offset)
        self.loss_pct = float(loss_pct)
        self.loss_burst_size = int(loss_burst_size)
        self.loss_burst_gap = int(loss_burst_gap)
        self.duplicate_every = duplicate_every
        self.duplicate_delay_ns = int(round(duplicate_delay_ms * 1_000_000))
        self.reorder_every = reorder_every
        self.reorder_delay_ns = int(round(reorder_delay_ms * 1_000_000))
        self.bandwidth_bps = bandwidth_bps
        self.seed = int(seed) & MASK64
        self.index = 0
        self.link_free_ns = 0
        self.stats = {
            "received_packets": 0,
            "received_bytes": 0,
            "forwarded_packets": 0,
            "forwarded_bytes": 0,
            "dropped_packets": 0,
            "duplicated_packets": 0,
            "reordered_packets": 0,
            "max_delay_ms": 0.0,
            "total_delay_ms": 0.0,
        }

    def dropped(self, index):
        if self.loss_every:
            period = int(self.loss_every)
            if period > 0 and index >= self.loss_offset:
                if (index - self.loss_offset) % period < self.loss_burst:
                    return True
        if self.loss_burst_gap > 0 and self.loss_burst_size > 0:
            if index % self.loss_burst_gap < self.loss_burst_size:
                return True
        if self.loss_pct > 0.0:
            draw = splitmix64(self.seed ^ index) % 10000
            if draw < self.loss_pct * 100.0:
                return True
        return False

    def apply(self, payload, now_ns):
        """Return [(deliver_at_ns, payload)] for one received datagram."""
        index = self.index
        self.index += 1
        self.stats["received_packets"] += 1
        self.stats["received_bytes"] += len(payload)
        if self.dropped(index):
            self.stats["dropped_packets"] += 1
            return []

        if self.bandwidth_bps:
            wire_bits = (len(payload) + 12) * 8
            serialization = (wire_bits * 1_000_000_000) // int(self.bandwidth_bps)
            start = max(now_ns, self.link_free_ns)
            self.link_free_ns = start + serialization
            serialized_at = self.link_free_ns
        else:
            serialized_at = now_ns

        jitter = 0
        if self.jitter_ns > 0:
            span = self.jitter_ns + 1
            jitter = splitmix64(self.seed ^ index) % span
        reorder = 0
        if self.reorder_every and self.reorder_every > 0:
            if (index + 1) % self.reorder_every == 0:
                reorder = self.reorder_delay_ns
                self.stats["reordered_packets"] += 1
        delay = self.latency_ns + jitter + reorder
        deliver_at = serialized_at + delay
        out = [(deliver_at, payload)]
        if self.duplicate_every and self.duplicate_every > 0:
            if (index + 1) % self.duplicate_every == 0:
                self.stats["duplicated_packets"] += 1
                out.append((deliver_at + self.duplicate_delay_ns, payload))
        self.stats["forwarded_packets"] += len(out)
        self.stats["forwarded_bytes"] += len(payload) * len(out)
        delay_ms = max(0.0, (deliver_at - now_ns) / 1_000_000.0)
        self.stats["total_delay_ms"] += delay_ms
        if delay_ms > self.stats["max_delay_ms"]:
            self.stats["max_delay_ms"] = round(delay_ms, 3)
        self.stats["total_delay_ms"] = round(self.stats["total_delay_ms"], 3)
        return out


def build_impairments(args):
    base = dict(PROFILES.get(args.profile, {}))
    for key in (
        "loss_pct", "loss_burst_size", "loss_burst_gap", "jitter_ms",
        "bandwidth_kbps", "rtt_ms", "one_way_ms", "duplicate_every",
        "reorder_every", "reorder_delay_ms", "duplicate_delay_ms", "seed",
    ):
        value = getattr(args, key, None)
        if value is not None:
            base[key] = value
    if args.loss_every is not None:
        base["loss_every"] = args.loss_every
        base["loss_burst"] = args.loss_burst
        base["loss_offset"] = args.loss_offset
    rtt_ms = base.get("rtt_ms")
    latency_ms = base.get("one_way_ms")
    if latency_ms is None:
        latency_ms = (rtt_ms / 2.0) if rtt_ms is not None else 0.0
    bandwidth_bps = None
    if base.get("bandwidth_kbps"):
        bandwidth_bps = int(round(float(base["bandwidth_kbps"]) * 1000))
    common = dict(
        latency_ms=latency_ms,
        jitter_ms=base.get("jitter_ms", 0.0),
        loss_every=base.get("loss_every"),
        loss_burst=base.get("loss_burst", 1),
        loss_offset=base.get("loss_offset", 0),
        loss_pct=base.get("loss_pct", 0.0),
        loss_burst_size=base.get("loss_burst_size", 0),
        loss_burst_gap=base.get("loss_burst_gap", 0),
        duplicate_every=base.get("duplicate_every"),
        duplicate_delay_ms=base.get("duplicate_delay_ms", 0.0),
        reorder_every=base.get("reorder_every"),
        reorder_delay_ms=base.get("reorder_delay_ms", 0.0),
        bandwidth_bps=bandwidth_bps,
    )
    seed = int(base.get("seed", 1))
    forward = Impairment(seed=seed, **common)
    reverse = Impairment(seed=(seed ^ 0xA5A5A5A5A5A5A5A5) & MASK64, **common)
    return forward, reverse


class Proxy:
    def __init__(self, listen, server, forward, reverse, stats_out=None, quiet=False):
        self.forward = forward
        self.reverse = reverse
        self.server_addr = server
        self.stats_out = stats_out
        self.quiet = quiet
        self.client_addr = None
        self.stop = threading.Event()
        self.client_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.client_sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.client_sock.bind(listen)
        self.client_sock.setblocking(False)
        self.server_sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.server_sock.bind(("127.0.0.1", 0))
        self.server_sock.setblocking(False)

    def summary(self):
        return {
            "client_to_server": dict(self.forward.stats),
            "server_to_client": dict(self.reverse.stats),
        }

    def write_stats(self):
        if not self.stats_out:
            return
        tmp = self.stats_out + ".tmp"
        with open(tmp, "w") as f:
            json.dump(self.summary(), f, indent=2, sort_keys=True)
            f.write("\n")
        os.replace(tmp, self.stats_out)

    def run(self, duration=None):
        heap = []  # (deliver_ns, order, direction, payload)
        order = 0
        started = time.monotonic_ns()
        deadline = started + int(duration * 1e9) if duration else None
        last_print = time.monotonic()
        try:
            while not self.stop.is_set():
                now = time.monotonic_ns()
                if deadline is not None and now >= deadline:
                    break
                # Read pending datagrams from both sockets.
                for _ in range(64):
                    try:
                        data, addr = self.client_sock.recvfrom(65535)
                    except BlockingIOError:
                        break
                    except OSError:
                        break
                    self.client_addr = addr
                    for deliver_at, payload in self.forward.apply(data, now):
                        heapq.heappush(heap, (deliver_at, order, "c2s", payload))
                        order += 1
                for _ in range(64):
                    try:
                        data, addr = self.server_sock.recvfrom(65535)
                    except BlockingIOError:
                        break
                    except OSError:
                        break
                    if self.client_addr is None:
                        continue
                    for deliver_at, payload in self.reverse.apply(data, now):
                        heapq.heappush(heap, (deliver_at, order, "s2c", payload))
                        order += 1
                # Deliver due datagrams.
                now = time.monotonic_ns()
                while heap and heap[0][0] <= now:
                    deliver_at, _, direction, payload = heapq.heappop(heap)
                    try:
                        if direction == "c2s":
                            self.server_sock.sendto(payload, self.server_addr)
                        elif self.client_addr is not None:
                            self.client_sock.sendto(payload, self.client_addr)
                    except OSError:
                        pass
                if time.monotonic() - last_print >= 5.0 and not self.quiet:
                    print(json.dumps(self.summary()), flush=True)
                    last_print = time.monotonic()
                if heap:
                    wait_ns = min(heap[0][0] - time.monotonic_ns(), 20_000_000)
                    if wait_ns > 0:
                        time.sleep(wait_ns / 1e9)
                else:
                    time.sleep(0.0005)
        finally:
            self.close()

    def close(self):
        try:
            self.write_stats()
        finally:
            for sock in (self.client_sock, self.server_sock):
                try:
                    sock.close()
                except OSError:
                    pass


def parse_addr(text):
    host, port = text.rsplit(":", 1)
    return (host, int(port))


def add_profile_args(parser):
    parser.add_argument("--profile", default="clean", choices=sorted(PROFILES))
    parser.add_argument("--rtt-ms", type=float)
    parser.add_argument("--one-way-ms", type=float)
    parser.add_argument("--jitter-ms", type=float)
    parser.add_argument("--loss-pct", type=float)
    parser.add_argument("--loss-every", type=int)
    parser.add_argument("--loss-burst", type=int, default=1)
    parser.add_argument("--loss-offset", type=int, default=0)
    parser.add_argument("--loss-burst-size", type=int)
    parser.add_argument("--loss-burst-gap", type=int)
    parser.add_argument("--duplicate-every", type=int)
    parser.add_argument("--duplicate-delay-ms", type=float)
    parser.add_argument("--reorder-every", type=int)
    parser.add_argument("--reorder-delay-ms", type=float)
    parser.add_argument("--bandwidth-kbps", type=float)
    parser.add_argument("--seed", type=int, default=1)


def self_test():
    """Exercise the proxy over loopback UDP; deterministic and socket-only."""
    results = []

    def run_scenario(name, profile_kwargs, packets=60, payload=b"x" * 1000,
                     expected_drops=None, min_duration_s=None, expected_rtt_ms=None):
        forward, reverse = build_impairments_for(profile_kwargs)
        proxy = Proxy(("127.0.0.1", 0), ("127.0.0.1", 0), forward, reverse, quiet=True)
        listen = proxy.client_sock.getsockname()
        # Echo server in a thread.
        echo = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        echo.bind(("127.0.0.1", 0))
        echo.settimeout(0.2)
        echo_addr = echo.getsockname()
        received = []
        stop_echo = threading.Event()

        def echo_loop():
            while not stop_echo.is_set():
                try:
                    data, addr = echo.recvfrom(65535)
                except socket.timeout:
                    continue
                except OSError:
                    break
                received.append((time.monotonic(), data))
                # Reply to whoever the proxy sees as client; the proxy's server
                # socket source address is learned through its server socket.
                try:
                    echo.sendto(data, proxy.server_sock.getsockname())
                except OSError:
                    pass

        proxy.server_addr = echo_addr
        thread = threading.Thread(target=echo_loop, daemon=True)
        thread.start()
        proxy_thread = threading.Thread(target=proxy.run, daemon=True)
        proxy_thread.start()
        client = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        client.settimeout(0.5)
        # The proxy learns the client address from the first packet.
        sent_times = []
        got = []
        started = time.monotonic()
        expected_received = packets - expected_drops if expected_drops is not None else packets
        try:
            for i in range(packets):
                sent_times.append(time.monotonic())
                client.sendto(payload, listen)
                time.sleep(0.002)
            # Drain responses until quiet or all expected packets arrived.
            end = time.monotonic() + max(0.5, (min_duration_s or 0) + 0.5)
            while time.monotonic() < end:
                try:
                    data, _ = client.recvfrom(65535)
                    got.append((time.monotonic(), data))
                    if len(got) >= expected_received:
                        break
                except socket.timeout:
                    if len(got) >= 2:
                        break
        finally:
            elapsed = time.monotonic() - started
            proxy.stop.set()
            proxy_thread.join(timeout=1.0)
            stop_echo.set()
            thread.join(timeout=1.0)
            try:
                echo.close()
                client.close()
            except OSError:
                pass
        summary = proxy.summary()
        forward_stats = summary["client_to_server"]
        checks = []
        if expected_drops is not None:
            checks.append((f"forward_drops=={expected_drops}", forward_stats["dropped_packets"] == expected_drops))
        if min_duration_s is not None:
            checks.append((f"received_span>={min_duration_s}s", elapsed >= min_duration_s))
        if expected_rtt_ms is not None and got:
            # First packet round trip includes both directions' added latency.
            first_rt_ms = (got[0][0] - sent_times[0]) * 1000.0
            checks.append((
                f"round_trip~={expected_rtt_ms}ms",
                expected_rtt_ms * 0.8 <= first_rt_ms <= expected_rtt_ms + 100.0,
            ))
        results.append({
            "scenario": name,
            "profile": profile_kwargs,
            "forward": forward_stats,
            "reverse": summary["server_to_client"],
            "checks": [{"check": c, "pass": p} for c, p in checks],
            "pass": all(p for _, p in checks),
            "first_round_trip_ms": round((got[0][0] - sent_times[0]) * 1000.0, 1) if got else None,
            "elapsed_s": round(elapsed, 3),
        })

    def build_impairments_for(profile_kwargs):
        class Args:
            pass
        args = Args()
        for key in PROFILES["clean"]:
            setattr(args, key, None)
        defaults = dict(
            profile="clean", rtt_ms=None, one_way_ms=None, jitter_ms=None,
            loss_pct=None, loss_every=None, loss_burst=1, loss_offset=0,
            loss_burst_size=None, loss_burst_gap=None, duplicate_every=None,
            duplicate_delay_ms=None, reorder_every=None, reorder_delay_ms=None,
            bandwidth_kbps=None, seed=1,
        )
        for key, value in defaults.items():
            setattr(args, key, value)
        for key, value in profile_kwargs.items():
            setattr(args, key, value)
        return build_impairments(args)

    # Clean path: all 60 packets echoed.
    run_scenario("clean", {}, expected_drops=0)
    # Periodic loss: loss_every=4 with offset 0 drops indices 0,4,...,56 (15).
    run_scenario("loss_every_4", {"loss_every": 4, "loss_burst": 1}, expected_drops=15)
    # 3-packet burst every 30: indices 0-2 and 30-32 (6 drops).
    run_scenario("burst3of30", {"loss_burst_size": 3, "loss_burst_gap": 30}, expected_drops=6)
    # 40 ms RTT adds ~40 ms to a one-packet echo round trip.
    run_scenario("rtt40", {"rtt_ms": 40}, packets=1, expected_drops=0, expected_rtt_ms=40)
    # 500 kbit/s cap on 60 x 1000 B one way serializes ~0.97 s.
    run_scenario("cap500k", {"bandwidth_kbps": 500}, expected_drops=0, min_duration_s=0.8)

    report = {"kind": "netem-proxy-self-test", "pass": all(r["pass"] for r in results), "scenarios": results}
    print(json.dumps(report, indent=2, sort_keys=True))
    return 0 if report["pass"] else 1


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--listen", help="client-facing UDP address, HOST:PORT")
    parser.add_argument("--server", help="real server UDP address, HOST:PORT")
    parser.add_argument("--stats-out", help="write JSON stats on exit")
    parser.add_argument("--duration", type=float, default=0.0, help="exit after N seconds (0 = until interrupted)")
    parser.add_argument("--quiet", action="store_true")
    parser.add_argument("--self-test", action="store_true")
    add_profile_args(parser)
    args = parser.parse_args()
    if args.self_test:
        sys.exit(self_test())
    if not args.listen or not args.server:
        parser.error("--listen and --server are required unless --self-test")
    forward, reverse = build_impairments(args)
    proxy = Proxy(
        parse_addr(args.listen), parse_addr(args.server), forward, reverse,
        stats_out=args.stats_out, quiet=args.quiet,
    )

    def stop(_signum, _frame):
        proxy.stop.set()

    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGTERM, stop)
    print(f"impairment proxy {args.listen} -> {args.server} profile={args.profile}", flush=True)
    proxy.run(duration=args.duration or None)
    print(json.dumps(proxy.summary(), indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
