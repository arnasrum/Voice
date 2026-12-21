# Test Voice locally

From the repository root, with Docker Compose running and a Rust toolchain installed:

```sh
docker compose -f compose.dev.yaml up --build --wait
docker compose -f compose.dev.yaml exec -T server voice-server invite create
./scripts/dev-client
```

In the desktop client, enter `https://localhost:8443`, the invite's `code`, and a display name. Select a text channel to test messaging. The stack includes PostgreSQL and Caddy; it needs no `.env`, domain, or public certificate. Only the local HTTPS port is published. The launcher trusts Caddy's development CA for the client process only and uses `.dev/client` instead of your regular profile.

For a second client, create another invite with the command above, then open a separate profile:

```sh
./scripts/dev-client --profile .dev/client-b
```

Use a different display name. Test data and the local CA survive `docker compose -f compose.dev.yaml down`; run `up --build --wait` again to resume. Use the [self-hosting guide](self-hosting.md) for public deployments.
