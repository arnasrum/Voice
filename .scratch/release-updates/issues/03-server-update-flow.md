# 03: Server update flow

**What to build:** Production Compose pulls the published server image; a host
script updates safely with database backup, health check and rollback; an
opt-in override enables automatic stable updates. See the
[release updates spec](../spec.md).

**Blocked by:** 02.

**Status:** ready-for-agent

- [x] Change production `compose.yaml` to run the published server image with a
      configurable version/tag (default `stable`), keeping
      `compose.dev.yaml` building from source. Add a container health check
      against `/healthz` using an in-image check that works in the slim runtime
      image.
- [x] Add `scripts/update-server` (POSIX shell matching existing scripts):
      record the running version/image, require a PostgreSQL backup via the
      documented `pg_dump` recipe (with an explicit opt-out for hosts unable to
      back up), pull the target tag (default `stable` or an explicit version),
      restart the server, wait for `/healthz`, and on failure restore and
      restart the previous image while reporting the failure. It must never
      touch Caddy volumes or `.env` secrets, and must work when run from the
      deployment directory.
- [x] Add an opt-in automatic-update Compose override (for example a pinned
      watched container that pulls only the server service's `stable` tag on a
      schedule) and document its Docker-socket/permission tradeoff, stable vs
      pinned-version behavior, backups and migration risk.
- [x] Update `docs/self-hosting.md` to install from the published image,
      update manually, roll back (including database restore), pin versions and
      enable auto-update; document release notes/migration warnings where the
      host should check before updating.
- [x] Test the updater with stubbed Docker/pg_dump/health commands covering
      successful update, failed health rollback, explicit version pin and
      backup failure; verify the real Compose pull/restart path locally where
      possible and record limits.
