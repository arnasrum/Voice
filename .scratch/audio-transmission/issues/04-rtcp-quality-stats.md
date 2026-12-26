# 04: Collect per-leg voice quality statistics

See the [spec](../spec.md).

**What to build:** Stop discarding RTCP and playout state. Parse RTCP receiver reports for the microphone uplink on the client (from the server) and for each forwarded track on the server (from listeners): fraction lost, cumulative packets lost, interarrival jitter, and RTT from LSR/DLSR when present. Track client-side per-source playout counters (packets received, sequence gaps, FEC recoveries, PLC concealments, rebuffer/resets, buffer delay) and capture/output underruns. Expose snapshots through a small stats type with deterministic unit tests and periodic debug logging (environment-gated if needed so normal calls stay quiet). Do not add user-facing UI or external telemetry in this ticket.

**Blocked by:** none.

**Status:** done

- [x] RTCP receiver-report fields and RTT are parsed into per-leg counters on both client and server without blocking media; drain loops keep running after malformed reports.
- [x] Client playout counters and device underrun/overflow counters are updated at the points they occur and can be snapshotted per source/stream.
- [x] A debug log/line reports the stats at a bounded interval when enabled; default calls emit no new periodic output.
- [x] Unit tests cover RTCP parsing, lost/jitter/RTT accumulation, playout counters, and underrun counting; `cargo fmt --all -- --check`, focused server/client voice tests, and workspace checks pass.

## Implementation notes

- `crates/protocol/src/media_stats.rs`: shared `LegStats`, `ReceiverReportBlock`, NTP-middle conversion, and RFC LSR/DLSR RTT computation; exported through `voice_protocol::media_stats`.
- `crates/client/src/voice.rs`: drains microphone sender RTCP, parses receiver reports filtered by sender SSRC, and drains audio receiver RTCP so Sender Reports are processed and receiver reports are generated; `VOICE_AUDIO_STATS=1` enables a 5-second uplink/playback stats line.
- `crates/client/src/audio/stats.rs`, `playback.rs`, `pcm.rs`, `device.rs`, `audio.rs`: per-stream receipt/decode stats (`packets_received`, `sequence_gaps`, `fec_recoveries`, `plc_concealments`, `resets`, `buffer_delay`), capture/output ring overflow totals, output underrun frame count, and an `AudioStats` snapshot on `Playback`.
- `crates/server/src/http/voice/media/audio_stats.rs` and `media.rs`: per-forwarded-track listener RTCP drain/stats, receiver RTCP drain for microphone uplinks, `VOICE_AUDIO_STATS=1` logging, and precise malformed-RTCP continuation that still terminates on closed pipes/buffers.

## Verification

- Independent review found missing receiver RTCP polling (zero LSR/DLSR), FEC/PLC classification for packets without LBRR, double-counted local sequence gaps, and over-broad malformed-error continuation; all were addressed (CELT-only packets now bypass FEC; SILK/hybrid LBRR presence remains an opus binding limitation noted in code).
- `cargo fmt --all -- --check` clean.
- `cargo test --locked -p voice-protocol media_stats`: 4 passed.
- `cargo test --locked -p voice-client --bin voice-client audio::`: 41 passed.
- `cargo test --locked -p voice-client --bin voice-client voice::tests`: 5 passed.
- `cargo test --locked -p voice-server audio_stats`: 3 passed.
- `cargo check --workspace --all-targets --locked` clean.
