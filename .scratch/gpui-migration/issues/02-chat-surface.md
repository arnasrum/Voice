# 02: Chat surface in GPUI

**What to build:** Channel conversation in GPUI: message list with
avatars/placeholders, speaking/muted affordances, and a working composer
(GPUI text-input entity) with send/poll/history wired to the worker. See
the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [GPUI migration](../spec.md).

- [ ] Selecting a text channel shows its history (latest page, scrollable, autoscroll behavior at parity), member names/avatars, and archived-channel handling.
- [ ] The composer accepts text (typing, Enter to send, draft persistence per channel) with no egui widgets involved.
- [ ] Sending, offline queueing notices, and poll updates behave as in the egui client.
- [ ] Long histories scroll without jank (virtualization or equivalent culling where the list needs it).
