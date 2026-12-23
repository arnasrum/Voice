# 01: Admin-configurable attachment limits and ZIP uploads

Status: done

**What to build:** Add a persisted server setting for the per-file upload and
total storage limits, expose it to administrators, and accept/download ZIP
attachments.

Spec: [Admin attachment limits and ZIP uploads](../spec.md).

- [x] Migration adds optional `upload_max_bytes`/`storage_max_bytes` to
      `server_appearance` with paired/bounds checks and permits `file` in the
      attachments kind check. Env values remain defaults until an admin sets
      overrides; startup loads persisted overrides.
- [x] `GET/PUT /v1/admin/attachment-limits` require admin, validate bounds
      (upload 1 KiB–256 MiB, storage 0–1 TiB), persist, and update live limits
      used by uploads and `Home.upload_max_bytes`. Existing upload/storage
      enforcement uses the current live limits.
- [x] Client API/worker plumbing fetches and saves `AttachmentSettings`, and
      the Settings → Account admin section shows editable upload/storage limits
      in MiB with save/error feedback. Saving updates the server's local
      advertised upload limit.
- [x] Protocol adds `AttachmentKind::File`; server accepts ZIP magic with
      `application/zip` or `application/x-zip-compressed` and stores it
      verbatim. Client stages ZIP files as `application/zip`, renders a
      downloadable file card, and downloads ZIP bytes through the existing
      authenticated download flow.
- [x] Add server migration/store/validation/API tests and client parser,
      ZIP card/download, and worker/API plumbing tests; update docs/self-hosting.


## Verification (2026-12-23)

- Added migration 0016: paired nullable upload/storage limit columns with 1 KiB–64 MiB / 0–1 TiB checks and `file` ZIP kind in attachments.
- Added persisted store methods/startup load, live RwLock limits, admin GET/PUT `/v1/admin/attachment-limits` with `require_admin` and validation, and streaming upload body enforcement against the current per-file limit (no hardcoded 64 MiB buffering).
- Added client API/worker `AdminAction` plumbing, Settings → Account admin form in MiB with loading guard, save success/error feedback, and immediate local upload limit update; added ZIP `AttachmentKind::File` card/download and client ZIP content-type detection.
- Updated `docs/self-hosting.md`.
- `cargo fmt --all -- --check`, `cargo check --workspace --all-targets` clean; `env -u DATABASE_URL cargo test --locked --workspace` — **136 client + 54 server tests passed**.
- Tests cover limit validation bounds, ZIP signature/declared-type checks, streaming body limit, store persistence, client form parsing/command/success/error state, ZIP card download, admin worker failure plumbing, and content-type detection.
- Review findings fixed: live streaming body limit, cross-server stale form guard + disabled save, scoped settings failure reply (`AttachmentLimitsFailed`), and save success notice.
- Limits: database-backed migration/store/API tests compile but were not executed here because `DATABASE_URL` is unset; no live admin screenshot was captured against the old Docker dev server.


## Follow-up (2026-12-23)

- Raised default per-file upload limit to **100 MiB** (`104857600` bytes) and max admin-configurable limit to **256 MiB** (`268435456` bytes) across protocol fallback, server env defaults/validation, live admin validation, client API download cap/admin form, CLI tests, and docs. Added migration `0017_increase_upload_limit.sql` for existing databases.
