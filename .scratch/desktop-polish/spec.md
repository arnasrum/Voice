# Desktop polish follow-up

Status: ready-for-agent

Design follow-up after the 0.7 release work. The desktop client is functional,
but recent UI feedback found several remaining rough edges: text-heavy voice
controls, keyboard behavior gaps in forms and text fields, and an unfinished
join/account flow. Fix these before moving on to new feature work.

Tickets: [01](issues/01-voice-bar-icon-controls.md),
[02](issues/02-form-tab-traversal.md),
[03](issues/03-text-editing-shortcuts.md),
[04](issues/04-join-form-redesign.md),
[05](issues/05-rail-logo-and-dm-entry.md),
[06](issues/06-voice-shortcuts.md),
[07](issues/07-separate-server-settings.md),
[08](issues/08-voice-bar-layout.md),
[09](issues/09-settings-toggle-and-hover-states.md),
[10](issues/10-device-rejoin-warning.md).

## Decisions

- **Voice controls are icons.** The active call bar's mute/unmute, deafen/
  undeafen, leave, microphone-device and speaker-device controls use compact
  icon buttons instead of visible button text. Keep clear active/disabled/
  danger styling, tooltips and accessible labels; device picker contents stay
  readable text.
- **Forms are keyboard-complete.** Tab and Shift+Tab move through visible
  fields and actions in a logical order on macOS and Linux. Enter submits where
  expected, disabled controls are skipped, and modal/form focus stays inside the
  active surface. This includes join/sign-in/reset, upgrade, display-name and
  admin/settings forms.
- **Text editing matches desktop expectations.** The shared custom text input
  supports standard macOS and Linux editing shortcuts rather than only single
  character movement and deletion: word jumps, word/line deletion and selection
  variants, with predictable behavior in both the composer and form fields.
- **Join and account forms get the same design quality as the rest of the app.**
  Replace the bare stacked join/sign-in/reset pane with a modern credential
  experience: centered bounded card, cohesive segmented mode switcher, compact
  well-grouped fields with subtle surfaces/focus treatment, clear primary
  submit action and readable error/loading states. This is a structural
  redesign, not only border/spacing tweaks; preserve all existing behavior and
  control ids.
- **One rail rhythm and logo-as-DM entry.** The brand mark matches server tile
  dimensions, and clicking the logo opens Direct Messages; the separate DM
  tile is removed so the rail has a cleaner, uniform column.
- **Voice shortcuts are user-configurable.** Toggle mute, toggle deafen and
  push-to-talk have editable keyboard bindings with a capture UI, conflict
  handling, defaults and profile persistence, using the macOS/Linux modifier
  conventions.
- **App settings and server administration are separate surfaces.** Shared
  Settings only contains app-wide tabs; server-scoped admin panels (release,
  membership, appearance, attachments, emotes, channels) live in a dedicated
  selected-server settings surface with clear server context and entry.
- **Voice bar stays in the content column.** An active call bar does not span
  the server rail/sidebars or push them up; navigation columns keep full height
  in wide layouts while compact layout stays usable.
- **Toggle feedback is bounded and hovers are visible.** Settings toggles use a
  deliberate row/switch focus treatment instead of a stretched white focus bar,
  and clickable controls across the app provide restrained palette-based hover
  feedback.
- **Device changes during a call warn clearly.** Changing microphone/speaker
  while joined tells the user the saved selection takes effect only after
  leaving and rejoining, rather than implying the live call changed.
- **No new backend or product scope.** These tickets are interaction and visual
  polish only; no protocol/API changes or new account features.

## Out of scope

- Screen sharing, new settings categories, new auth providers or server/API
  behavior changes.
- Replacing the GPUI stack or introducing a large icon/UI dependency. Reuse
  the existing SVG asset approach and `Palette` tokens.
- Broad redesign of the chat timeline or navigation; only the surfaces named
  in the tickets.

## Verification (2026-12-24)

- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets --offline` — passed with no warnings.
- `cargo test -p voice-client --offline` — 263 tests passed (including icon-only
  call-bar bounds, voice shortcut capture/conflict/action dispatch, legacy PTT
  migration, join form card layout and Tab order, rail logo sizing/DM entry,
  server settings separation, device-change rejoin warning, toggle row layout,
  and cross-platform text editing shortcuts).
- Unused `Ed25519KeyPair` import warning removed by moving it to the test
  module.
- Live macOS GUI screenshots/hover inspection were not rerun in this pass;
  rendered GPUI tests cover control presence, bounds, focus order and state
  transitions. Linux runtime verification remains deferred.
