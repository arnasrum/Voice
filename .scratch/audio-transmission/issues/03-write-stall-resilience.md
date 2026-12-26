# 03: Keep the voice session alive through short write stalls

See the [spec](../spec.md).

**What to build:** A single 100 ms `write_sample` timeout (`AUDIO_WRITE_TIMEOUT` in `crates/client/src/voice.rs`) currently returns `UDP_LOST` and ends the whole voice session. Change the send loop so a transient write timeout drops that captured frame, counts the miss, and keeps the session and audio devices running. Connection-state loss, RTCP failure, and device errors still end the session as they do now. Keep the stale-capture check and mute fencing unchanged. Confirm that cancelling `write_sample` on timeout is safe for the WebRTC sender; if it is not, restructure the write so a slow send cannot corrupt the track state.

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] A transient write timeout skips only that frame; the next fresh frame is sent when the writer recovers, and the voice session stays connected.
- [ ] Peer-connection loss, RTCP reader failure, mute fencing, and device errors still end/report exactly as before.
- [ ] Add a test at the voice send-loop seam (or a small extracted helper) proving a timed-out write continues rather than returning `UDP_LOST`, plus a check that stale frames are still dropped.
- [ ] `cargo fmt --all -- --check`, focused voice tests, and workspace checks pass.
