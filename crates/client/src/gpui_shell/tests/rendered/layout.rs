use super::*;

#[gpui::test]
fn rendered_member_status_and_profile_popup_actions(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].members[1].username = Some("bob".into());
        state.servers[0].members[1].is_admin = true;
        state.servers[0].chat.online_members = Some(["bob".to_string()].into_iter().collect());
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        show_channel(
            state,
            BTreeMap::from([(
                1,
                channel_message(1, "general", "bob", "Bob", "Hello", None),
            )]),
            cx,
        );
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(view.debug_bounds("members-sidebar").is_some());
    assert!(view.debug_bounds("member-status-bob").is_some());
    assert!(view.debug_bounds("member-status-me").is_some());

    click(&mut view, "member-bob");
    expect_controls(
        &mut view,
        &["profile-popup", "profile-status", "profile-dm-btn"],
        &[],
    );
    state.read_with(cx, |state, _| assert!(!state.dm_view));

    click(&mut view, "member-bob");
    expect_controls(&mut view, &["member-bob"], &["profile-popup"]);
    click(&mut view, "member-bob");
    assert!(view.debug_bounds("profile-popup").is_some());
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &["member-bob"], &["profile-popup"]);

    click(&mut view, "member-me");
    expect_controls(
        &mut view,
        &["profile-popup", "profile-status"],
        &["profile-dm-btn"],
    );
    view.simulate_click(gpui::point(px(2.0), px(2.0)), gpui::Modifiers::none());
    view.run_until_parked();
    assert!(view.debug_bounds("profile-popup").is_none());

    click(&mut view, "message-author-0-1");
    expect_controls(
        &mut view,
        &["profile-popup", "profile-status", "profile-dm-btn"],
        &[],
    );
    click(&mut view, "profile-dm-btn");
    view.run_until_parked();
    expect_controls(&mut view, &["composer-input"], &["profile-popup"]);
    state.read_with(cx, |state, _| {
        assert!(state.dm_view);
        assert_eq!(
            state.servers[0]
                .chat
                .direct
                .open
                .as_ref()
                .map(|open| open.conversation_id.as_str()),
            Some("c-bob")
        );
    });
}

#[gpui::test]
fn member_sidebar_omits_status_until_presence_is_known(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(view.debug_bounds("member-bob").is_some());
    assert!(view.debug_bounds("member-status-bob").is_none());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::OnlinePresence {
                members: vec!["bob".into()],
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("member-status-bob").is_some());
}

fn long_name_state(state: &mut ShellState, cx: &mut Context<ShellState>) {
    let long_name = "Very long display name that should truncate cleanly ".repeat(4);
    state.servers[0].name = Some("Extremely long server name ".repeat(6));
    state.servers[0].channels = vec![
        text_channel("general", &"Long text channel name ".repeat(6), false),
        Channel {
            id: "voice-long".into(),
            name: "Long voice channel name ".repeat(6),
            kind: ChannelKind::Voice,
            archived: false,
        },
    ];
    state.servers[0].members = vec![member("me", &long_name), member("bob", &long_name)];
    state.servers[0].membership = Some(member("me", &long_name));
    state.select_channel("general".into(), cx);
    state.servers[0].chat.conversation = Some(Conversation {
        channel_id: "general".into(),
        messages: BTreeMap::from([(
            1,
            channel_message(
                1,
                "general",
                "bob",
                "Bob",
                &format!("Long message body {}", "word ".repeat(180)),
                None,
            ),
        )]),
        loaded: true,
        ..Conversation::default()
    });
    state.servers[0].chat.connection = Conn::Online(1);
}

#[gpui::test]
fn rendered_long_names_stay_inside_compact_window(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        long_name_state(state, cx);
        cx.notify();
    });
    let window = cx.open_window(size(px(700.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-open-narrow",
            "chip-general",
            "voice-chip-voice-long",
            "composer-frame",
            "attach-btn",
            "mention-btn",
            "emote-btn",
            "send-btn",
            "message-0-1",
        ],
        &["voice-bar"],
    );
    for id in [
        "settings-open-narrow",
        "chip-general",
        "voice-chip-voice-long",
        "composer-frame",
        "attach-btn",
        "mention-btn",
        "emote-btn",
        "send-btn",
    ] {
        let bounds = view.debug_bounds(id).unwrap();
        assert!(
            bounds.left() >= px(0.0)
                && bounds.top() >= px(0.0)
                && bounds.right() <= px(700.0)
                && bounds.bottom() <= px(750.0),
            "{id} escaped compact window: {bounds:?}"
        );
    }
    let frame = view.debug_bounds("composer-frame").unwrap();
    for id in ["attach-btn", "mention-btn", "emote-btn", "send-btn"] {
        let control = view.debug_bounds(id).unwrap();
        assert!(control.right() <= 700.0.into());
        assert!(
            control.bottom() >= frame.top() && control.top() <= frame.bottom(),
            "{id} outside composer frame"
        );
    }
}

#[gpui::test]
fn rendered_long_names_stay_inside_wide_window(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        long_name_state(state, cx);
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "sidebar-scroll",
            "channel-general",
            "members-sidebar",
            "message-0-1",
            "composer-frame",
            "send-btn",
        ],
        &[],
    );
    let sidebar = view.debug_bounds("sidebar-scroll").unwrap();
    let members = view.debug_bounds("members-sidebar").unwrap();
    let channel = view.debug_bounds("channel-general").unwrap();
    assert!(channel.left() >= sidebar.left() && channel.right() <= sidebar.right());
    let message = view.debug_bounds("message-0-1").unwrap();
    assert!(message.left() >= sidebar.right() && message.right() <= members.left());
    for id in [
        "sidebar-scroll",
        "members-sidebar",
        "composer-frame",
        "send-btn",
    ] {
        let bounds = view.debug_bounds(id).unwrap();
        assert!(
            bounds.left() >= px(0.0)
                && bounds.top() >= px(0.0)
                && bounds.right() <= px(1100.0)
                && bounds.bottom() <= px(750.0),
            "{id} escaped wide window: {bounds:?}"
        );
    }
}

#[gpui::test]
fn rendered_empty_states_are_explicit_in_channel_dm_and_member_surfaces(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels.clear();
        state.servers[0].members.clear();
        state.servers[0].chat.voice_presence = Some(HashMap::new());
        state.servers[0].chat.direct.list_loaded = true;
        state.servers[0].chat.direct.conversations.clear();
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "sidebar-empty-text",
            "sidebar-empty-voice",
            "members-empty-state",
        ],
        &["dm-empty-state"],
    );
    state.update(cx, |state, cx| {
        state.open_dm_view(cx);
    });
    view.run_until_parked();
    expect_controls(&mut view, &["dm-empty-state"], &["members-empty-state"]);
}

#[test]
fn focus_ring_tokens_contrast_across_default_light_and_saturated_themes() {
    let light = resolve_palette(Some(&ServerTheme {
        accent: "#3b5bdb".into(),
        background: "#f5f5f5".into(),
        surface: "#ffffff".into(),
        text: "#1f2328".into(),
    }));
    let saturated = resolve_palette(Some(&ServerTheme {
        accent: "#ff4d00".into(),
        background: "#120a1a".into(),
        surface: "#21102e".into(),
        text: "#fff4e6".into(),
    }));
    for palette in [Palette::DEFAULT, light, saturated] {
        assert!(
            contrast_ratio(palette.text, palette.selection_fill()) >= 3.0,
            "focus ring contrast on selection in {palette:?}"
        );
        assert!(
            contrast_ratio(palette.text, palette.call_fill()) >= 3.0,
            "focus ring/status contrast on call bar in {palette:?}"
        );
        assert_ne!(
            palette.success(),
            palette.danger(),
            "success and error states stay visually distinct in {palette:?}"
        );
    }
}

#[gpui::test]
fn rendered_compact_empty_channel_and_voice_states_are_explicit(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels.clear();
        state.servers[0].members.clear();
        state.servers[0].chat.voice_presence = Some(HashMap::new());
        cx.notify();
    });
    let window = cx.open_window(size(px(700.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["compact-empty-text", "compact-empty-voice"],
        &["compact-state-text", "compact-state-voice"],
    );
}

#[gpui::test]
fn rendered_dm_failure_state_is_not_shown_as_loading(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].chat.direct.list_loaded = false;
        state.servers[0].chat.direct.list_error = Some("Direct messages failed.".into());
        state.dm_view = true;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["dm-list-error", "dm-error-state", "dm-retry"],
        &["dm-empty-state"],
    );
}

#[gpui::test]
fn rendered_rail_logo_matches_server_tile_size_and_opens_dm(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "dm-view-rail",
            "gpui-tile-0",
            "add-server-rail",
            "settings-open-rail",
        ],
        &[],
    );
    let logo = view.debug_bounds("dm-view-rail").unwrap();
    let tile = view.debug_bounds("gpui-tile-0").unwrap();
    let add = view.debug_bounds("add-server-rail").unwrap();
    assert_eq!(logo.size, tile.size);
    assert_eq!(logo.size, add.size);
    assert_eq!(logo.left(), tile.left());
    click(&mut view, "dm-view-rail");
    state.read_with(cx, |state, _| assert!(state.dm_view));
    click(&mut view, "gpui-tile-0");
    state.read_with(cx, |state, _| assert!(!state.dm_view));
    click(&mut view, "dm-view-rail");
    state.read_with(cx, |state, _| assert!(state.dm_view));
    click(&mut view, "dm-view-rail");
    state.read_with(cx, |state, _| assert!(state.dm_view));
}

#[gpui::test]
fn rendered_compact_rail_keeps_actions_reachable_with_many_servers(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers.extend((1..16).map(|index| {
            server(&Options {
                origin: Origin::parse(&format!("https://server-{index}.example")).unwrap(),
            })
        }));
        cx.notify();
    });
    let window = cx.open_window(size(px(350.0), px(500.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let strip = view.debug_bounds("compact-server-scroll").unwrap();
    assert!(view.debug_bounds("gpui-tile-15").unwrap().right() > strip.right());
    assert!(view.debug_bounds("settings-open-narrow").unwrap().right() <= px(350.0));
    let (before, last) = state.read_with(cx, |state, _| {
        (
            state.server_tile_focus[14].clone(),
            state.server_tile_focus[15].clone(),
        )
    });
    window
        .update(cx, |_, window, cx| window.focus(&before, cx))
        .unwrap();
    view.run_until_parked();
    view.simulate_keystrokes("tab");
    view.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(last))
        })
        .unwrap();
    assert!(view.debug_bounds("gpui-tile-15").unwrap().right() <= strip.right());
    click(&mut view, "settings-open-narrow");
    expect_controls(&mut view, &["settings-dialog"], &[]);
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    click(&mut view, "add-server-narrow");
    expect_controls(&mut view, &["join-card"], &[]);
}

#[gpui::test]
fn rendered_wide_voice_bar_stays_in_content_column(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        let command = state.voice.join(
            origin,
            3,
            "Server".into(),
            VoiceChannel {
                id: "voice-1".into(),
                name: "Lounge".into(),
            },
        );
        let id = match command {
            Command::Voice(_, _, voice::Command::Join { id, .. }) => id,
            _ => unreachable!(),
        };
        state.apply(
            Reply::Voice {
                id,
                update: voice::Update::Connected,
            },
            cx,
        );
        state.call_devices = Some(("Mic A".into(), "Out A".into()));
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(760.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let sidebar = view.debug_bounds("sidebar-scroll").unwrap();
    let members = view.debug_bounds("members-sidebar").unwrap();
    let voice_bar = view.debug_bounds("voice-bar").unwrap();
    assert_eq!(sidebar.bottom(), px(760.0));
    assert_eq!(members.bottom(), px(760.0));
    assert_eq!(voice_bar.top(), px(0.0));
    assert_eq!(voice_bar.left(), px(0.0));
    assert_eq!(voice_bar.right(), px(1100.0));
    assert!(voice_bar.bottom() <= sidebar.top() + px(1.0));
    assert!(voice_bar.bottom() <= members.top() + px(1.0));
}
