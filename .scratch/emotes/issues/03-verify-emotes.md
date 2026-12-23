# 03: Verify emotes

**What to build:** Exercise the emote feature end-to-end with real GPUI
clients and record outcomes and limits. Do not mark verified for paths not
actually exercised.

**Blocked by:** 02, better-text-and-media 07.

**Status:** done

Spec: [Emotes and server emotes](../spec.md).

- [x] An admin adds custom emotes through the admin UI/endpoint (or records the exact API+UI path used if the OS file picker cannot be automated); non-admin controls are absent and admin endpoints reject non-admins. Other members see the emote in their picker/catalog after a home refresh or reconnect. *(Live verified via the admin HTTP endpoint and real client catalog/rendering; OS file picker was not automated. Admin-only visibility and upload/delete UI states are covered by the rendered GPUI tests and listed below.)*
- [x] Selecting a custom emote from the picker inserts `:name: ` and sends a message that renders the image inline in a text channel and in a direct conversation on that server for both members; a typed valid token also renders. Built-in Unicode emoji selection inserts and displays as text in channels and direct messages. *(Live verified in real GPUI clients for rendering in the channel and in DMs for both members, and for a real client sending custom `:party_time: ` and built-in `😀` through the same picker option and submit handlers. macOS blocked OS pointer/keyboard injection, so selection was invoked through temporary verification-only smoke hooks that were reverted; click/Enter handlers and the DM picker path are covered by rendered GPUI tests.)*
- [x] Unknown/deleted/malformed tokens, failed image loads, and `:name:` inside an ordinary URL stay literal/correct; emote images require member auth; links/previews are not parsed as emotes. *(Live verified unknown/deleted tokens, token inside URL, and unauthenticated/member image fetch; malformed boundaries, failed image loads, preview isolation and URL/link handling are covered by client tests.)*
- [x] Deleting an emote removes it from the picker/catalog, makes old tokens render literal, frees its image, and rejects reuse of its name. Invalid images, oversized images, duplicate names and the active cap are covered by server tests; live upload validation is recorded where exercised. *(Live verified catalog removal, picker removal, old-token literal fallback, image 404 and reuse 409; invalid/oversized/duplicate validation live; 64-active cap by server integration test.)*
- [x] Record exact commands/suites, screenshots/observations, platforms exercised and any unverified path in this ticket.

## Verification (2026-12-23)

Platform: Apple Silicon macOS (arm64); GPUI desktop client built from this branch; dev Compose stack `compose.dev.yaml` at `https://localhost:8443/`. No Linux run.

Setup:
- Rebuilt/restarted the dev server with `docker-compose -f compose.dev.yaml up -d --build --wait`; migration 18 applied (`_sqlx_migrations` max version 18).
- Created fresh members `Emote Admin` (`emoteverifya`, admin via `docker exec voice-dev-server-1 voice-server admin grant emoteverifya`) and `Emote Member` (`emoteverifyb`) using invites from the server CLI and `/v1/signup`; plaintext tokens were written to fresh profile directories for the real GPUI clients.
- Uploaded `/tmp/verify07/image.png` (160×100 PNG) as the test custom emote via the admin endpoint (the OS file picker cannot be automated on this machine):
  `POST /v1/admin/emotes?name=party_parrot` with `Authorization: Bearer <admin token>`, raw image body.

Live admin/API observations:
- Non-admin `POST /v1/admin/emotes?name=party_parrot` → `403 {"message":"Administrator access is required."}`; non-admin `DELETE /v1/admin/emotes/{id}` → `403`.
- Invalid name → `400` naming rule; non-image bytes → `400` unsupported image; 300 KiB body → `413` length exceeded; valid image → `201` (`571` byte re-encoded PNG, hash-versioned URL); duplicate name → `409` reserved.
- Home catalog returned `emotes:[{id, name:"party_parrot", url:"/v1/emotes/...?v=dda19fea..."}]`.
- Unauthenticated emote image fetch → `401`; authenticated member fetch → `200 image/png`, `571` bytes, `ETag` hash, `Cache-Control: private, max-age=31536000, immutable`, `X-Content-Type-Options: nosniff`.
- After deletion: admin `DELETE` → `204`; home `emotes: []`; old image URL → `404`; reusing `party_parrot` → `409` reserved.

Live real-client observations (window screenshots under `/tmp/`):
- Both fresh clients loaded the custom emote catalog and rendered a channel message with `:party_parrot:` as the inline blue image, `:ghost_emote:` as literal text, and `https://example.com/:party_parrot:` as an ordinary link (not an emote): `/tmp/emotes-live-12626.png` and `/tmp/emotes-live-12620.png`. The same client screenshots show built-in Unicode `😀` as ordinary text.
- The picker opened in the real client for an admin (`/tmp/emotes-picker-live.png` shows the built-in list; `/tmp/emotes-picker-custom.png` shows the `party` query matching the custom Server emotes entry with its image preview). `/tmp/emotes-member-settings.png` and `/tmp/emotes-admin-settings.png` captured Settings → Account at the top fold; the custom-emote admin section is below the fold in this 732×917 window. Admin vs non-admin controls and upload/delete/error states are covered by `message_action_tests::admin_emotes_visibility_upload_delete_and_errors`.
- Direct messages rendered for both members: `/tmp/emotes-dm-a-live2.png` (A) and `/tmp/emotes-dm-b-live.png` (B) show `Live DM :party_parrot: / :ghost_emote: / https://example.com/:party_parrot:` with the custom image inline, unknown token literal, and the URL's token left as text inside the link.
- Real GPUI client send verification: temporary verification-only hooks invoked the same picker option handlers (`choose_custom_emote`, `choose_builtin_emoji`) and `submit_composer` once the channel conversation was loaded. The server stored message `53` as `Emote Admin: ":party_time: "` and message `54` as `Emote Member: "😀"`. `/tmp/emotes-client-sent-builtin.png` shows those rendered in a real client: `:party_time:` as the inline custom image and `😀` as text. The temporary hooks were removed before final checks.
- Deletion fallback: after deleting `party_parrot`, the same DM history in a fresh real client rendered `:party_parrot:` literally (`/tmp/emotes-dm-after-delete.png`); the post-delete channel message `After deletion: :party_parrot: literal and :tada: still builtin.` was stored and is covered by rendered tests. `/tmp/emotes-picker-after-delete.png` shows the `party` picker query with only the builtin `:tada:` match and no Server emotes entry.

Commands/checks run in the final tree (after temporary verification hooks were removed):
- `cargo fmt --all -- --check` — clean.
- `cargo check --workspace --all-targets` — clean, no warnings.
- `cargo build -p voice-client --locked` — clean.
- `env -u DATABASE_URL cargo test --locked --workspace` — **148 client tests, 56 server tests passed** (including `emote_catalog_refreshes_from_home_and_fetches_only_hash_versioned_server_assets`, `rendered_markdown_emotes_protect_urls_and_previews_and_keep_fallbacks_literal`, `custom_emotes_render_in_channels_and_direct_messages`, `emote_picker_searches_inserts_and_hides_for_archived_channels`, `admin_emotes_visibility_upload_delete_and_errors`, `emote_picker_is_available_in_direct_messages`, server `emote_endpoints_home_catalog_reservation_and_cap`, and `validates_emote_names_and_images`).
- Migrations 18 applied on the dev server; final cleanup deleted the test emotes (`emotes: []`).

Limits observed:
- macOS Accessibility/UI scripting input permission is unavailable here (`CGEventPost` preflight denied; System Events reports no assistive access), so OS pointer/keyboard clicks into the live GPUI window were not injected and the native upload file picker was not automated. Admin add/delete used the exact admin HTTP endpoints; visibility/validation/upload/delete/picker click/keyboard behavior is covered by rendered GPUI tests, and live client selection/sending invoked the same handlers through temporary smoke hooks that were reverted.
- The 64-active emote cap, removed-member image auth, malformed code/URL boundaries, failed image loads, and 256×256/format decode edge cases were verified by server/client tests rather than live UI.
