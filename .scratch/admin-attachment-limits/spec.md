# Admin attachment limits and ZIP uploads

Status: ready-for-agent

Let administrators tune attachment limits from the desktop app and let members
send ZIP archives alongside images, audio and video.

## Tickets

- [01](issues/01-admin-limits-and-zip-uploads.md) — persist/configurable upload
  and storage limits, admin API/UI, and ZIP attachment support.

## Decisions

- Limits are the existing per-file upload cap and total attachment storage cap.
  Environment variables remain the deployment defaults; an administrator can
  override both, persisted in PostgreSQL so they survive restarts.
- ZIP archives are opaque downloadable attachments; the server never extracts
  them. Detection is by ZIP magic and declared `application/zip` (including
  `application/x-zip-compressed`).
- Uploads remain the only place attachment bytes are accepted; admin changes
  take effect immediately for new uploads and all `Home` responses advertise
  the effective per-file limit.
