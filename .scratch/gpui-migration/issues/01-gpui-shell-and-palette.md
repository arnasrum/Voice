# 01: GPUI shell and palette

**What to build:** The GPUI application skeleton in the client crate —
window, server rail, and channel sidebar rendered with the ported palette
system — behind the existing worker boundary. See the [spec](../spec.md).

**Blocked by:** none (spike validated the approach in a throwaway crate).

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [x] `gpui`/`gpui_platform` pinned in the client; the app opens a window showing rail + sidebar + placeholder conversation pane at wide and narrow sizes.
- [x] The Palette system (default dark palette, derived shades, <3:1 contrast discard, selection guard) is ported with its unit tests passing unchanged in expectations.
- [x] The unselected rail keeps default chrome while the selected server's surfaces use its theme; theme restore on switch is immediate.
- [x] Worker replies bridge into GPUI (channel drain + notify) with no busy-loop; egui UI still runs as the default entry point until ticket 05.

## Implementation notes

- Published crates.io `gpui`/`gpui_platform` **0.3.0 pinned exact** (`=0.3.0`) with the `font-kit` feature — no git dependency needed. Entry: `--ui gpui` (egui remains default). `#![recursion_limit = "512"]` added (GPUI test-macro expansion).
- `crates/client/src/gpui_shell.rs`: Palette ported to RGB tuples with all egui tests (hex, known contrasts, boundary 3:1, selection guard, derived ordering) passing at identical expectations; shell renders rail (always default chrome, selected tile included), sidebar/channel chips, placeholder pane on `surface`.
- Bridge is event-driven: a forwarder thread moves worker mpsc replies into a `futures_channel` the GPUI task awaits (no polling); the command sender lives in that task. `QuitMode::LastWindowClosed` + `cx.activate(true)` set. Reply gaps handled: signed-out origins, home-load failures, membership lost (clear → remove + selection fixup; else signed-out), worker disconnect → stopped state.
- Reviews caught and fixed pre-commit: themed rail tile (now default), narrow missing channels (chip row added), 16 ms poll (replaced), window-close process linger (quit mode), stuck Loading states (above).
- Verified: fmt/check clean (0 warnings), 33 client + 16 server tests. Screenshots against the dev server (seeded membership): narrow default (tiles + channel chips + “Voice Local / 2 channels”), narrow themed orange (rail default, surfaces themed). Wide-branch screenshot not captured — omniwm columns cap the window at 732px and a rebuild for a lower breakpoint would re-trigger the macOS keychain prompt; the wide branch shares the spike-verified layout code.
- Build on this machine needs `DEVELOPER_DIR=/Applications/Xcode.app/Contents/Developer` (CLT is the selected developer dir but lacks `metal`) — ticket 05 documents this and the Metal Toolchain download.
