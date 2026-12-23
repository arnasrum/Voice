# 03: Verify the UI design pass

**What to build:** Verify the refreshed desktop UI in real rendered surfaces
and record outcomes and limitations. See the [design pass spec](../spec.md).

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [Desktop UI design pass](../spec.md).

- [x] Run the formatted/checked workspace and full client tests after the final design edits; record commands and results.
- [x] Capture and inspect real GPUI screenshots for the main chat/channel view and the DM view, plus a compact-width window (<=760 px). Confirm readable hierarchy, selected/hover styling, composer buttons, message actions, quotes, cards, notices and call bar. If OS window resizing is blocked by the desktop tiling environment, record the actual width used and verify wide layout with rendered bounds/tests instead.
- [x] Verify a light or custom server theme renders readable text, borders, selected rows, buttons and status colors (using the server theme path or the rendered/token tests where a live theme switch is impractical).
- [x] Exercise at least one edit composer and delete confirmation in the refreshed styling and verify no control ids/labels or behavior regressed.
- [x] Record exact commands/tests, screenshots/observations, platforms and limits in this ticket; leave an item unchecked with the blocking reason if it cannot be exercised.

## Verification (2026-12-23)

Platform: Apple Silicon macOS (arm64), GPUI desktop client against the local dev stack at `https://localhost:8443`. The omniwm tiling environment caps the live window at 732×917 logical px, below the 760 px breakpoint, so the live captures exercised the compact shell; wide-layout markup is covered by the 1100 px rendered test.

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets` — clean, 0 warnings.
- `env -u DATABASE_URL cargo test --locked --workspace` — **113 client tests + 50 server tests passed**. (`DATABASE_URL` in the shell points to a stale closed port 55438; unsetting it skips the optional DB-gated server test as designed.)
- New rendered tests: `rendered_wide_composer_controls_share_height` (1100×750, asserts wide sidebar + member sidebar present, compact controls absent, composer controls all 32 px high and aligned) and `rendered_compact_shell_chips_and_composer_controls_share_height` (700×750, asserts compact navigation, hidden sidebars, equal composer heights). Both passed in the suite.
- Live screenshots captured and inspected: `/tmp/ui-design-main.png` (General channel: chips, unread marker, message hierarchy/actions, disabled Send state, idle voice bar) and `/tmp/ui-design-dm.png` (DM list, filter chips, New button, empty DM pane, idle voice bar), using the dev profile with `HOME` pointed at a fresh directory so plaintext fallback avoids the macOS keychain prompt after the binary rebuild.
- Theme safety: `design_tokens_keep_contrast_across_themes` verifies default, light and saturated palettes for text on all surface roles, semantic roles on every chrome background, 3:1 borders and ordered shades; `accepted_mid_luminance_theme_keeps_semantic_roles_readable` covers the mid-luminance accepted theme path. No live server-theme switch screenshot was taken.
- Edit composer and delete confirmation were exercised by the rendered `message_action_tests` suite (including `rendered_edit_and_delete_handle_confirmation_rejection_and_acceptance`, `rendered_direct_edit_and_delete_handle_errors_attachments_and_quotes`, and the keyboard Tab/Enter flow) with no control id/label regressions. Live OS-click capture of those overlays was not automated because macOS Accessibility input is unavailable.
- Limits: live hover, active-call bar, reply-quote/preview/media cards inside the live app window, and a live light/custom theme switch were not screenshot-inspected; their styling and preserved ids/controls are covered by the rendered GPUI tests and token contrast tests above.
