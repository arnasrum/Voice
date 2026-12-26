# 10: Add a deterministic audio impairment harness

See the [spec](../spec.md).

**What to build:** Add an automated test harness that drives the voice audio path through controlled network conditions: loss (single/burst), latency, jitter, reordering, duplication, and bandwidth caps. Prefer an in-process queue/scheduler over real sockets so tests are deterministic and fast; use existing server/client WebRTC loopback tests as the model where a real peer connection is needed. Assert sequence/continuity, playout latency bounds, concealment/FEC behavior, and audio energy/quality against a reference tone/speech sample. Keep it runnable in focused test commands.

**Blocked by:** none. Later tickets consume the harness.

**Status:** done

- [x] Deterministic profiles for loss, jitter, reorder, duplication, and bandwidth cap run without external tools or network access.
- [x] Tests fail on dropped/reordered/duplicated frames, excessive playout delay, silence where FEC/PLC should recover, or decoder reset regressions.
- [x] Harness supports injecting conditions into the client playback + server relay seams (or a loopback peer path) without changing production defaults.
- [x] Focused commands run the suite in seconds; `cargo fmt --all -- --check` and workspace checks pass.

## Implementation notes

- `crates/protocol/src/impairment.rs` (exported as `voice_protocol::impairment`): deterministic 20 ms packet stream profiles for latency, seeded jitter, single/burst loss patterns, reorder delay, duplication, and virtual-link bandwidth serialization; no sockets or external tools.
- `crates/client/src/audio/playback/harness.rs` (`#[cfg(test)]`): drives encoded 400 Hz voice frames through playback using virtual timestamps, computes encoding/relay quality metrics (tone-energy ratio, frame RMS, concealment energy), stops at the expected final sequence to avoid trailing PLC inflation, and asserts playout latency/target/queue bounds plus reset/FEC/PLC/duplicate invariants.
- Cases cover jitter + reorder + duplicate, single packet loss (FEC plus tail concealment energy), burst loss (PLC recovery energy), bandwidth cap with serialization beyond a frame and delayed tail relative to no-cap baseline, and latency-only baseline; server test feeds an impaired stream through `Timeline::start_source`/`map_packet`, asserting every arrival maps and payload/sequence/timestamp/marker are preserved.
- Jitter modulo uses `u128` arithmetic with a `Duration::MAX` regression test.

## Verification

- `cargo fmt --all -- --check` clean.
- `cargo test --locked -p voice-protocol impairment` -> 5 passed.
- `cargo test --locked -p voice-client --bin voice-client audio::playback::harness` -> 5 passed.
- `cargo test --locked -p voice-server http::voice::media::tests::relay_timeline` -> 2 passed.
- `cargo check --workspace --all-targets --locked` clean.
