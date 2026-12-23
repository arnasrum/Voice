# Desktop UI design pass

Status: ready-for-agent

The GPUI desktop client is functionally complete, but its visual design still
reads as prototype-level: flat surfaces, weak hierarchy, crowded row actions,
plain text for state and metadata, inconsistent control sizing and spacing,
and navigation that falls apart visually in compact windows. Do a focused
visual pass before adding more UI features (for example the emote picker and
admin screens in the emotes work).

Tickets: [01](issues/01-design-tokens-and-primitives.md),
[02](issues/02-refresh-shell-and-chat.md),
[03](issues/03-verify-ui-design.md).

## Decisions

- **Tokens first.** Extend the four-color server theme's `Palette` with
  semantic roles derived from those colors: canvas, sidebar, surface/raised
  panels, input fill, hover/selected fills, hairline and strong borders,
  secondary/muted text, accent text/ink, and success/warning/danger. Keep the
  four server colors as the only theme input and preserve all existing
  contrast rules. Refresh the default dark palette while keeping its contrast
  guarantees and its existing accent identity.
- **One small UI layer.** Put shared GPUI primitives in one client module:
  buttons (primary, secondary, danger), section labels, and status notices.
  Use them in the shell, chat, direct messages and composer instead of
  retyping borders, radii and padding per call site. Do not introduce a
  general-purpose design framework or new dependency.
- **Readable hierarchy.** Chat and direct messages use a darker canvas with
  distinct surface bands for headers, composer area, cards and selected rows.
  Author names, timestamps, edited markers, reply quotes, previews and
  attachments have a clear type/contrast order. Metadata is smaller and muted;
  primary actions are filled accent; secondary actions are quiet outlined or
  ghost controls.
- **Less clutter, same behavior.** Message-row actions stay available but
  become compact ghost controls; delete confirmation remains attached to the
  message. Keep every existing element id, accessible label, click target,
  state transition and keyboard activation behavior used by tests. No new
  features, endpoints, state, or navigation steps in this pass.
- **Shell and responsive layout.** Restyle the wide server rail, channel
  sidebar, member sidebar, DM list, headers, composer, attachment/audio/video
  cards and pinned call bar. Restyle the compact layout's top bar, channel and
  voice strips as a coherent compact shell instead of stacked text blocks.
  Preserve the 760 px breakpoint and existing cut-off/compact behaviors.
- **Theme safety.** All new roles must stay legible on the default dark
  palette, a light server theme, and a saturated custom theme. State must not
  rely on color alone: selected rows keep shape/borders, speaking/muted keep
  text labels, errors keep text and not just color.

## Out of scope

- New product features, menus, routes, server/API changes, or changes to
  message send/edit/delete/preview/media behavior.
- Replacing GPUI, adding an icon font/dependency, animations, themes beyond
  the existing server theme contract, or a full component-library rewrite of
  account/settings screens (they inherit the palette tokens and shared input
  and button styling where touched).
- Reordering keyboard Tab traversal or adding new focus stops.
