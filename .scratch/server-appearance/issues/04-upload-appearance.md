# 04: Upload controls for appearance

**What to build:** Desktop upload controls: members set their own thumbnail
from Account settings; admins set the server icon and theme from the
Administrator section. See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [x] Account settings offers a profile-thumbnail picker (file dialog) with upload and remove; server-side validation errors (format/size/dimensions) surface as actionable text, and success updates the member's avatar everywhere without a restart.
- [x] The Administrator section (admins only) offers server-icon upload/remove and theme fields (four hex colors) with apply/clear; non-admins never see these controls.
- [x] Uploads send the selected file's bytes to the ticket-01 endpoints with the membership credential; cancellation and failed uploads change nothing.
- [x] A theme applied by an admin takes effect on the admin's own client immediately (it is the selected server) and on other members' clients on their next home refresh.

## Implementation notes

- **API + worker** (`api.rs`, `worker.rs`): `Command::Appearance(origin, action)` covers avatar upload/remove, server-icon upload/remove, theme set/clear, using the membership bearer token. `Api` returns server validation messages verbatim (`AppearanceError::Rejected`) and maps 401/403/410 to membership/admin errors (`needs_refresh` triggers an immediate home refresh for auth changes). `set_server_theme` returns the server-normalized `ServerTheme`. Successful actions emit `Reply::Appearance` with an `AppearanceResult` outcome and force a home refresh (`refresh_home_now`, aborting any in-flight home fetch) to update icon/avatar/theme and thumbnails.
- **GPUI Settings → Account** (`gpui_shell.rs`): Members see a 48px avatar preview + **Upload thumbnail** (native `prompt_for_paths` dialog) and **Remove thumbnail** when set. Admins see the Administrator section with **Server appearance**: 48px icon preview + **Upload server icon** / **Remove server icon**, and **Server theme** inputs (Accent, Background, Surface, Text) + **Apply theme** / **Clear theme**, all inside the existing admin gate. Theme and other appearance inputs follow the selected server's palette.
- **Immediate + scoped state**: `Reply::Appearance` applies a set/cleared theme to that server immediately and resyncs the theme form to the server-normalized/effective values; a changed home theme also resyncs the form while Settings is open. Feedback, errors and busy state are scoped to the origin; switching servers hides another server's messages and only one operation/picker can be active.
- **Safe file read**: picked files are read on the GPUI background executor, regular-file verified, capped at 2 MiB (server limit; both metadata and bounded `.take(2 MiB + 1)` read), so FIFOs/devices/growing files cannot freeze or exhaust the UI. Files >2 MiB show the server's 2 MiB message without sending; dialog cancel/read errors send nothing.
- **Reviews fixed pre-commit**: theme apply no longer waits on home fetch (theme carried through outcome), form resync on apply/clear/home change, new theme inputs included in palette sync, 410→MembershipLost and 403→AdminRequired refresh paths, 2 MiB background bounded read, origin-scoped status/busy, picker covered by busy state/late selection no longer silently dropped.
- **Verified**: `cargo fmt --all -- --check` clean; `cargo check --workspace --all-targets` 0 warnings; `cargo test --locked --workspace` → 41 client (theme state immediate apply/resync, picker file cap/regular-file/empty tests, error mapping/message tests) + 16 server tests pass. Live worker smoke against the dev server (throwaway test, removed): theme set returned lowercase `ThemeSet` and HomeLoaded carried it; avatar upload yielded an avatar URL whose thumbnail fetch returned PNG; remove avatar/clear theme reverted home to nulls; invalid theme returned the server's exact message. Settings → Account screenshot with a fresh admin showed the new avatar upload, server icon upload/remove, and theme controls.
- **Limits**: Native file-dialog interaction and button clicks cannot be automated on this machine (Accessibility permission unavailable), so the rendered controls + widget state tests + live worker/API smoke were verified separately; the file picker's dialog selection itself was not click-driven. Theme visible immediately on the admin's own client is covered by the state test and workflow; other members receive it on their next default home refresh (no push).
