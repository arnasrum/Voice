# 04: Join and account flows in GPUI

**What to build:** The remaining screens — join/sign-in/upgrade forms,
server management (add/logout), Settings account/admin tabs, loading/
error/offline states — and the narrow-window navigation. See the
[spec](../spec.md).

**Blocked by:** 01, 02.

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [ ] Join, sign-in, and membership-upgrade flows work end-to-end (invite, username/password, display name, remember-me choices) at parity.
- [ ] Settings Account tab: credential storage state, account actions, and admin member controls (promote/remove, password-reset assist) at parity.
- [ ] Loading, profile-problem, worker-stopped, and offline-server states render equivalents of the egui screens.
- [ ] Narrow layout: server/channel pickers and settings entry reachable with the same capabilities as wide layout.
