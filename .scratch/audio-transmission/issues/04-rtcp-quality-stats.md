# 04: Collect per-leg voice quality statistics

See the [spec](../spec.md).

**What to build:** Stop discarding RTCP and playout state. Parse RTCP receiver reports for the microphone uplink on the client (from the server) and for each forwarded track on the server (from listeners): fraction lost, cumulative packets lost, interarrival jitter, and RTT from LSR/DLSR when present. Track client-side per-source playout counters (packets received, sequence gaps, FEC recoveries, PLC concealments, rebuffer/resets, buffer delay) and capture/output underruns. Expose snapshots through a small stats type with deterministic unit tests and periodic debug logging (environment-gated if needed so normal calls stay quiet). Do not add user-facing UI or external telemetry in this ticket.

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] RTCP receiver-report fields and RTT are parsed into per-leg counters on both client and server without blocking media; drain loops keep running after malformed reports.
- [ ] Client playout counters and device underrun/overflow counters are updated at the points they occur and can be snapshotted per source/stream.
- [ ] A debug log/line reports the stats at a bounded interval when enabled; default calls emit no new periodic output.
- [ ] Unit tests cover RTCP parsing, lost/jitter/RTT accumulation, playout counters, and underrun counting; `cargo fmt --all -- --check`, focused server/client voice tests, and workspace checks pass.
