# 11: Adapt Opus bitrate and FEC to measured loss

See the [spec](../spec.md).

**What to build:** Feed per-leg loss/jitter statistics (ticket 04) back into the microphone Opus encoder (ticket 01) while a call is active. Increase in-band FEC/redundancy and lower the target bitrate during sustained loss or congestion; return to the normal profile when conditions recover. Change settings on the audio thread without dropping capture continuity, and keep settings bounded. Apply server-side recipient queue/backpressure policy using the same stats if needed, without changing the RTP relay semantics from ticket 05.

**Blocked by:** 01, 04, 05. Best verified after 06 and 10.

**Status:** done

- [x] Encoder bitrate/loss-hint/FEC changes in bounded steps from measured per-leg stats and recovers after loss stops; no panic or audio-thread stall while reconfiguring.
- [x] Defaults without loss match ticket 01's profile; low-bandwidth caps remain intelligible.
- [x] Tests drive synthetic loss reports and assert encoder setting transitions and stability/hysteresis; `cargo fmt --all -- --check`, focused server/client voice tests, and workspace checks pass.

## Implementation notes

- `crates/client/src/audio.rs`: `EncoderAdaptation` smooths reported loss/jitter and switches between Normal (32 kbps, 10% loss hint), Protected (24 kbps, 25%), and Emergency (16 kbps, 40%), all VBR/Voice/complexity 6/in-band FEC on. Enter after 3 consecutive observations, recover after 5 (hysteresis on smoothed values); jitter ≥50 ms contributes pressure and ≥200 ms severe pressure. Reconfigure at 20 ms frame boundaries every 5 frames via `configure_encoder`; failures log and keep capture running.
- `crates/client/src/voice.rs`: 200 ms RTCP quality control tick feeds `LegStats.fraction_lost`/`jitter` to `audio::Session::set_uplink_quality`; defaults remain zero/Normal until reports arrive. RTP relay semantics unchanged (server broadcast queue already drops under backpressure).
- Tests cover synthetic loss rise/recovery, single-spike stability, profile bounds/FEC retention, and encoder settings readback; defaults remain ticket 01's profile.
