# 03 — Decode and watch a share in the desktop client

Status: resolved
Blocked by: 02
Spec: [Screen sharing](../spec.md)

Add a maintained VP8 decoder to the client. Present the active sharer's name, opt-in Watch, a video pane, and Stop watching. Select the decoder and verify package/license implications for macOS, Windows, and Linux before changing release builds.

- [x] No decoding or download before watch; unsupported connections stay audio-only.
- [x] Display the current frame at its aspect ratio; preserve controls at compact widths and restore keyboard focus when closing.
- [x] End/unwatch/leave drops the last frame and releases decode work. Packet loss and corrupt inputs do not stop voice or accumulate queued frames.
- [x] Fixture-to-frame test and rendered watch/error/stop coverage; verify a native viewer against the test publisher.

## Answer

Reused the already-shipped libmpv and its FFmpeg VP8 decoder, so macOS, Windows, and Linux need no new native library or packaging change. A viewer stays audio-only until the server confirms watch capability and the user chooses Watch. Video runs in its own pipeline (bounded RTP depacketizer, coalesced keyframe retransmission while decoding is blocked, bounded frame input and one decoded frame at a time) and never ends healthy voice audio.

The call strip shows the sharer's name and Watch, and the main pane switches to the video while viewing, with Stop watching and Escape. Focus moves from Watch to Stop watching and returns to Watch when stopping; remote end, errors, leaving voice, membership loss, and window-close release the decoder and frame texture. Video frames from a superseded share or session generation are ignored.

Manual end-to-end fixture: `native_desktop_watches_vp8_pattern` (server) publishes VP8 color bars; `client_decodes_published_vp8_bars` (client) signs up with the printed invite, finds the labeled voice room, watches, and asserts the decoded 320×180 color-bar frame. Requires an HTTPS `localhost` origin trusted by the client process (`SSL_CERT_FILE`).

Verification:
- `cargo fmt --all -- --check` — passed.
- `cargo check --workspace --all-targets --offline` — passed.
- `cargo test -p voice-client --offline` — 277 passed, 1 ignored (manual fixture).
- `DATABASE_URL=... cargo test -p voice-server --offline http::voice::` — 14 passed, 1 ignored (manual fixture).
- Full server suite on a fresh database: 85 passed, 1 ignored with `--test-threads=1`; two tests (`live_text_delivery_sends_selected_message_and_unselected_activity`, `attachment_quota_counts_pending_and_concurrent_uploads_and_frees_on_retention`) fail only when run in parallel against the shared test database, which predates this ticket.
- End-to-end: real server + TLS proxy + VP8 bars publisher + real client voice session decoded and asserted color bars; the publisher fixture saw the viewer's keyframe request and passed.

Not verified: a manually clicked native GUI window (mouse/keyboard injection is unavailable in this environment), Windows/Linux runtime, and publishing (tickets 04–06).
