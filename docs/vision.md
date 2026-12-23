# Product vision

Build a fully self-hostable alternative to TeamSpeak and Discord in Rust. Start with separate text and voice channels inside servers. People should be able to host a server for their own group and join multiple independently hosted servers from one client.

## Who it's for

Start with friends who want a place to chat between games and talk while playing. A gaming group can host its own server without asking everyone to leave the other servers they already use.

## What should be better

- **Run it yourself.** A group can host and use its own server without depending on a service operated by the project.
- **Use one client for many servers.** Joining a new server doesn't mean leaving the others or switching to a separate client.
- **Use text and voice independently.** Write in a text channel without joining it. Talk in a voice channel while reading or writing in other text channels, including on another server.

## What success looks like

A friend hosts a server and invites the group. They join it from the same client they already use for other servers, use text chat to organize a game, then join voice chat to talk while playing. None of that requires a project-operated account or service.

## Better voice and a better desktop layout — 0.2

Build the desktop layout alongside voice room presence and audio setup. Use a compact server rail, a sidebar that separates text and voice channels, and a main chat pane. Keep the active call pinned outside the selected server's chat pane so its server, channel, mute, and leave controls stay visible when the member switches servers. See the [0.2 release spec](../.scratch/desktop-voice/spec.md).

- **Make chat easier to read.** Give messages, timestamps, and authors a clear hierarchy. Keep the channel title and composer visible while reading history. Show pending, failed, and unconfirmed sends directly beside the message.
- **Make voice easier to find and use.** Show who's in each room before joining. Use distinct states for joining, listening muted, speaking, and disconnected. Put device selection, a microphone test, and optional noise suppression in one audio settings screen. Let members compare suppression off and on without transmitting audio.
- **Make the interface feel consistent.** Use a restrained visual style with readable type, consistent spacing, and clear selected, offline, and keyboard-focus states. Don't rely on color alone. Collapse navigation on narrow windows without hiding the active call.
- **Validate the layout first.** Prototype the server and channel navigation, chat, and call controls. Then test those flows with both keyboard and mouse on Apple Silicon macOS and x86-64 Linux before building later features on top.

## Later releases

- **0.3 — Better text and media:** Put unread markers and mentions in the channel sidebar, and show replies in context. Add inline image attachments, link preview cards, and audio and video uploads with on-demand playback. Ship conversation improvements, media attachments, and link previews as separate slices.
  - Uploads belong to the addressed text channel and are available only to members with access to that channel. Hosts can set upload and storage limits. Attachments follow message retention; audio and video never autoplay.
  - Link previews show the destination domain and page title when available. Opening a chat must not automatically contact external sites from a reader's client. A link remains usable when no preview is available.
  - See the [Better text and media spec](../.scratch/better-text-and-media/spec.md).
- **0.4 — Server accounts and host controls:** Use the same desktop layout for [sign-in, invite signup, password reset, and host tools](../.scratch/server-accounts/spec.md). Keep the target server visible on all account screens.
- **0.5 — Server appearance:** Let a host give a server its own look. The server serves a thumbnail and a theme; the client applies that server's theme only while it is selected and falls back to the default theme otherwise. Each member can also set a thumbnail for their membership on that server.
  - A server thumbnail identifies the server in the rail and sidebar; a member thumbnail appears beside their messages and in voice rosters. Without a thumbnail, a generated placeholder stands in — an initial on a stable color derived from the membership, so every member is visually distinct before anyone sets one.
  - A member thumbnail belongs to that membership on that server and is visible only to that server's members, like everything else on a self-hosted server.
  - Themes never get to hide state: selected, offline, and keyboard-focus indicators stay legible and never depend on color alone, whatever palette a server serves.
- **0.6 — First release polish:** Ship the first-release UI/UX polish before launch. Give conversations a familiar reading rhythm (grouped messages, local timestamps, day separators, unread divider, jump-to-present), hover and keyboard message actions, a quick switcher and shortcut set, multiline composer with autocomplete, persisted drafts and upload feedback, server-synced read markers, typing indicators, desktop notifications with per-server/channel levels, grouped Settings with admin channel management, a polished voice panel, and consistent accessibility and edge states. See the [first release polish spec](../.scratch/first-release-polish/spec.md).
- **0.7 — Release updates:** Publish versioned server containers and signed macOS client builds from tagged releases, expose version, health and protocol compatibility, add a backup-first server updater with rollback and opt-in auto-update, ship Sparkle-based client updates, and show server update availability to admins. See the [release updates spec](../.scratch/release-updates/spec.md).
- **Later — Screen sharing:** Let a participant share a screen or window with their current voice channel.
