# First release polish

Status: ready-for-agent

Release: 0.6 — First release polish

The desktop client has the first-release feature set (text, voice, direct
messages, server accounts, appearance, emotes). Before calling it a first
release, polish the day-to-day UI/UX against what people already know from
Slack and Discord, without copying features that do not fit a self-hosted,
multi-server client.

Prerequisite: finish the open emote verification ticket
(`.scratch/emotes/issues/03-verify-emotes.md`) and its follow-ups first.

Tickets: [01](issues/01-server-synced-read-markers.md),
[02](issues/02-reading-polish.md),
[03](issues/03-message-interaction-polish.md),
[04](issues/04-typing-indicators.md),
[05](issues/05-notification-preferences.md),
[06](issues/06-settings-information-architecture.md),
[07](issues/07-admin-channel-management.md),
[08](issues/08-multiline-composer.md),
[09](issues/09-composer-autocomplete-and-drafts.md),
[10](issues/10-composer-attachments-polish.md),
[11](issues/11-navigation-and-keyboard.md),
[12](issues/12-voice-panel-polish.md),
[13](issues/13-accessibility-and-edge-states.md).

## Current gaps (verified in code)

- **Reading:** every message repeats its author and full UTC timestamp
  (`format_timestamp`, `crates/client/src/gpui_shell.rs:1002`); no message
  grouping, no date separators, no in-conversation "new messages" divider, and
  no jump-to-present control. Unread markers exist only in the sidebar/DM list
  and live in local files (`channel-reads.json`, `dm-reads.json`) rather than
  on the server account.
- **Interaction discoverability:** Edit/Delete/Copy live only in a right-click
  menu (`message_actions.rs`); Reply is an always-visible header control.
  There is no hover/focus action bar and no keyboard route to the menu.
- **Navigation:** no keyboard shortcuts, no quick switcher, no mark read/unread
  control; no shortcut reference in Settings. Search is absent.
- **Composer:** Enter sends and the input is one line (`gpui_shell.rs:357`);
  mention and emote pickers are button-triggered only; drafts are in-memory
  (`gpui_shell.rs:1607`) and lost on restart; uploads have no drag-and-drop,
  cancel, or retry.
- **Notifications and transient state:** no desktop notifications, no typing
  indicators, no per-server/channel mute levels, no window/dock unread badge.
- **Settings:** one Settings page with Audio and Account tabs
  (`gpui_shell.rs:11127`); admin tools (membership, server appearance,
  attachment limits, custom emotes) are all stacked under Account. Channels
  are managed only by the host CLI.
- **Voice:** pinned call bar with mute/leave and per-user volume exists; no
  deafen, push-to-talk, device quick switch, or connection-quality surface.
- **States and accessibility:** loading, empty, offline, reconnecting and
  error states are inconsistent; focus and keyboard behavior is uneven outside
  the composer and context menu.

## Decisions

- **Protocol changes are in scope.** Server-synced read markers with unread and
  mention counts, ephemeral typing indicators, and admin channel management
  are first-release work. They add protocol/store/API surface only where a
  slice requires it.
- **Search is deferred.** Server-side message search is agreed in direction
  but ships in a follow-up spec. The quick switcher finds servers, channels and
  direct conversations, not message text.
- **Multiline composer is approved.** The composer accepts Shift+Enter for a
  newline while Enter still sends, and must visibly grow and scroll like a
  multiline field instead of hiding line breaks in a one-line box.
- **Admin channel management moves into the client.** Admins create, rename,
  archive and restore text and voice channels from Settings; host CLI commands
  remain available. Server authorization and validation match the CLI rules.
- **macOS is the verification target.** Live GUI checks and platform
  notifications are verified on Apple Silicon macOS. Linux hardware verification
  is deferred and recorded as a limit; cross-platform code stays portable.
- **Match familiar patterns, keep the self-hosted shape.** Borrow Slack/Discord
  reading rhythm (grouping, day dividers, unread divider, hover actions),
  navigation (quick switcher, unread cycling), notifications and voice-bar
  behavior; do not add their network/bot/marketplace model, reactions, threads,
  pins or status text in this pass.
- **No hidden behavior changes.** Keep existing ids, labels, focus order, send
  limits, voice presence scoping and the four-color server theme contract
  unless a ticket explicitly changes them. Notification preferences and drafts
  persist per profile; read markers move to the server account and stay
  consistent across that membership's installations.

## Out of scope

- Server-side message search (follow-up), reactions, threads, pins, saved
  items, bots, webhooks, rich presence/status text, sound packs, animated
  emotes, screen sharing, video calls, mobile clients.
- Replacing GPUI, adding a general design framework, or changing the server
  theme contract.
