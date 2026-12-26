# 01: Define the Opus voice profile and recover loss with FEC

See the [spec](../spec.md).

**What to build:** Give microphone capture an explicit Opus profile instead of library defaults, and make playback use Opus in-band FEC when a single frame is missing. Configure the microphone encoder for 48 kHz mono `Application::Voip`, 32 kbps, VBR enabled, complexity 6, signal `Voice`, in-band FEC enabled, and a 10% expected packet-loss hint. Keep 20 ms frames. In `audio/playback.rs`, when expected sequence `N` is missing and the earliest queued packet is `N+1`, decode frame `N` with `decode_float(&next_payload, pcm, true)` without consuming the queued packet; consume `N+1` normally on the following step. For larger gaps, keep the existing empty-payload PLC path. Do not change screen-share audio encoding in this ticket.

**Blocked by:** none.

**Status:** done

- [x] The microphone encoder uses the explicit profile above; the existing 48 kHz mono 20 ms framing and SDP capability stay unchanged.
- [x] A one-frame sequence gap is concealed using FEC from the immediately following packet when present, producing one 960-sample frame without dropping or duplicating the following packet.
- [x] Multi-frame gaps, packets with an unexpected sample count, and packets without usable FEC still fall back to PLC and resynchronize at the next packet.
- [x] Tests cover the encoder profile values, single-frame FEC recovery (including that output is non-silent and the next real frame is not lost), longer-gap PLC resync, and existing per-member mixing/gain tests.
- [x] `cargo fmt --all -- --check`, focused client audio tests, and workspace checks pass.

## Implementation notes

- `crates/client/src/audio.rs`: `voice_encoder()` creates the 48 kHz mono `Application::Voip` encoder and sets 32 kbps, VBR, complexity 6, `Signal::Voice`, in-band FEC, and a 10% packet-loss hint; `Capture::open` uses it.
- `crates/client/src/audio/playback.rs`: `frame_payload()` validates the 960-sample frame shape; `Source::decode` decodes a one-frame gap from the following packet with `decode_float(..., true)` without consuming that packet, while larger gaps use empty-payload PLC until the gap closes to one frame.

## Verification

- Independent spec and quality review found two test-assertion gaps (application profile and non-silent FEC recovery); both assertions were added.
- `cargo fmt --all -- --check` clean.
- `cargo test --locked -p voice-client --bin voice-client audio::`: 25 passed, 307 filtered out.
- `cargo check --workspace --all-targets --locked` clean.
