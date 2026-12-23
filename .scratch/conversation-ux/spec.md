# Conversation UX follow-up

Status: ready-for-agent

Polish day-to-day text chat after the design pass: keep the composer compact and
keyboard-driven, make message rendering richer, and make people in a server
inspectable and visibly online.

Tickets: [01](issues/01-composer-and-message-actions.md),
[02](issues/02-markdown-messages.md),
[03](issues/03-profiles-and-online-presence.md).

## Decisions

- **Composer stays one line.** Attach and mention controls move inside the
  composer frame as small icon buttons; Send remains beside it. Pasting an image
  from the clipboard stages it as an attachment through the existing upload
  path. No new attachment storage or upload protocol.
- **Row actions become contextual.** Edit and Delete move out of the message
  row into a right-click context menu. Pressing Up in an empty composer starts
  editing the current user's latest editable message. Reply remains a quiet
  inline action.
- **Messages render Markdown client-side.** Server message bytes and validation
  stay unchanged. Markdown is presentation only; links remain subject to the
  existing safe-URL rules and click-to-open behavior.
- **People are clickable.** Message authors and member-sidebar rows open a
  profile popup. The sidebar row keeps a Direct message action inside the
  popup instead of opening a DM on row click.
- **Online presence is per server.** The text WebSocket connection reports which
  members currently have an active text connection on that server. It is live
  state, not history, and is cleared when the client disconnects.

## Out of scope

- Rich text editing, multiline composer redesign, drag-and-drop uploads,
  image annotation, notification badges, or server API changes for profiles.
- Full CommonMark extensions such as tables, footnotes or embedded HTML.
