# Self-hosted chat

Groups meet on independently hosted servers for text and voice chat. One client can join multiple servers without sharing an identity across them.

## Language

**Server**:
An independently hosted space for a group's text and voice conversations. It controls its own memberships and chat history.

**Host**:
The person who operates a server and decides who can join it.

**Membership**:
A member’s admission and identity on one server. In the first release each membership is tied to one client installation; the planned server account can retain that membership across installations.

**Server account**:
A sign-in identity on one server that lets a member return to the same membership from another client installation.
_Avoid_: Global account

**Invite**:
A time-limited, single-use grant from a host to create a membership on that host's server.

**Display name**:
The name shown for a membership. It is distinct from the author's identity, so reusing a name does not transfer authorship.

**Text channel**:
A named conversation on a server. Unlike a voice channel, it has no live join step before a member can send a message.

**Conversation visit**:
A period of reading one text channel or direct conversation. The unread divider stays fixed during that visit even as the server read marker advances.

**Voice channel**:
A named live conversation on a server that members explicitly join and leave. Participating does not change which text channel a member can use.

**Voice session**:
A membership's active participation in a voice channel.

**Pending send**:
A message submitted from the composer whose acceptance the client has not confirmed. It may still be uploading attachments or need a retry.

**Retained message**:
A message that is still readable under its server’s history retention policy. A retained reply can outlive the message it quotes.

**Archived channel**:
A channel removed from active use without being deleted. An archived text channel remains readable while its messages are retained; an archived voice channel cannot be joined.

**Server thumbnail**:
The image a host sets to represent a server.
_Avoid_: Server icon, server avatar

**Member thumbnail**:
The image a member sets to represent their membership on one server. It is visible only to that server's members.
_Avoid_: Avatar, profile picture

**Server theme**:
The look a server serves for itself — its colors and related styling — applied by the client while that server is selected.
_Avoid_: Skin, theme pack

**Voice presence**:
Who is in each voice room on a server and each participant's microphone mute and screen-sharing state, visible to that server's members without joining. It is live state, not history.
_Avoid_: Roster, online list
