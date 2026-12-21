# First release: self-hosted text and voice chat

Status: ready-for-agent

Source: [Product vision](../../docs/vision.md)

## Problem Statement

A group of friends wants to organize games by text and talk while playing, without depending on a chat provider to host the group. Running their own server should not require everyone to switch clients or leave the other servers they already use.

## Solution

Ship a Rust server that a group can host and a Rust client that can join multiple independent servers. A host starts a server and shares an invite. Members use the server's default text chat to organize a game and its default voice room to talk while playing. The whole flow works without a project-operated account, directory, or relay.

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
10. As a sender, I want to know when my message wasn't accepted, so that I don't mistake it for a delivered message.
11. As a member, I want to join and leave voice chat explicitly, so that I'm not broadcasting just because I opened a server.
12. As a voice participant, I want to hear the other participants and mute my microphone while staying in the room, so that I can keep listening without transmitting.
13. As a member, I want to see when a server is unavailable and still use the others, so that one group's outage doesn't disconnect me from everyone.

## Implementation Decisions

- **Deployment:** provide a documented way to run the server, publish a reachable address, issue an invite, and back up its persistent data. One documented deployment target and one supported client build are sufficient for the release.
- **Membership:** each server controls its own membership. The client remembers joined servers and the credentials needed to return after reopening it. Joining another server does not federate membership or data.
- **Access:** authenticate the server and encrypt chat and voice traffic in transit using established libraries. The server authorizes membership before showing history, accepting a message, or admitting a participant to voice. An invalid invite does not grant access.
- **Text:** start with one plain-text chat per server. Show the sender and message, deliver accepted messages to connected members, and retain recent history across normal server restarts. A failed send must be distinguishable from an accepted send.
- **Voice:** start with one group voice room per server and at most one active voice session per client. Joining and leaving voice is independent of opening text chat. Muting stops microphone transmission without stopping playback. Leaving ends voice capture and playback for that room.
- **Isolation:** messages, identities, and voice sessions are scoped to the server that owns them. An unavailable server is reported as such without blocking use of another server.

## Testing Decisions

Test at the shipped client, with real server processes and separate client profiles. Exercise what a host or member can observe rather than internal messages or state. Use two independent servers to test isolation. For repeatable voice tests, provide known audio through the client's normal audio input and observe the receiving client's output; also smoke-test a real microphone and speakers. There is no existing implementation or test suite to reuse.

### Release acceptance criteria

1. Following the deployment instructions, a host starts a server and two clients join it by invite without a project-operated account or service. An invalid invite cannot open the server's chats.
2. Both clients exchange text and see the correct authors. After a normal server restart and client relaunch, a returning member can read the previously accepted messages in recent history.
3. Both clients join the voice room and hear each other. Muting one microphone stops that participant's outgoing audio while incoming audio continues. Leaving stops that client's capture and playback for the room.
4. One client joins a second server and can switch between both without rejoining. A message sent on one server appears only on that server. A client outside the active voice room does not receive its audio.
5. When one server becomes unavailable, the client shows that it is offline and does not report an attempted send as accepted. Text and voice on the other server remain usable.

## Out of Scope

- Video, screen sharing, or streaming.
- Direct messages, attachments, reactions, or user-created rooms.
- Public server discovery, federation, and cross-server accounts.
- Advanced role and permission controls, mobile clients, and TeamSpeak or Discord interoperability.

## Further Notes

The release should demonstrate the full host-to-friends workflow on self-hosted infrastructure. Transport, storage, and client UI toolkit choices are left to implementation; they must satisfy the shipped-client acceptance criteria.
