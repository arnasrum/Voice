# GPUI migration

Status: ready-for-agent

Replace the desktop client's egui UI with [GPUI](https://github.com/zed-industries/zed)
(the framework behind the Zed editor) for a designed, GPU-rendered,
cross-platform look. The protocol, server, audio engine, and worker logic
are unchanged — only the presentation layer is rewritten.

Chosen over Iced (pre-1.0 API churn, plainer widgets) and Slint/Tauri
(new markup language / second frontend stack) for best-in-class native
Rust looks. The known cost is accepted explicitly: GPUI is pre-1.0 and
tracks Zed's development, so minor-version upgrades may require code
changes; we pin the exact version and budget for churn.

Tickets: [01](issues/01-gpui-shell-and-palette.md), [02](issues/02-chat-surface.md), [03](issues/03-voice-and-audio-settings.md), [04](issues/04-join-and-account-flows.md), [05](issues/05-remove-egui-and-verify-parity.md).

## Decisions

- **Framework:** `gpui` + `gpui_platform` crates, pinned exact version.
  GPUI now lives in its own repo (`zed-industries/gpui`); the spike ran
  against its git `main` via path deps and compiled with zero API changes
  from the published-0.3-targeted code. Ticket 01 verifies whether the
  published crates.io 0.3.x suffices; otherwise pin a git revision.
  No markup language, no webview.
- **Text system feature (required):** `gpui_platform` must be built with
  the `font-kit` feature on macOS — without it the text system is silently
  empty (window renders, layout runs, zero glyphs; upstream
  zed-industries/zed#63768). The spike hit exactly this and confirmed the
  feature fixes it. Registering fonts alone does not fix it.
- **Architecture:** GPUI entities/views replace egui immediate-mode calls.
  The existing `Worker` (tokio) command/reply channel stays the boundary:
  GPUI tasks/subscriptions drain replies and call `cx.notify()`; voice
  level/presence streams bridge the same way. Audio capture/playback
  threads are untouched.
- **Palette parity:** the ticket-02 `Palette` system (default redesign,
  derived shades, <3:1 text-contrast discard, rail always default) is
  ported with the same unit tests; server themes must look identical in
  behavior across the migration.
- **Behavior parity:** every current surface is in scope — join/sign-in/
  upgrade forms, server rail, channel sidebar, chat conversation and
  composer, voice roster and bar, settings (audio + account/admin),
  loading/error/offline states, and wide/narrow responsive layouts.
- **Text input:** a purpose-built single-line GPUI text-input entity
  (selection, IME basics, keyboard shortcuts at parity with the egui
  fields). No rich-text editor is built; composer behavior matches today.
- **Build prerequisite (macOS):** GPUI's Apple platform compiles Metal
  shaders at build time and requires the Metal Toolchain component
  (`xcodebuild -downloadComponent MetalToolchain`) on top of Xcode;
  documented in local-development docs. Linux/Windows use their platform
  crates as available.
- **Cutover:** egui/eframe dependencies and UI modules are deleted only
  in the final ticket, after parity verification; until then both UIs
  coexist behind the same worker. Server-appearance ticket 03
  (thumbnails) lands on GPUI after this migration.

## Out of scope

- Any protocol/server/audio behavior change.
- New features during the migration (DMs, per-user volume, thumbnails
  land after, on GPUI).
- Windows/Linux visual verification beyond what CI/dev machines here can
  run; macOS is the verified platform for this slice.
