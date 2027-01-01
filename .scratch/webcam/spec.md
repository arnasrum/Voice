# Webcam video in voice channels

**Status:** v0 implemented (2027-01-01); native camera hardware/permission
verification on macOS/Windows/Linux and native Linux portal runtime remain open.

## Outcome

A member in a voice session can publish their camera to the channel with
explicit opt-in and a local preview; other members can watch a member's camera
(1:1 or pinned/spotlight in a call). Camera video stops on leave, revocation,
device loss, or capture failure and never resumes automatically. The server
remains a payload-only relay: no capture, decode, transcode, composite,
recording, GPU requirement, or frame-content access.

## Scope (v0)

- One camera per member, N cameras per voice channel, per-viewer explicit watch
  (1:1 may surface the other member's camera by default with a visible setting).
- OS-native capture on macOS (AVFoundation), Windows (Media Foundation), and
  Linux (V4L2 plus XDG camera portal through PipeWire). Permission denial or
  cancellation fails clearly; no silent fallback to another device or capture
  method.
- Reuse VP8 software encoding and the existing RTP/RTCP relay patterns:
  camera-mode settings (no screen-content tuning), 30 fps, keyframe on start and
  PLI/FIR, bounded ingress and per-viewer queues, coalesced PLI, per-viewer
  pause under severe loss. Default small-pane preset 640×360 at ~500 kbps;
  optional 720p at ~1.5–2.5 Mbps; scale down, never upscale.
- Viewer shows a single camera/spotlight pane (`libvpx` decoder or existing
  single-video path); no grid in v0; a preview surface for the publisher.
- A/V sync between camera video and voice audio (shared ticket with screen
  share [11](../screen-share/issues/11-audio-video-sync.md)).
- Concurrent screen share and camera composite from one member only after
  measurement shows audio stays healthy and uplink/egress stay bounded.

## Non-goals for v0

- Grid/thumbnail wall, multi-layer simulcast/SVC, hardware H.264/HEVC/AV1,
  in-app background effects/framing, manual camera controls, camera recording,
  server-side transcoding/composition, and camera audio tracks.
- Do not reuse the screen-share singleton (one active share per channel) or its
  static-frame keepalive/source-existence semantics for cameras.

## Budget

Every viewer of every camera costs the server one forwarded stream: N people
watching all cameras is N×(N−1) streams. At 8 people, 0.5 Mbps grid quality is
about 28 Mbps server egress (about 140 Mbps at 2.5 Mbps). Keep v0 opt-in and
spotlight/small-pane; measure before claiming group support.

## Tickets

1. [Per-member camera signaling and relay](issues/01-camera-signaling-relay.md)
2. [macOS camera capture](issues/02-camera-capture-macos.md)
3. [Windows camera capture](issues/03-camera-capture-windows.md)
4. [Linux camera capture](issues/04-camera-capture-linux.md)
5. [Camera encoder and viewer](issues/05-camera-encoder-viewer.md)
6. [Camera audio-video sync](issues/06-camera-av-sync.md)
7. [Camera release verification](issues/07-camera-release-verification.md)

## Implementation (2027-01-01)

- Protocol: optional `Join.camera` capability, `StartCamera`/`StopCamera`/
  `WatchCamera`/`UnwatchCamera`, `CameraCapabilities`/`CameraState`/`CameraError`,
  `CameraInfo`, `CAMERA_RTP_EXTENSION`, and presence `camera`. All fields are
  additive/optional on the wire; absent capability is audio-only.
- Server: per-member `CameraShare` in the room (`room/camera.rs`), separate
  camera publish/watch video transceivers in `media/screen.rs` (reusing the
  stream relay, VE reorder/NACK, PLI, viewer pause, and E2EE bypass), and
  camera/screen exclusivity for one member. Presence and room tests cover
  per-member cameras, watching, and screen conflict.
- Client: `camera.rs` signaling/view model, `camera/publish.rs` (VP8 camera mode,
  no screen tuning, 30 fps, 360p 500 kbps / 720p 1.8 Mbps, 2 s max keyframe
  interval, PLI/FIR, receiver-report congestion control, preview, E2EE frames),
  `camera/media.rs` (VP8 depacketize/reorder/NACK/PLI/decode, A/V sync via
  `MediaSync`), UI start/stop + quality toggle + watch buttons and preview/view
  pane in the voice bar.
- Capture: `camera_capture.rs` via nokhwa (`AVFoundation` on macOS, Media
  Foundation on Windows) and direct V4L2 on Linux; Linux additionally uses the
  XDG camera portal (`org.freedesktop.portal.Camera` + PipeWire) when available
  (`camera_capture/linux.rs`), with explicit `portal` vs numeric V4L2 device
  selection and no silent fallback. macOS requests camera authorization and has
  `NSCameraUsageDescription` + the camera entitlement in `scripts/package-macos`;
  640×360 or 1280×720 presets, BGRA scaling, bounded frame queue, explicit
  device identity, and actionable permission/denial errors.
- Sync: camera video is scheduled against the publisher's voice audio through
  the shared RTCP Sender-Report clock in `voice/sync.rs`.
- Tests run: full client suite (464 passed, 4 ignored), full server suite (122
  passed, 1 ignored), including camera room/signaling and SDP offer tests.

### Known limits

- Linux compiles for aarch64 with the XDG camera portal/PipeWire path
  (`cargo check -p voice-client --offline --locked --all-targets` in
  `rust:bookworm`/rustc 1.100.1); the Windows cfg path cross-checked with
  `cargo check --all-targets --target x86_64-pc-windows-gnu`; macOS arm64 full
  client builds. No runtime camera capture was verified: macOS device
  enumeration returned `MacBook Pro Camera` and `Arnas’s iPhone Camera` but
  process camera authorization was `NotDetermined`; Windows/Linux native
  runtime, real portal prompts/denial/hot-plug, and physical frame quality
  remain unverified.
- Camera hardware permission/hot-plug behavior, physical frame quality, and
  two-client live camera publish/watch remain unverified.
- v0 shows preview when publishing and watches one camera at a time.

## Research

State-of-the-art survey and sources: [webcam research](../streaming-research/webcam.md).
