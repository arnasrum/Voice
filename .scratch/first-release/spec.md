# First release: self-hosted text and voice chat

Status: ready-for-agent

Source: [Product vision](../../docs/vision.md)

Design references: [Glossary](../../GLOSSARY.md), [Memberships](../../docs/adr/0001-scope-membership-to-client-installations.md), [Transports](../../docs/adr/0002-separate-text-and-voice-transports.md), [Storage](../../docs/adr/0003-use-postgresql-for-server-state.md).

## Problem Statement

A group of friends wants to organize games by text and talk while playing, without depending on a chat provider to host the group. Running their own server should not require everyone to switch clients or leave the other servers they already use.

## Solution

Ship a Rust server that a group can host and a native Rust desktop client that can join multiple independent servers. A host starts a server and issues invites. Members organize games in text channels and talk in voice channels. Sending text requires no channel join and remains possible while a member is in voice, even when the two channels are on different servers. The whole flow works without a project-operated account, directory, or relay.

## User Stories

1. As a host, I want to deploy a server from the release instructions, so that my group can run its own chat.
2. As a host, I want to share an invite for my server, so that friends know where and how to join.
3. As a host, I want the server to limit access to admitted members, so that knowing its address does not make our chats public.
4. As a member, I want to join a server using its invite, so that I can get to the group's chats without a central account.
5. As a member, I want to keep more than one server in my client, so that joining a new group does not replace an existing one.
6. As a member, I want to see which server I'm using, so that I don't send a message to the wrong group.
7. As a member, I want to see who sent a text message, so that I can follow the conversation.
8. As a member, I want new text messages to appear without refreshing, so that we can plan a game in real time.
9. As a returning member, I want recent messages to be available after reopening the client, so that I can catch up.
10. As a sender, I want to distinguish a rejected or unconfirmed send from an accepted message, so that I know when I may need to retry.
11. As a member, I want to join and leave a voice channel explicitly, so that I'm not broadcasting just because I opened a server.
12. As a voice participant, I want to hear the other participants and mute my microphone while staying in the channel, so that I can keep listening without transmitting.
13. As a member, I want to see when a server is unavailable and still use the others, so that one group's outage doesn't disconnect me from everyone.
14. As a host, I want to revoke unused invites and remove memberships, so that I can retain control of access after issuing invites.
15. As a host, I want to create, rename, archive, and restore channels, so that I can organize the server without erasing its history.
16. As a member, I want to send text in any active text channel while in voice, so that I can type without interrupting the call.
17. As a sender, I want to retry an unconfirmed send without duplicates, so that a connection drop doesn't cause me to post twice.

## Implementation Decisions

- **Client:** a shared native Rust desktop UI. Release targets are Apple Silicon macOS and x86-64 Linux. Keep the client portable; select the toolkit after it works on both targets.
- **Deployment:** document Docker Compose on a Linux VPS. The host supplies a public hostname, DNS, reachable HTTPS and UDP media endpoints, and a PostgreSQL connection string. The Compose setup obtains and renews a publicly trusted TLS certificate. Clients verify the hostname normally; no bare-IP joins or private certificates in v1.
- **Storage:** PostgreSQL is the sole datastore for persistent server state and message history. Document how to back it up. No automatic message deletion by default; the host can opt into a retention window. New members can read retained history from before they joined.
- **Membership:** admission is scoped to one client installation and one server. The client remembers joined servers and their credentials. A new installation needs a new invite and gets a new membership. Display names are unique among active memberships on a server. Removing a membership frees its name without transferring old authorship.
- **Host controls:** operator commands issue invites, revoke unused invites, remove memberships, and manage channels. Invites are single-use, expire after 24 hours by default, and can be issued with a different expiry. Invalid, expired, revoked, and redeemed invites cannot create memberships. Removing a membership ends its access, including active text and voice sessions. There is no in-client admin UI for v1.
- **Channels:** start with one text and one voice channel. The host can create more and rename, archive, or restore either type. All members can use active channels without per-channel permissions. Text channels need no live join. Archived channels are removed from the active list: archived text remains readable in the archive view under the same retention policy, and archived voice cannot be joined and ends active sessions. Restoring voice does not auto-join anyone.
- **Text delivery:** use HTTPS for joining and WebSocket for live text and signaling. Show the author, deliver accepted messages to other members viewing the channel, and confirm sends only after storage. Show a rejected send as failed and a send with a missing confirmation as unconfirmed. Reconnect text automatically, reconcile unconfirmed sends with history, and allow manual retry of the same send without duplicates. Do not automatically resend.
- **Voice:** the host forwards Opus over WebRTC on a reachable UDP endpoint. Use established libraries for encrypted media, with admission authorized by the server. Joining is explicit and starts muted; mute stops transmission without stopping playback. Leaving or losing a voice session ends capture and playback, and rejoining is manual and starts muted. If UDP is unavailable, report voice as unavailable and leave text working; there is no media fallback in v1.
- **Isolation:** a client has at most one active voice session. Selecting another text channel or server does not move it; keep the active voice channel, server, mute, and leave controls visible. Joining a different voice channel ends the previous session. An unavailable server does not interrupt text or voice on other servers.

## Testing Decisions

Test at the shipped client on both release targets, with the documented server setup and separate client profiles. Exercise what a host or member can observe rather than internal messages or state. Use two independent servers to test isolation. For repeatable voice tests, provide known audio through the client's normal audio input and observe the receiving client's output; also smoke-test a real microphone and speakers. Four participants is a release demonstration, not a hard room limit.

### Release acceptance criteria

1. Following the deployment instructions, a host starts a trusted HTTPS server and two client installations join using separate invites without a project-operated account or service. Invalid, expired, revoked, and redeemed invites cannot join. Removing a membership prevents further access without changing its past authorship.
2. A host creates two text channels. Members send messages without joining either channel; live delivery and history stay scoped to the selected channel. Retained messages survive a server restart and are visible to members who join later. Archived text remains readable but rejects new sends until restored. If a connection drops before confirmation, a successful manual retry results in exactly one message in history whether or not the original send reached storage.
3. Four members join a voice channel. A speaker is audible to the three listeners. Joining starts muted, unmuting enables transmission, and muting again preserves playback. Leaving, disconnecting, or archiving the channel ends the affected sessions. Restoring the channel or reconnecting does not auto-join anyone.
4. One client remembers two servers. While in voice on one, it can send text in other channels on either server without moving the call. Joining another voice channel ends the previous session. No messages or audio appear in the wrong channel or server.
5. When one server goes offline, its status is visible and unconfirmed sends are not shown as accepted. Text and voice on the other server remain usable. Text reconnects automatically when the offline server returns, but voice does not. If UDP is blocked while HTTPS still works, voice is unavailable and text still works.

## Out of Scope

- Video, screen sharing, or streaming.
- Direct messages, attachments, reactions, channel deletion, or private channels.
- Public server discovery, federation, cross-server accounts, or account recovery across installations.
- In-client administration, advanced roles and permissions, push-to-talk, and media fallback for UDP-blocked networks.
- Windows or mobile release builds, and TeamSpeak or Discord interoperability.

## Further Notes

The release should demonstrate the full host-to-friends workflow on self-hosted infrastructure. Specific Rust libraries and UI toolkit choices are implementation decisions; the release criteria and architectural decisions above constrain them.
