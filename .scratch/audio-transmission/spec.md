# Voice audio transmission quality

Status: ready-for-human

Extends the voice channel path from [desktop-voice](../desktop-voice/spec.md) and the local audio processing from [noise-suppression](../noise-suppression/spec.md) without changing their user-facing controls.

## Problem

Voice calls are intelligible on stable LANs but degrade under realistic network and scheduling pressure:

- The server discards incoming RTP headers and re-emits every audio payload as a synthetic 20 ms sample, so sender-to-server loss becomes time compression and receivers cannot conceal it.
- Opus runs on library defaults while SDP advertises optional FEC; there is no bitrate, complexity, DTX, loss-hint, or FEC policy.
- The playback jitter buffer is fixed at a few packets with no jitter estimate, FEC recovery, or clock-drift compensation.
- Capture processing and playback feeding share one 4 ms-polled worker; suppression adds a 30 ms lookahead even when Off; output can clip when gains stack; device-rate conversion is linear interpolation.
- No per-leg loss, jitter, RTT, or underrun counters exist, and no test exercises loss, jitter, reordering, or duplication.

## Scope

- Microphone capture through the client voice worker, Opus encode/decode, the server voice media relay for audio, the client jitter buffer/mixer/output feed, and the server/client media path tests and diagnostics needed to verify it.
- Keep the existing WebRTC/SRTP UDP transport, signaling transport, and single-relay server topology.
- Keep the existing settings surface and defaults for mute, deafen, push-to-talk, per-member gain, and noise suppression models.

## Out of scope

- Screen-share video, system-audio capture quality, and excluding Voice's own call audio from system-audio capture. Track those with the screen-share feature.
- TURN or fallback relay for networks that block UDP; `docs/adr/0002-separate-text-and-voice-transports.md` decides that policy.
- New user-facing call diagnostics panels or server dashboards; statistics are collected in-process for tests and debug logs first.
- Rewriting the voice stack on another WebRTC implementation. Revisit only after the in-place transport changes stop paying off.

## Acceptance criteria

1. Voice uses an explicit, loss-resilient Opus profile (48 kHz mono, 32 kbps, VBR, complexity 6, signal Voice, in-band FEC with a 10% loss hint). Playback recovers a single missing frame from the following packet's FEC before falling back to PLC, and outputs exactly one 20 ms frame per sequence step.
2. Playback output cannot clip: mixed audio is transparent below the limiter threshold and stays within full scale when multiple members or boosted gains stack.
3. A single media write timeout (100 ms) does not end the voice session; only peer-connection loss and device failure do.
4. The server relay forwards RTP sequence numbers, timestamps, markers, and payload unchanged (with a per-recipient SSRC) so receivers observe sender-to-server loss as sequence gaps.
5. The playback jitter buffer adapts its target delay to observed jitter, uses FEC before PLC, compensates sender/receiver clock drift without periodic decoder resets, and resets only on long discontinuities.
6. Capture processing cannot starve playback: capture DSP and output feeding run independently, output keeps a bounded cushion, and device underruns are counted. Suppression Off adds no algorithmic lookahead (see ticket 08 for the toggle tradeoff).
7. Device sample-rate conversion uses a band-limited resampler with measured stopband attenuation for 44.1 kHz, 48 kHz, and 96 kHz devices.
8. Per-leg loss, jitter, RTT, concealment, and underrun statistics are available through debug logging and assertions.
9. A deterministic network-impairment harness covers loss, latency, jitter, reordering, duplication, and bandwidth caps, with automated checks for continuity, latency bounds, and quality.
10. Encoder bitrate/FEC adapts to measured per-leg loss within the bounds in ticket 11.

## Delivery order

1. Basic codec and output robustness: tickets 01–03.
2. RTP timing, receiver playout, and adaptive rate: tickets 04–06 and 11.
3. Real-time path and device conversion: tickets 07–09.
4. Impairment coverage and echo-cancellation quality: tickets 10 and 12.

## Implementation tickets

- [01: Define the Opus voice profile and recover loss with FEC](issues/01-opus-voice-profile.md)
- [02: Limit playback peaks before device output](issues/02-playback-limiter.md)
- [03: Keep the voice session alive through short write stalls](issues/03-write-stall-resilience.md)
- [04: Collect per-leg voice quality statistics](issues/04-rtcp-quality-stats.md)
- [05: Preserve RTP timing through the voice relay](issues/05-rtp-timing-relay.md)
- [06: Make the jitter buffer adaptive with drift compensation](issues/06-adaptive-jitter-buffer.md)
- [07: Split capture processing from playback feeding](issues/07-thread-split-playback.md)
- [08: Remove fixed lookahead when noise suppression is off](issues/08-suppression-off-latency.md)
- [09: Use a band-limited resampler for device rates](issues/09-band-limited-resampler.md)
- [10: Add a deterministic audio impairment harness](issues/10-impairment-harness.md)
- [11: Adapt Opus bitrate and FEC to measured loss](issues/11-adaptive-bitrate-fec.md)
- [12: Improve echo cancellation residual quality](issues/12-echo-cancellation-quality.md)
- [13: Add objective voice quality and mouth-to-ear delay gates](issues/13-objective-quality-and-delay-budget.md)
- [14: Evaluate 2026 open denoisers against DeepFilterNet3](issues/14-denoiser-evaluation.md)

## Comments

- Scope follows the 2026-12-26 audio transmission review. Tickets 01–03 are the basic slice; later tickets depend on the stated blockers.
