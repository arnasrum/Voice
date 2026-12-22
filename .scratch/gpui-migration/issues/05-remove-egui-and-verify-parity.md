# 05: Remove egui and verify parity

**What to build:** Cut over: delete egui/eframe and the old UI modules,
make GPUI the entry point, verify parity with screenshots, and document
the Metal Toolchain prerequisite. See the [spec](../spec.md).

**Blocked by:** 02, 03, 04.

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [ ] egui/eframe dependencies and dead UI code removed; `cargo check`/tests clean with zero warnings.
- [ ] Screenshot parity pass: default palette, a themed server, voice call with speaking/muted participants, settings — recorded in this ticket.
- [ ] `docs/local-development.md` documents the macOS Metal Toolchain download; Linux/Windows build notes added as far as verified here.
- [ ] Existing workspace tests pass; palette/contrast tests ported in 01 still green.
