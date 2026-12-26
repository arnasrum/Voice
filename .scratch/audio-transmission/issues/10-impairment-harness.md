# 10: Add a deterministic audio impairment harness

See the [spec](../spec.md).

**What to build:** Add an automated test harness that drives the voice audio path through controlled network conditions: loss (single/burst), latency, jitter, reordering, duplication, and bandwidth caps. Prefer an in-process queue/scheduler over real sockets so tests are deterministic and fast; use existing server/client WebRTC loopback tests as the model where a real peer connection is needed. Assert sequence/continuity, playout latency bounds, concealment/FEC behavior, and audio energy/quality against a reference tone/speech sample. Keep it runnable in focused test commands.

**Blocked by:** none. Later tickets consume the harness.

**Status:** ready-for-agent

- [ ] Deterministic profiles for loss, jitter, reorder, duplication, and bandwidth cap run without external tools or network access.
- [ ] Tests fail on dropped/reordered/duplicated frames, excessive playout delay, silence where FEC/PLC should recover, or decoder reset regressions.
- [ ] Harness supports injecting conditions into the client playback + server relay seams (or a loopback peer path) without changing production defaults.
- [ ] Focused commands run the suite in seconds; `cargo fmt --all -- --check` and workspace checks pass.
