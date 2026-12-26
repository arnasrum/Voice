# 11: Adapt Opus bitrate and FEC to measured loss

See the [spec](../spec.md).

**What to build:** Feed per-leg loss/jitter statistics (ticket 04) back into the microphone Opus encoder (ticket 01) while a call is active. Increase in-band FEC/redundancy and lower the target bitrate during sustained loss or congestion; return to the normal profile when conditions recover. Change settings on the audio thread without dropping capture continuity, and keep settings bounded. Apply server-side recipient queue/backpressure policy using the same stats if needed, without changing the RTP relay semantics from ticket 05.

**Blocked by:** 01, 04, 05. Best verified after 06 and 10.

**Status:** ready-for-agent

- [ ] Encoder bitrate/loss-hint/FEC changes in bounded steps from measured per-leg stats and recovers after loss stops; no panic or audio-thread stall while reconfiguring.
- [ ] Defaults without loss match ticket 01's profile; low-bandwidth caps remain intelligible.
- [ ] Tests drive synthetic loss reports and assert encoder setting transitions and stability/hysteresis; `cargo fmt --all -- --check`, focused server/client voice tests, and workspace checks pass.
