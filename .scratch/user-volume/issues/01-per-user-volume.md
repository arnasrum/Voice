# 01: Per-user playback volume

**What to build:** Local per-member playback gain in voice: roster slider
controls, persistence in the profile, and gain applied at mixing. See the
[spec](../spec.md).

**Blocked by:** none beyond shipped 0.2 voice.

**Status:** ready-for-agent

Spec: [Per-user volume](../spec.md).

- [x] Each remote participant's roster row offers a volume slider (0.0–2.0, default 1.0) with reset; the local user's own row has none.
- [x] Gain applies at decode/mix time for that participant only — speaking indicators, mute state, and other listeners are unaffected; 0.0 silences that member locally.
- [x] Gains persist per server + membership id in the local profile and apply on rejoin/restart without re-setting.
- [x] Out-of-range stored values are clamped; unit tests cover gain application (including 0 and 2.0) and persistence round-trip.

## Implementation notes

- `crates/client/src/audio.rs`: `GainTable` (`Arc<Mutex<HashMap<String, f32>>>` keyed `origin|member_id`), `clamp_gain` 0.0–2.0 (bad/non-finite values default 1.0), and `Session::start` accepts the shared table + origin scope. `playback.rs` records each remote track's member id in `Source` and multiplies decoded PCM by that member's gain at mix time (`add_scaled`); 0.0 produces silence, 2.0 doubles, missing entry defaults 1.0.
- Remote track → member mapping: server `ForwardTracks` now names each forwarded track by the source membership UUID (one stable slot per member; metadata only), and client `play_track` reads `track.id()` into `Playback::push`; audio packets and other listeners are unchanged.
- Persistence: `Profile::load_member_gains`/`save_member_gains` read/write `member-gains.json` atomically (0600) and clamp loaded values; client worker loads the table at startup, updates it + saves on `Command::SetMemberGain (origin, member_id, gain)`, and shares the table with active voice audio. A save failure reports `Reply::MemberGainSaveFailed`; roster shows an inline persistence error.
- UI: voice-roster rows (wide sidebar and narrow section) show a `Volume` affordance only for remote participants; toggling opens a clickable 0.0–2.0 slider track (canvas painted, click position maps gain) with −/+ 0.1 buttons, percent readout, and `Reset` to 1.0. Own row has no Volume control. Gains are re-read per render from the profile-loaded map.
- Verified: `cargo fmt --all -- --check` clean; `cargo check --workspace --all-targets` 0 warnings; `cargo test --locked --workspace` → 62 client tests (including `gain_values_clamp_and_bad_values_default`, `gain_scales_and_zero_silences`, `mixer_looks_up_gain_by_origin_and_member`, `member_gains_round_trip_and_clamp`, `member_gain_clamps_emits_and_is_scoped_by_server`, `slider_pointer_maps_to_zero_one_and_two_gain`, plus voice-room rename tests) + 24 server tests pass. Live two-client listening verification remains ticket 02.
