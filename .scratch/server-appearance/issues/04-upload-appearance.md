# 04: Upload controls for appearance

**What to build:** Desktop upload controls: members set their own thumbnail
from Account settings; admins set the server icon and theme from the
Administrator section. See the [spec](../spec.md).

**Blocked by:** 01.

**Status:** ready-for-agent

Spec: [Server appearance](../spec.md).

- [ ] Account settings offers a profile-thumbnail picker (file dialog) with upload and remove; server-side validation errors (format/size/dimensions) surface as actionable text, and success updates the member's avatar everywhere without a restart.
- [ ] The Administrator section (admins only) offers server-icon upload/remove and theme fields (four hex colors) with apply/clear; non-admins never see these controls.
- [ ] Uploads send the selected file's bytes to the ticket-01 endpoints with the membership credential; cancellation and failed uploads change nothing.
- [ ] A theme applied by an admin takes effect on the admin's own client immediately (it is the selected server) and on other members' clients on their next home refresh.
