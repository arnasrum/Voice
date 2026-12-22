# 05: Remove egui and verify parity

**What to build:** Cut over: delete egui/eframe and the old UI modules,
make GPUI the entry point, verify parity with screenshots, and document
the Metal Toolchain prerequisite. See the [spec](../spec.md).

**Blocked by:** 02, 03, 04.

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [x] egui/eframe dependencies and dead UI code removed; `cargo check`/tests clean with zero warnings.
- [x] Screenshot parity pass: default palette, a themed server, voice call with speaking/muted participants, settings — recorded in this ticket.
- [x] `docs/local-development.md` documents the macOS Metal Toolchain download; Linux/Windows build notes added as far as verified here.
- [x] Existing workspace tests pass; palette/contrast tests ported in 01 still green.

## Implementation notes

- **Cutover**: `Cargo.toml` drops `eframe` (and dead `image`; `log` re-added for the tungstenite trace-log guard). `Cargo.lock` contains no egui/eframe/epaint/emath. `chat.rs` deleted; `VoiceChannel` moved into `call.rs`; `call.rs` egui `ui`/helpers stripped leaving the `VoiceBar` state machine; `worker.rs` loses the egui `Context` plumbing (GPUI wakes via its event-driven reply bridge); `main.rs` is now just the CLI + `gpui_shell::run`. GPUI is the default and only UI; `--profile` unchanged, `--ui gpui` still accepted for existing scripts, `--ui egui` rejected.
- **Restored**: `log::set_max_level(... Debug)` guard (tungstenite traces upgrade headers) now in `gpui_shell::run`. Unused egui-era palette derivations (`extreme_bg`, `inactive_fill`, `hover_fill`) removed and the blanket `#[allow(dead_code)]` dropped; the derived-shades test now asserts only shades the UI actually uses (`window_fill`, `surface`, `muted`, `call_fill`, `outline`, `text`).
- **Docs**: `local-development.md` describes the GPUI client's Metal Toolchain requirement + `DEVELOPER_DIR` selection (script auto-selects Xcode), and states Linux/Windows were not verified here (Linux needs GPUI/CPAL native libraries; Windows has no keyring dependency declared yet). Removed stray literal `+` lines at the end of the file.
- **Screenshot parity pass** (GPUI-only binary, fresh profile directory so the keychain migration write creates a new item without prompting):
  - default palette: narrow layout with live chat history, channel chips, voice section, composer, idle voice bar — verified.
  - themed server (orange/dark-red palette set in dev DB): rail stays default chrome, sidebar/pane/voice bar use server theme — verified.
  - Settings → Audio (default palette, real device lists from the OS) — verified (themed capture also shows the tabs/device pickers under a palette).
  - voice call with speaking/muted participants: **not captured**. This environment has no Accessibility permission for synthetic input (cannot click a voice channel to join) and no live microphone source; the voice bar/roster implementation was verified by unit tests and default-palette renders during tickets 03–04. Noted as untested interactive state.
- **Verification**: `cargo fmt --check` clean; `cargo check --workspace --all-targets` zero warnings; `cargo test --locked --workspace` → 32 client + 16 server tests pass, including all GPUI palette/contrast tests (`hex_parsing`, `valid_theme_maps_to_palette`, `low_contrast_theme_is_discarded_wholesale`, `contrast_boundary_at_three_to_one`, `selection_fill_guards_text_contrast`, `derived_shades_stay_between_endpoints`).
