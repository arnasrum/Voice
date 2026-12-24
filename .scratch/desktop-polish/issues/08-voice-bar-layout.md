# 08: Keep active voice bar out of the sidebars

**What to build:** Stop the joined-voice bar from spanning the whole app shell
and pushing the server rail/channel sidebar up; scope it to the conversation
area so navigation columns keep their full height. See the
[polish spec](../spec.md).

**Blocked by:** 01 (voice bar icon layout should land together).

**Status:** done

- [ ] Move the wide-layout active voice bar out of the root vertical stack so it
      sits at the bottom of the main conversation column only (between the
      server/channel/DM sidebar and the members sidebar, or inside the main
      pane as appropriate). The server rail, channel/DM sidebar and members
      sidebar must extend to the bottom edge of the window instead of ending
      above the voice bar.
- [ ] Keep the compact layout behavior correct: the active call remains visible
      and usable in narrow windows without hiding the composer or breaking the
      existing compact strip/bar layout; decide/document whether the compact
      bar spans the full width.
- [ ] Ensure the voice bar's device picker/error expansion shrinks only the
      main column and does not jump or clip the sidebar contents; preserve
      existing voice bar ids, controls, focus handling and call state
      visibility. Re-check the server-rail settings gear and add-server controls
      remain anchored at the true bottom of the rail.
- [ ] Update rendered layout tests/bounds to prove the wide sidebar reaches the
      window bottom while the joined voice bar occupies only the content column;
      keep compact and no-call layouts (idle bar/hidden bar) unchanged and
      verify call controls still clickable.
