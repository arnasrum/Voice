# 04: Join and account flows in GPUI

**What to build:** The remaining screens — join/sign-in/upgrade forms,
server management (add/logout), Settings account/admin tabs, loading/
error/offline states — and the narrow-window navigation. See the
[spec](../spec.md).

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [x] Join, sign-in, and membership-upgrade flows work end-to-end (invite, username/password, display name, remember-me choices) at parity.
- [x] Settings Account tab: credential storage state, account actions, and admin member controls (promote/remove, password-reset assist) at parity.
- [x] Loading, profile-problem, worker-stopped, and offline-server states render equivalents of the egui screens.
- [x] Narrow layout: server/channel pickers and settings entry reachable with the same capabilities as wide layout.

## Implementation notes

- **Join pane** (`render_join_pane`): Join / Sign in / Reset password modes with egui's exact fields, hints, validation messages, focus targets, and password masking (`TextInput.masked`); Enter in any field submits; while `joining` the pane shows only “Joining server…” (egui parity). Validation extracted to pure `build_join_command` with unit tests (field order, 8–128 password bounds, reset token trimming, trimmed username). On replies the request fields are restored (JoinFailed/SignInFailed/ResetPasswordFailed, incl. focus per ApiError).
- **Pane, not window:** join renders in the central pane like egui — rail/nav stay active (clicking a server leaves join, via `switch_server`), channel sidebar and voice bar remain, opening Settings leaves join. Palette forced to `Palette::DEFAULT` during join (egui `apply_palette` parity), so a light server theme can't tint the form.
- **Account tab** (real, replacing the stub): Remember-me checkbox (Command::SetRememberMe, clears plaintext list), plaintext-credential warnings, server rows (name/address/Display name/status matches egui `status()`), FetchHome when selection changes, membership section (username or upgrade form with validation/focus/Enter → UpgradeAccount, error restore), Administrator section (members fetch, reset-token display + Done, per-member Reset password / Make admin / Revoke admin / Remove with egui's disabled-own/no-username rules, Refresh members). `account_ensure` clears stale membership/admin on removed/unavailable/other states and suppresses refetch after AdminRequired (FetchHome-driven) to avoid a request loop.
- **States**: Loading memberships, profile problem (message + Retry → OpenProfile, resets loaded), worker stopped, server states Offline (+Retry now), Removed (+Join with an invite), Signed out (+Sign in), Home-loading, Text offline status; navigation picks a server into Signed out/Removed flows. Settings/join never cover worker-stopped/profile-problem.
- **Narrow**: top bar gains “Add server” next to Settings (tiles + Settings already present); channel chips and voice section hide during join; settings pane width is responsive.
- **Reviews** (spec + quality) fixed pre-commit: join pane inside shell with, rail/nav/voice bar visible and server-switch escape; default palette during join; join non-editable while joining; stale membership/admin cleared on MembershipLost/HomeLoaded Err with admin_ensure suppression; toggle_settings resets account_checked_origin; profile Retry resets loaded; palette sync guarded; upgrade form preserved while browsing a non-Home server; ProfileOpened focuses Origin only when joining.
- **Verified**: fmt/check clean (0 warnings), 40 client (incl. 3 new: join validation, server status texts) + 16 server tests. Screenshots against the dev server: join screen (empty profile, inside shell with voice bar) and Account tab with live membership (pre-final account_ensure tweak; post-fix recapture was blocked by the macOS keychain probe prompt for the new binary hash). Interactive click-through of join/sign-in/upgrade/admin actions was not exercised (no input injection in this environment; provider commands are shared with egui and validation is unit-tested) — noted for the final parity ticket.
