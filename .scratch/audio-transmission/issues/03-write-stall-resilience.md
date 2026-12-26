# 03: Keep the voice session alive through short write stalls

See the [spec](../spec.md).

**What to build:** A single 100 ms `write_sample` timeout (`AUDIO_WRITE_TIMEOUT` in `crates/client/src/voice.rs`) currently returns `UDP_LOST` and ends the whole voice session. Change the send loop so a transient write timeout drops that captured frame, counts the miss, and keeps the session and audio devices running. Connection-state loss, RTCP failure, and device errors still end the session as they do now. Keep the stale-capture check and mute fencing unchanged. Confirm that cancelling `write_sample` on timeout is safe for the WebRTC sender; if it is not, restructure the write so a slow send cannot corrupt the track state.

**Blocked by:** none.

**Status:** done

- [x] A transient write timeout skips only that frame; the next fresh frame is sent when the writer recovers, and the voice session stays connected.
- [x] Peer-connection loss, RTCP reader failure, mute fencing, and device errors still end/report exactly as before.
- [x] Add a test at the voice send-loop seam (or a small extracted helper) proving a timed-out write continues rather than returning `UDP_LOST`, plus a check that stale frames are still dropped.
- [x] `cargo fmt --all -- --check`, focused voice tests, and workspace checks pass.

## Implementation notes

- `crates/client/src/voice.rs`: `write_with_timeout` classifies a media write as written, timed out, or failed. `handle_write_outcome` counts/logs timed-out frames (first and every 50th) and continues; failed writes still end with `UDP_LOST`. `capture_is_fresh` keeps the mute and `MAX_CAPTURE_AGE` admission gate testable.
- Verified `TrackLocalStaticSample::write_sample` is safe to cancel on timeout: it holds only Tokio locks, advances packetizer/sequencer state before the await, and releases the mutex guard when the future drops.

## Verification

- Independent review asked for a stale-frame regression test and timeout-aware logging; both were added.
- `cargo fmt --all -- --check` clean.
- `cargo test --locked -p voice-client --bin voice-client voice::tests`: 3 passed, 340 filtered out.
- `cargo check --workspace --all-targets --locked` clean.
