# 03: Verify emotes

**What to build:** Exercise the emote feature end-to-end with real GPUI clients
and record outcomes and limits. Do not mark verified for paths not actually
exercised.

**Blocked by:** 02, better-text-and-media 07.

**Status:** ready-for-agent

Spec: [Emotes and server emotes](../spec.md).

- [ ] An admin adds custom emotes through the admin UI/endpoint (or records the exact API+UI path used if the OS file picker cannot be automated); non-admin controls are absent and admin endpoints reject non-admins. Other members see the emote in their picker/catalog after a home refresh or reconnect.
- [ ] Selecting a custom emote from the picker inserts `:name: ` and sends a message that renders the image inline in a text channel and in a direct conversation on that server for both members; a typed valid token also renders. Built-in Unicode emoji selection inserts and displays as text in channels and direct messages.
- [ ] Unknown/deleted/malformed tokens, failed image loads, and `:name:` inside an ordinary URL stay literal/correct; emote images require member auth; links/previews are not parsed as emotes.
- [ ] Deleting an emote removes it from the picker/catalog, makes old tokens render literal, frees its image, and rejects reuse of its name. Invalid images, oversized images, duplicate names and the active cap are covered by server tests; live upload validation is recorded where exercised.
- [ ] Record exact commands/suites, screenshots/observations, platforms exercised and any unverified path in this ticket.
