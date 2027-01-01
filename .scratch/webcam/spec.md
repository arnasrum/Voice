# Webcam video in voice channels

Status: spec only — no camera path exists in the client or server today.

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

## Research

State-of-the-art survey and sources: [webcam research](../streaming-research/webcam.md).
