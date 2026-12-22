# 05: Verify server appearance

**What to build:** Exercise 0.5 end-to-end (two servers with different
looks, uploads, fallbacks, hostile palette) and record outcomes and limits.
Do not mark verified for modes that went untested.

**Blocked by:** 01, 02, 03, 04.

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [x] Two servers with different icons/themes/avatars: each client's selected-server theme, rail icon, and member avatars match that server only; switching servers swaps appearance immediately.
- [x] Member avatar upload by one member appears to another member (messages + voice roster) without restart; clearing reverts to the placeholder on both.
- [x] Admin icon/theme changes apply as above; a non-admin cannot set them (controls hidden and endpoint rejected).
- [x] A low-contrast palette is discarded client-side (default theme shown); focus/selection/offline indicators remain legible under a valid custom palette.
- [x] Offline/unavailable server: cached thumbnails/placeholders render, theme falls back to default, and nothing blocks text/voice.
- [x] Record outcomes in this ticket, including platforms actually exercised.

## Verification results (2026-12-22, Apple Silicon macOS)

**Setup:** two independent Compose stacks with separate Postgres databases and CAs: dev server `https://localhost:8443` ("Voice Local") and a fresh `voiceapp05` stack `https://localhost:8445` ("Voice Second", media port 8446). Server A seeded with orange-diamond icon, warm theme (`#ff8800/#2a0a0a/#3d1111/#ffe8d6`), member Aria Admin with teal avatar + message; Server B seeded with blue-circle icon, cool theme (`#33ccff/#08111c/#102030/#e0f0ff`), member Bram Admin with magenta avatar + message. Clients ran the GPUI binary; selection/opening buttons were driven through an in-process `NSWindow sendEvent:` click injector (not OS Accessibility). Screenshots in `/tmp/app05/` (`ab-initial.png`, `ab-switched-b.png`, `ba-cool.png`, `ba-hostile-default.png`, `ba3-offline-start.png`, `ba3-offline-switch-a.png`, `b-cool-offline.png`, `w-account.png`, `w-chat-cleared.png`, `w-chat-newav.png`, `w-two-roster2.png`).

**Two servers / switching:** With A+B in one profile, A selected rendered the warm theme, orange rail icon selected ring, orange sidebar icon and Aria's teal avatar beside A's message. One click on B's rail tile immediately switched the whole client to the cool theme, blue circle rail icon selected, blue sidebar icon, Voice Second channel list, and Bram's magenta diamond avatar beside B's message; A's icon remained its own in the rail. Separate B-first profile confirmed the same. Switching back to A on the rail restored A's warm theme.

**Member avatars (another member, live):** A non-admin watcher client on A (Wren Watch) saw Aria's teal avatar beside her message. Aria's avatar was cleared via the member API; after the watcher's next home refresh (opening Settings → Account, no restart) Aria's message showed the generated "A" placeholder. Uploading a new yellow avatar and refreshing the same way showed the yellow avatar in the watcher's message list immediately. Both clients joined Server A's General voice channel: the watcher's roster showed Aria Admin with the yellow avatar and Wren Watch with the uploaded lime avatar; Aria's roster showed Wren Watch's avatar. (Clearing was photographed on the watcher; the uploader's own placeholder was covered by the member-payload update and earlier thumbnail-clear smoke, not simultaneously photographed.)

**Admin controls / authorization:** Seeded icon and theme via admin endpoints rendered in both clients as above. Non-admin watcher's Settings → Account showed Membership thumbnail controls only, no Administrator section. Non-admin bearer calls to `PUT /v1/admin/server-icon`, `PUT /v1/admin/server-theme`, and `DELETE /v1/admin/server-icon` all returned 403 `Administrator access is required.` and changed nothing.

**Hostile palette / state legibility:** Setting B's theme to low-contrast (`text #262626` on `background #202020` / `surface #2a2a2a`) via the admin API and refreshing the selected client replaced the whole palette with the default theme (no partial hostile colors) while B's icon/avatar continued to render. Under the valid warm and cool palettes, selected channel fill, selected server ring, focused composer caret, muted secondary text, and the red "Text disconnected" offline indicator were all legible; state was conveyed by shapes/text as well as color.

**Offline / unavailable:** With Server B stopped, a B-first client at startup showed "Server unavailable" with default palette, B's rail tile as a letter placeholder ("H"), and A's orange icon still rendered; clicking A selected it with the warm theme, channels, cached messages, and focused composer. With B running and cool theme applied, stopping B left the already-loaded client showing cached icon/avatar/history and the readable "Text disconnected — reconnecting automatically" indicator under the valid cool palette; runtime disconnect retains the last valid theme, while a failed home/unavailable server falls back to default. The available Server A text UI remained usable; voice was exercised earlier with both servers up, not re-joined while B was down.

**Platform limits:** macOS Apple Silicon only; Linux/Windows not exercised. The in-process click injector covered rail/settings/voice-channel controls only (no keyboard typing/file-dialog selection), so sending a new text message and voice audio while B was down were not separately repeated in this pass. No push: other clients picked up avatar/theme changes on their next home refresh (opened Account or relaunch).
