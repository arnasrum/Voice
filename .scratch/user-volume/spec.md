# Per-user volume

Status: ready-for-agent

Listeners can adjust how loud each other member sounds in a voice channel,
locally on their own client. Levels are personal listening preferences:
they change nothing for the speaker or for anyone else.

Tickets: [01](issues/01-per-user-volume.md), [02](issues/02-verify-user-volume.md).

## Decisions

- **Local gain per member:** each listener's client applies a gain
  (0.0–2.0, default 1.0) to each other participant's decoded audio at
  playback mixing time. Setting 0 silences that member locally (a
  per-user mute that is just the bottom of the same slider).
- **Scoped and persisted:** gains are keyed by server origin + membership
  id and stored in the local profile, so they survive restarts and follow
  the member across channels on that server. They never leave the client.
- **Controls live in the voice roster:** each remote participant row gets
  a volume affordance opening a slider (and quick reset to 1.0). The
  member's own row has no slider. Speaking indicators and mute state are
  unaffected by gain.
- **Server does nothing to audio:** audio packets, gain, and other clients are
  unchanged. The server only labels each forwarded remote track with the
  source membership id so listeners can associate audio with a member; a
  member removed and rejoining keeps that id, so their stored gain still applies.

## Out of scope

- Server-side or per-speaker volume, automatic loudness normalization
  across members, per-channel gains, and applying gain to locally played
  test sounds or notification audio.
