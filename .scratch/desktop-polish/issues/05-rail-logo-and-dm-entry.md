# 05: Server rail logo sizing and DM entry

**What to build:** Make the server rail visually uniform and use the brand logo
itself as the Direct Messages entry instead of a separate DM tile. See the
[polish spec](../spec.md).

**Blocked by:** none.

**Status:** ready-for-agent

- [ ] Match the wide-rail brand/logo mark to the server tile dimensions and
      corner rhythm (currently the logo is 34 px while server/add/settings
      tiles are 44 px). Keep a consistent icon/letter scale and centering so
      the rail reads as one aligned column.
- [ ] Remove the standalone `DM` tile below the logo. Make the logo the Direct
      Messages control: clicking the logo opens the top-level DM view and the
      active `dm_view` state is visibly indicated on the logo (selected fill/
      border or equivalent, not color alone).
- [ ] Preserve/standardize the existing `dm-view-rail` test id on the logo
      control, with `role=Button`, aria label "Direct messages", keyboard
      activation and visible focus ring. Clicking a server tile must continue
      to leave DM view as before; clicking the logo again while already in DM
      view must remain stable.
- [ ] Update tests/assertions that expect a separate `DM` tile or the old
      logo sizing; add rendered coverage for aligned rail tile bounds, logo
      click opening DMs, selected state, keyboard operation and server/DM
      switching. Keep compact navigation behavior intact (its `dm-view-narrow`
      control remains the compact DM entry).
