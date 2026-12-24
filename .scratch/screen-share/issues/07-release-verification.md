# 07 — Verify screen sharing in packaged releases

Status: ready-for-agent
Blocked by: 05, 06
Spec: [Screen sharing](../spec.md)

- [ ] Native cross-platform share/watch on macOS, Windows and Linux; include Wayland and X11 results.
- [ ] Verify old client/new server and new client/old server, capture permissions, interrupted watches, and release updates on the packaged clients.
- [ ] Measure client CPU, server CPU/egress on a GPU-less host, and audio behavior with slow and multiple viewers. Record size, framerate, bitrate and viewer count alongside results.
- [ ] Publish supported combinations, dependency/license notices, expected bandwidth, and user instructions only after native checks pass.
