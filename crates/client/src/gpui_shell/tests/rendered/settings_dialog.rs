use super::*;

#[gpui::test]
fn rendered_default_theme_switches_between_system_light_and_dark_and_persists(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.show_settings = true;
        state.settings_section = SettingsSection::Account;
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
            "settings-account",
            "default-theme-system",
            "default-theme-light",
            "default-theme-dark",
            "remember-me",
        ],
        &[],
    );
    state.read_with(cx, |state, _| {
        assert_eq!(state.default_theme, DefaultTheme::System);
        // The GPUI test window reports a light system appearance.
        assert_eq!(state.palette(), Palette::LIGHT);
    });
    let has_quad = |view: &mut VisualTestContext, palette: Palette| {
        view.update(|window, _| {
            window
                .painted_quads()
                .iter()
                .any(|quad| quad.background == col(palette.canvas()).into())
        })
    };
    assert!(has_quad(&mut view, Palette::LIGHT));

    click(&mut view, "default-theme-dark");
    assert_eq!(
        state.read_with(cx, |state, _| state.default_theme),
        DefaultTheme::Dark
    );
    assert_eq!(
        state.read_with(cx, |state, _| state.palette()),
        Palette::DARK
    );
    assert_eq!(
        Profile::new(dir.path().to_path_buf())
            .load_default_theme()
            .unwrap_or_else(|_| panic!("saved theme should load")),
        DefaultTheme::Dark
    );
    assert!(has_quad(&mut view, Palette::DARK));

    click(&mut view, "default-theme-light");
    assert_eq!(
        state.read_with(cx, |state, _| state.default_theme),
        DefaultTheme::Light
    );
    assert_eq!(
        Profile::new(dir.path().to_path_buf())
            .load_default_theme()
            .unwrap_or_else(|_| panic!("saved theme should load")),
        DefaultTheme::Light
    );
    assert!(has_quad(&mut view, Palette::LIGHT));

    click(&mut view, "default-theme-system");
    assert_eq!(
        state.read_with(cx, |state, _| state.default_theme),
        DefaultTheme::System
    );
    assert_eq!(
        state.read_with(cx, |state, _| state.palette()),
        Palette::LIGHT
    );
    assert_eq!(
        Profile::new(dir.path().to_path_buf())
            .load_default_theme()
            .unwrap_or_else(|_| panic!("saved theme should load")),
        DefaultTheme::System
    );
    assert!(has_quad(&mut view, Palette::LIGHT));
}

#[gpui::test]
fn rendered_settings_dialog_groups_sections_preserves_state_and_admin_visibility(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.admin_origin = Some(origin);
        state.admin_members = state.servers[0].members.clone();
        state.show_settings = true;
        state.settings_section = SettingsSection::Audio;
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
            "settings-dialog",
            "settings-tab-Account",
            "settings-tab-Audio",
            "settings-tab-Notifications",
            "settings-tab-Shortcuts",
            "noise-toggle",
        ],
        &[
            "settings-tab-Server",
            "remember-me",
            "admin-emote-list",
            "settings-server",
        ],
    );
    let account_tab = view.debug_bounds("settings-tab-Account").unwrap();
    let audio_tab = view.debug_bounds("settings-tab-Audio").unwrap();
    let notifications_tab = view.debug_bounds("settings-tab-Notifications").unwrap();
    let shortcuts_tab = view.debug_bounds("settings-tab-Shortcuts").unwrap();
    assert!(account_tab.top() < audio_tab.top());
    assert!(audio_tab.top() < notifications_tab.top());
    assert!(notifications_tab.top() < shortcuts_tab.top());
    assert_eq!(account_tab.left(), audio_tab.left());

    click(&mut view, "settings-tab-Account");
    expect_controls(
        &mut view,
        &[
            "settings-account",
            "remember-me",
            "avatar-upload",
            "display-name-save",
            "sign-out",
        ],
        &["noise-toggle", "admin-emote-list"],
    );
    state.update(cx, |state, cx| {
        state.display_name_input.update(cx, |input, cx| {
            input.set_content("Draft Name".into(), "Display name".into(), cx)
        });
    });
    click(&mut view, "settings-tab-Audio");
    click(&mut view, "settings-tab-Account");
    state.read_with(cx, |state, cx| {
        assert_eq!(state.display_name_input.read(cx).value(), "Draft Name");
    });
    state.update(cx, |state, cx| {
        state.appearance_error = Some((
            state.servers[0].origin.clone(),
            AppearanceKind::Avatar,
            "Avatar too large".into(),
        ));
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &["avatar-error"], &["server-theme-error"]);
    click(&mut view, "settings-close");
    expect_controls(
        &mut view,
        &["open-server-settings"],
        &["settings-dialog", "settings-tab-Server"],
    );
    click(&mut view, "open-server-settings");
    expect_controls(
        &mut view,
        &["settings-dialog", "settings-server"],
        &[
            "avatar-error",
            "server-theme-error",
            "settings-tab-Account",
            "settings-tab-Audio",
            "settings-tab-Notifications",
            "settings-tab-Shortcuts",
            "settings-tab-Server",
        ],
    );
    state.update(cx, |state, cx| {
        state.appearance_error = Some((
            state.servers[0].origin.clone(),
            AppearanceKind::Theme,
            "Theme rejected".into(),
        ));
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &["server-theme-error"], &["avatar-error"]);
    state.update(cx, |state, cx| {
        state.appearance_error = None;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-server",
            "server-icon-upload",
            "theme-apply",
            "attachment-limits-save",
            "admin-emote-list",
            "admin-refresh",
            "admin-remove-bob",
        ],
        &["remember-me", "noise-toggle"],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        state.admin_origin = None;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-tab-Account",
            "settings-tab-Audio",
            "settings-tab-Notifications",
            "settings-tab-Shortcuts",
            "remember-me",
        ],
        &[
            "settings-tab-Server",
            "settings-server",
            "admin-emote-list",
            "server-icon-upload",
        ],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.settings_section = SettingsSection::Notifications;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-tab-Shortcuts",
            "settings-notifications",
            "notifications-server-0-all",
            "notifications-server-0-mentions-dms",
            "notifications-server-0-muted",
        ],
        &["settings-server", "remember-me", "noise-toggle"],
    );
}

#[gpui::test]
fn rendered_server_address_is_visible_editable_and_migrates_local_state(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let old_address = origin.as_str().trim_end_matches('/').to_owned();
    let new_origin = Origin::parse("https://new-address.example").unwrap();
    let old_draft = format!("{}|general", origin.as_str());
    let new_draft = format!("{}|general", new_origin.as_str());
    let old_read = format!("{}|channel|general", origin.as_str());
    let new_read = format!("{}|channel|general", new_origin.as_str());
    let old_gain = crate::audio::gain_key(origin.as_str(), "member-1");
    let new_gain = crate::audio::gain_key(new_origin.as_str(), "member-1");
    state.update(cx, |state, cx| {
        state.show_settings = true;
        state.settings_section = SettingsSection::Account;
        state.drafts.insert(old_draft.clone(), "keep me".into());
        state.legacy_channel_reads.insert(old_read.clone(), 42);
        state.member_gains.insert(old_gain.clone(), 0.5);
        let mut preferences = state.notifications.preferences().clone();
        preferences.set_server_level(&origin, NotificationLevel::Muted);
        state.notifications.set_preferences(preferences);
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["server-address-input", "server-address-save"],
        &["server-address-error", "server-address-busy"],
    );
    while commands.try_recv().is_ok() {}
    state.read_with(cx, |state, cx| {
        assert_eq!(state.server_address_input.read(cx).value(), old_address);
    });

    state.update(cx, |state, cx| {
        state.server_address_input.update(cx, |input, cx| {
            input.set_content("not a url".into(), "https://voice.example.com".into(), cx)
        });
        cx.notify();
    });
    click(&mut view, "server-address-save");
    expect_controls(&mut view, &["server-address-error"], &[]);
    assert!(commands.try_recv().is_err());

    state.update(cx, |state, cx| {
        state.server_address_input.update(cx, |input, cx| {
            input.set_content(
                "https://new-address.example".into(),
                "https://voice.example.com".into(),
                cx,
            )
        });
        cx.notify();
    });
    click(&mut view, "server-address-save");
    match commands.try_recv() {
        Ok(Command::ChangeServerAddress {
            origin: requested,
            new_origin: requested_new,
        }) => {
            assert!(requested == origin);
            assert!(requested_new == new_origin);
        }
        _ => panic!("expected ChangeServerAddress command"),
    }
    expect_controls(
        &mut view,
        &["server-address-busy"],
        &["server-address-error"],
    );

    state.update(cx, |state, cx| {
        state.apply(
            Reply::ServerAddressChangeFailed {
                origin: origin.clone(),
                error: "The new address is unreachable.".into(),
            },
            cx,
        );
    });
    expect_controls(
        &mut view,
        &["server-address-error"],
        &["server-address-busy"],
    );
    assert!(state.read_with(cx, |state, _| state.servers[0].origin.clone()) == origin);

    state.update(cx, |state, cx| {
        state.apply(
            Reply::ServerAddressChanged {
                origin: origin.clone(),
                new_origin: new_origin.clone(),
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, cx| {
        let server = &state.servers[0];
        assert!(server.origin == new_origin);
        assert!(server.signed_out);
        assert!(server.membership.is_none());
        assert!(server.channels.is_empty());
        assert!(server.chat.conversation.is_none());
        assert_eq!(
            state.server_address_input.read(cx).value(),
            "https://new-address.example"
        );
        assert_eq!(
            state.drafts.get(&new_draft).map(String::as_str),
            Some("keep me")
        );
        assert!(!state.drafts.contains_key(&old_draft));
        assert_eq!(state.legacy_channel_reads.get(&new_read), Some(&42));
        assert!(!state.legacy_channel_reads.contains_key(&old_read));
        assert_eq!(state.member_gains.get(&new_gain), Some(&0.5));
        assert!(!state.member_gains.contains_key(&old_gain));
        assert_eq!(
            state.notifications.preferences().server_level(&new_origin),
            NotificationLevel::Muted
        );
        assert!(state.server_address_error.is_none());
    });
    let saved_reads: HashMap<String, i64> =
        serde_json::from_slice(&std::fs::read(dir.path().join("channel-reads.json")).unwrap())
            .unwrap();
    assert_eq!(saved_reads.get(&new_read), Some(&42));
    let saved_drafts: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert_eq!(
        saved_drafts.get(&new_draft).map(String::as_str),
        Some("keep me")
    );
    expect_controls(
        &mut view,
        &["server-address-input"],
        &["server-address-error"],
    );
}

#[gpui::test]
fn rendered_settings_dialog_compact_navigation_stays_inside_window(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.show_settings = true;
        state.settings_section = SettingsSection::Account;
        cx.notify();
    });
    let window = cx.open_window(size(px(700.0), px(600.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let dialog = view.debug_bounds("settings-dialog").unwrap();
    assert!(dialog.left() >= px(0.0) && dialog.top() >= px(0.0));
    assert!(dialog.right() <= px(700.0) && dialog.bottom() <= px(600.0));
    for id in [
        "settings-tab-Account",
        "settings-tab-Audio",
        "settings-tab-Notifications",
        "settings-tab-Shortcuts",
    ] {
        let tab = view.debug_bounds(id).unwrap();
        assert!(tab.left() >= dialog.left() && tab.right() <= dialog.right());
        assert!(tab.top() >= dialog.top() && tab.bottom() <= dialog.bottom());
    }
    let account_tab = view.debug_bounds("settings-tab-Account").unwrap();
    let audio_tab = view.debug_bounds("settings-tab-Audio").unwrap();
    assert!(account_tab.left() < audio_tab.left());
    assert_eq!(account_tab.top(), audio_tab.top());
    let remember = view.debug_bounds("remember-me").unwrap();
    assert!(remember.left() >= dialog.left() && remember.right() <= dialog.right());
    let scroll = view.debug_bounds("settings-scroll").unwrap();
    assert!(scroll.size.width > px(0.0) && scroll.right() <= dialog.right());
    click(&mut view, "settings-close");
    click(&mut view, "open-server-settings");
    expect_controls(
        &mut view,
        &["settings-server", "server-icon-upload", "settings-scroll"],
        &[
            "remember-me",
            "settings-tab-Account",
            "settings-tab-Audio",
            "settings-tab-Notifications",
            "settings-tab-Shortcuts",
        ],
    );
    let server_dialog = view.debug_bounds("settings-dialog").unwrap();
    assert!(
        server_dialog.left() >= px(0.0) && server_dialog.right() <= px(700.0),
        "compact server settings escaped the dialog"
    );
    let accent = view.debug_bounds("theme-accent-input").unwrap();
    let background = view.debug_bounds("theme-background-input").unwrap();
    let clear = view.debug_bounds("theme-clear").unwrap();
    let apply = view.debug_bounds("theme-apply").unwrap();
    assert!(accent.left() > server_dialog.left());
    assert!(background.right() < server_dialog.right());
    assert_eq!(accent.top(), background.top());
    assert!(accent.right() < background.left(), "theme inputs overlap");
    assert_eq!(apply.top(), clear.top());
    assert!(apply.right() < clear.left() && clear.right() < server_dialog.right());

    settings_click(&mut view, &state, "theme-accent-input");
    view.simulate_keystrokes("tab");
    view.run_until_parked();
    let background_focus = state.read_with(cx, |state, app| {
        state.theme_background.read(app).focus_handle(app)
    });
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(background_focus))
        })
        .unwrap();
}

#[gpui::test]
fn rendered_settings_sign_out_confirms_and_reports_errors(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.show_settings = true;
        state.settings_section = SettingsSection::Account;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}

    expect_controls(
        &mut view,
        &["sign-out"],
        &["sign-out-confirm", "sign-out-cancel", "sign-out-error"],
    );
    settings_click(&mut view, &state, "sign-out");
    expect_controls(
        &mut view,
        &["sign-out-confirm", "sign-out-cancel"],
        &["sign-out"],
    );
    settings_click(&mut view, &state, "sign-out-cancel");
    expect_controls(
        &mut view,
        &["sign-out"],
        &["sign-out-confirm", "sign-out-cancel"],
    );
    assert!(commands.try_recv().is_err());

    settings_click(&mut view, &state, "sign-out");
    settings_click(&mut view, &state, "sign-out-confirm");
    expect_controls(
        &mut view,
        &["sign-out-pending"],
        &["sign-out", "sign-out-confirm", "sign-out-cancel"],
    );
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::SignOut(replied)) if replied == origin
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::SignedOut {
                origin: origin.clone(),
                cleared: false,
            },
            cx,
        );
        state
            .settings_scroll
            .set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    });
    view.run_until_parked();
    assert!(state.read_with(cx, |state, _| state.sign_out_error.is_some()));
    settings_scroll_to(&mut view, &state, "sign-out-error");
    expect_controls(
        &mut view,
        &["sign-out-error", "sign-out"],
        &["sign-out-confirm"],
    );

    settings_click(&mut view, &state, "sign-out");
    settings_click(&mut view, &state, "sign-out-confirm");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::SignOut(replied)) if replied == origin
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::SignedOut {
                origin: origin.clone(),
                cleared: true,
            },
            cx,
        );
        state
            .settings_scroll
            .set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["settings-sign-in"],
        &["sign-out", "sign-out-error"],
    );
    state.read_with(cx, |state, _| {
        assert!(state.servers[0].signed_out);
        assert!(state.servers[0].membership.is_none());
    });
    settings_click(&mut view, &state, "settings-sign-in");
    state.read_with(cx, |state, _| {
        assert!(!state.show_settings);
        assert!(state.show_join);
        assert!(state.join_mode == JoinMode::SignIn);
    });
    view.update(|window, cx| {
        let expected = state.read(cx).join_username.read(cx).focus_handle(cx);
        assert_eq!(window.focused(cx), Some(expected));
    });
}

#[gpui::test]
fn rendered_settings_leave_server_confirms_reports_errors_and_removes_it(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.show_settings = true;
        state.settings_section = SettingsSection::Account;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}

    settings_click(&mut view, &state, "leave-server-0");
    expect_controls(
        &mut view,
        &["leave-server-confirm-0", "leave-server-cancel-0"],
        &["leave-server-0"],
    );
    assert!(commands.try_recv().is_err());
    settings_click(&mut view, &state, "leave-server-cancel-0");
    expect_controls(
        &mut view,
        &["leave-server-0"],
        &["leave-server-confirm-0", "leave-server-cancel-0"],
    );

    settings_click(&mut view, &state, "leave-server-0");
    settings_click(&mut view, &state, "leave-server-confirm-0");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Leave(replied)) if replied == origin
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::LeaveFailed {
                origin: origin.clone(),
                error: ApiError::ConnectionFailed,
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    settings_scroll_to(&mut view, &state, "leave-error");
    expect_controls(
        &mut view,
        &["leave-error", "leave-server-0"],
        &["leave-server-confirm-0"],
    );

    settings_click(&mut view, &state, "leave-server-0");
    settings_click(&mut view, &state, "leave-server-confirm-0");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Leave(replied)) if replied == origin
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::Left {
                origin: origin.clone(),
                cleared: true,
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.servers.is_empty());
        assert!(state.show_join);
        assert!(!state.show_settings);
    });
}

#[gpui::test]
fn rendered_settings_admin_member_remove_requires_confirmation(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        state.admin_origin = Some(origin.clone());
        state.admin_members = state.servers[0].members.clone();
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}

    settings_click(&mut view, &state, "admin-remove-bob");
    expect_controls(
        &mut view,
        &["admin-remove-confirm-bob", "admin-remove-cancel-bob"],
        &["admin-remove-bob"],
    );
    assert!(commands.try_recv().is_err());
    settings_click(&mut view, &state, "admin-remove-cancel-bob");
    expect_controls(
        &mut view,
        &["admin-remove-bob"],
        &["admin-remove-confirm-bob", "admin-remove-cancel-bob"],
    );
    settings_click(&mut view, &state, "admin-remove-bob");
    settings_click(&mut view, &state, "admin-remove-confirm-bob");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Admin(replied, AdminAction::Remove(id)))
            if replied == origin && id == "bob"
    ));
}

#[gpui::test]
fn rendered_settings_admin_creates_invite_and_copies_code(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        state.admin_origin = Some(origin.clone());
        state.admin_members = state.servers[0].members.clone();
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}

    expect_controls(
        &mut view,
        &[
            "admin-invite-create",
            "admin-invite-hours-1",
            "admin-invite-hours-24",
            "admin-invite-hours-168",
            "admin-invite-hours-720",
        ],
        &["admin-invite-created", "admin-invite-error"],
    );
    settings_click(&mut view, &state, "admin-invite-hours-168");
    settings_click(&mut view, &state, "admin-invite-create");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Admin(replied, AdminAction::CreateInvite { expires_in_hours: 168 }))
            if replied == origin
    ));
    state.read_with(cx, |state, _| {
        assert!(state.admin_invite_busy.is_some());
    });
    settings_click(&mut view, &state, "admin-invite-create");
    assert!(commands.try_recv().is_err());

    let invite = CreatedInvite {
        id: "invite-1".to_owned(),
        code: "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ".to_owned(),
        expires_in_hours: 168,
    };
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::Invite(invite.clone()),
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "admin-invite-created",
            "admin-invite-code",
            "admin-invite-copy",
            "admin-invite-dismiss",
        ],
        &["admin-invite-error"],
    );
    state.read_with(cx, |state, _| {
        assert!(state.admin_invite_busy.is_none());
        assert_eq!(
            state
                .admin_invite
                .as_ref()
                .map(|issued| issued.code.as_str()),
            Some(invite.code.as_str())
        );
    });
    settings_click(&mut view, &state, "admin-invite-copy");
    view.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some(invite.code.clone())
    );
    settings_click(&mut view, &state, "admin-invite-dismiss");
    expect_controls(
        &mut view,
        &[],
        &["admin-invite-created", "admin-invite-code"],
    );

    settings_click(&mut view, &state, "admin-invite-create");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Admin(
            _,
            AdminAction::CreateInvite {
                expires_in_hours: 168
            }
        ))
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminInviteFailed {
                origin: origin.clone(),
                error: ApiError::TimedOut,
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["admin-invite-error"],
        &["admin-invite-created"],
    );
    state.read_with(cx, |state, _| {
        assert!(state.admin_invite_busy.is_none());
        assert_eq!(
            state.admin_invite_error.as_deref(),
            Some(ApiError::TimedOut.message())
        );
    });

    // A revoked admin is returned to Account and all invite state is cleared.
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminInviteFailed {
                origin: origin.clone(),
                error: ApiError::AdminRequired,
            },
            cx,
        );
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["settings-account"],
        &[
            "settings-server",
            "admin-invite-create",
            "admin-invite-created",
            "admin-invite-error",
        ],
    );
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::FetchHome(replied)) if replied == origin
    ));
    state.read_with(cx, |state, _| {
        assert!(state.admin_origin.is_none());
        assert!(state.admin_invite_busy.is_none());
        assert!(state.admin_invite.is_none());
        assert!(state.admin_invite_error.is_none());
        assert_eq!(state.admin_invite_hours, 24);
        assert!(state.admin_denied_origin.as_ref() == Some(&origin));
    });
}

#[gpui::test]
fn rendered_settings_escape_and_close_restore_focus_to_opener(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "settings-open-rail");
    assert!(state.read_with(cx, |state, _| state.show_settings));
    let opener = state.read_with(cx, |state, _| state.settings_return_focus.clone());
    let opener = opener.expect("settings opener focus should be captured");
    view.update(|window, cx| {
        let settings_focus = state.read(cx).settings_focus.clone();
        assert_eq!(window.focused(cx), Some(settings_focus));
    });
    for _ in 0..40 {
        view.simulate_keystrokes("tab");
        view.update(|window, cx| {
            let settings_focus = state.read(cx).settings_focus.clone();
            let focused = window
                .focused(cx)
                .expect("Tab should focus a dialog control");
            assert!(
                focused == settings_focus || settings_focus.contains(&focused, window),
                "Tab escaped the settings dialog"
            );
        });
    }
    for _ in 0..40 {
        view.simulate_keystrokes("shift-tab");
        view.update(|window, cx| {
            let settings_focus = state.read(cx).settings_focus.clone();
            let focused = window
                .focused(cx)
                .expect("Shift+Tab should focus a dialog control");
            assert!(
                focused == settings_focus || settings_focus.contains(&focused, window),
                "Shift+Tab escaped the settings dialog"
            );
        });
    }
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    assert!(!state.read_with(cx, |state, _| state.show_settings));
    view.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(opener.clone()));
    });

    click(&mut view, "settings-open-rail");
    assert!(state.read_with(cx, |state, _| state.show_settings));
    let opener = state
        .read_with(cx, |state, _| state.settings_return_focus.clone())
        .unwrap();
    click(&mut view, "settings-close");
    assert!(!state.read_with(cx, |state, _| state.show_settings));
    view.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(opener));
    });
}

#[gpui::test]
fn rendered_admin_channel_management_actions_and_errors(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.admin_origin = Some(origin.clone());
        state.admin_channels_loaded = true;
        state.admin_channels = vec![
            text_channel("general", "General", false),
            Channel {
                id: "voice".into(),
                name: "Lounge".into(),
                kind: ChannelKind::Voice,
                archived: true,
            },
        ];
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(900.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-server",
            "admin-channel-create",
            "admin-channel-kind-text",
            "admin-channel-kind-voice",
            "admin-channel-row-general",
            "admin-channel-row-voice",
            "admin-channel-rename-general",
            "admin-channel-archive-general",
            "admin-channel-restore-voice",
        ],
        &[],
    );
    while commands.try_recv().is_ok() {}

    // Validation rejects an empty name inline without sending a request.
    settings_click(&mut view, &state, "admin-channel-kind-voice");
    state.update(cx, |state, cx| {
        state.admin_channel_create_name.update(cx, |input, cx| {
            input.set_content("   ".into(), "New channel name".into(), cx)
        });
    });
    view.run_until_parked();
    settings_click(&mut view, &state, "admin-channel-create");
    assert!(commands.try_recv().is_err());
    state.read_with(cx, |state, _| {
        assert_eq!(state.admin_channel_create_kind, ChannelKind::Voice);
        assert!(state.admin_channel_error.is_some());
        assert!(state.admin_channel_busy.is_none());
    });
    view.run_until_parked();
    assert!(view.debug_bounds("admin-channel-error").is_some());

    // Creating disables duplicate requests until the reply lands, then clears input.
    state.update(cx, |state, cx| {
        state.admin_channel_create_name.update(cx, |input, cx| {
            input.set_content("  New Voice  ".into(), "New channel name".into(), cx)
        });
    });
    view.run_until_parked();
    settings_click(&mut view, &state, "admin-channel-create");
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::CreateChannel { name, kind })) => {
            assert_eq!(name, "New Voice");
            assert_eq!(kind, ChannelKind::Voice);
        }
        _ => panic!("expected create channel command"),
    }
    state.read_with(cx, |state, _| assert!(state.admin_channel_busy.is_some()));
    settings_click(&mut view, &state, "admin-channel-create");
    assert!(commands.try_recv().is_err());
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::Channel(Channel {
                    id: "new".into(),
                    name: "New Voice".into(),
                    kind: ChannelKind::Voice,
                    archived: false,
                }),
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.admin_channel_busy.is_none());
        assert!(
            state
                .admin_channels
                .iter()
                .any(|channel| channel.id == "new")
        );
    });
    let create_cleared = state.read_with(cx, |state, app| {
        state.admin_channel_create_name.read(app).value().is_empty()
    });
    assert!(create_cleared);

    // Archive requires confirmation before sending.
    settings_click(&mut view, &state, "admin-channel-archive-general");
    assert!(commands.try_recv().is_err());
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "admin-channel-archive-confirm-general",
            "admin-channel-archive-cancel-general",
        ],
        &["admin-channel-archive-general"],
    );
    settings_click(&mut view, &state, "admin-channel-archive-confirm-general");
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::ArchiveChannel(id))) => assert_eq!(id, "general"),
        _ => panic!("expected archive channel command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::Channel(Channel {
                    id: "general".into(),
                    name: "General".into(),
                    kind: ChannelKind::Text,
                    archived: true,
                }),
            },
            cx,
        );
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["admin-channel-restore-general"],
        &[
            "admin-channel-archive-general",
            "admin-channel-archive-confirm-general",
        ],
    );

    // Rename edits inline and sends the trimmed name.
    settings_click(&mut view, &state, "admin-channel-rename-general");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "admin-channel-rename-input",
            "admin-channel-rename-save",
            "admin-channel-rename-cancel",
        ],
        &["admin-channel-rename-general"],
    );
    state.update(cx, |state, cx| {
        state.admin_channel_rename_input.update(cx, |input, cx| {
            input.set_content("  Lobby  ".into(), "Channel name".into(), cx)
        });
    });
    view.run_until_parked();
    settings_click(&mut view, &state, "admin-channel-rename-save");
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::RenameChannel { id, name })) => {
            assert_eq!(id, "general");
            assert_eq!(name, "Lobby");
        }
        _ => panic!("expected rename channel command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::Channel(Channel {
                    id: "general".into(),
                    name: "Lobby".into(),
                    kind: ChannelKind::Text,
                    archived: true,
                }),
            },
            cx,
        );
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "admin-channel-restore-general",
            "admin-channel-rename-general",
        ],
        &["admin-channel-rename-input"],
    );

    // Restore sends the archived channel id.
    settings_click(&mut view, &state, "admin-channel-restore-voice");
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::RestoreChannel(id))) => assert_eq!(id, "voice"),
        _ => panic!("expected restore channel command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminChannelFailed {
                origin: origin.clone(),
                error: crate::api::ChannelError::Rejected("No channel has that ID.".into()),
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.admin_channel_busy.is_none());
        assert_eq!(
            state.admin_channel_error.as_deref(),
            Some("No channel has that ID.")
        );
    });
    state.update(&mut view.cx, |state, cx| {
        state
            .settings_scroll
            .set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("admin-channel-error").is_some());

    // The admin section disappears when membership loses admin.
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        state.admin_origin = None;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["settings-tab-Account"],
        &[
            "settings-server",
            "admin-channel-create",
            "admin-channel-row-general",
        ],
    );
}

#[gpui::test]
fn admin_channel_actions_wait_for_initial_load_and_apply_live_updates(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.admin_origin = Some(origin.clone());
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        state.admin_channel_create_name.update(cx, |input, cx| {
            input.set_content("lobby".into(), "New channel name".into(), cx)
        });
        state.submit_admin_channel_create(cx);
    });
    while commands.try_recv().is_ok() {}
    state.update(cx, |state, cx| {
        state.submit_admin_channel_create(cx);
        assert!(state.admin_channel_locked());
        assert!(state.admin_channel_busy.is_none());
        assert!(state.admin_channel_error.is_none());
    });
    assert!(commands.try_recv().is_err());

    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminChannelFailed {
                origin: origin.clone(),
                error: crate::api::ChannelError::Rejected("Could not load channels.".into()),
            },
            cx,
        );
        assert!(!state.admin_channels_loaded);
        assert!(state.admin_channel_error.is_some());
        state.retry_admin_channels(cx);
        assert!(state.admin_channel_error.is_none());
    });
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::Channels)) => {}
        _ => panic!("expected retry channels request"),
    }

    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::Channels(vec![
                    text_channel("voice", "Voice", false),
                    text_channel("general", "General", false),
                ]),
            },
            cx,
        );
    });
    assert!(!state.read_with(cx, |state, _| state.admin_channel_locked()));
    let ordered: Vec<String> = state.read_with(cx, |state, _| {
        state
            .admin_channels
            .iter()
            .map(|channel| channel.id.clone())
            .collect()
    });
    assert_eq!(ordered, vec!["general", "voice"]);

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Channels {
                channels: vec![
                    text_channel("general", "General", false),
                    text_channel("voice", "Voice", true),
                    text_channel("remote", "Remote", false),
                ],
            },
            cx,
        );
    });
    let live: Vec<(String, bool)> = state.read_with(cx, |state, _| {
        state
            .admin_channels
            .iter()
            .map(|channel| (channel.id.clone(), channel.archived))
            .collect()
    });
    assert_eq!(
        live,
        vec![
            ("general".to_owned(), false),
            ("remote".to_owned(), false),
            ("voice".to_owned(), true),
        ]
    );
}

fn release_manifest_fixture(version: &str) -> update::ReleaseManifest {
    update::ReleaseManifest {
        version: version.to_owned(),
        tag: Some(format!("v{version}")),
        released_at: Some("2026-12-24T12:00:00Z".to_owned()),
        release_url: Some(format!(
            "https://github.com/owner/voice/releases/tag/v{version}"
        )),
        update: update::ReleaseLinks {
            feed_url: Some(
                "https://github.com/owner/voice/releases/latest/download/voice-update.json".into(),
            ),
            appcast_url: Some(
                "https://github.com/owner/voice/releases/latest/download/appcast.xml".into(),
            ),
            manifest_url: Some(
                "https://github.com/owner/voice/releases/latest/download/releases.json".into(),
            ),
        },
        server: update::ReleaseServer {
            version: version.to_owned(),
            image: Some("ghcr.io/owner/voice-server".into()),
            minimum_client_protocol: Some(1),
            minimum_client_version: Some("0.7.0".into()),
        },
    }
}

fn server_version_fixture(version: &str) -> ServerVersion {
    ServerVersion {
        server_version: version.to_owned(),
        protocol_version: 1,
        minimum_client_protocol: 1,
        minimum_client_version: "0.7.0".into(),
        build: Some("abc123".into()),
    }
}

#[gpui::test]
fn rendered_server_settings_shows_admin_release_status_and_updates(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    update::save_cached_release_manifest(dir.path(), &release_manifest_fixture("0.8.0")).unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state
            .server_versions
            .insert(origin.clone(), server_version_fixture("0.7.0"));
        state.release_config = Some(update::ReleaseConfig {
            url: "https://github.com/owner/voice/releases/latest/download/releases.json".into(),
        });
        assert_eq!(
            state
                .release_manifest
                .as_ref()
                .map(|manifest| manifest.server_version()),
            Some("0.8.0")
        );
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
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
            "settings-server-release",
            "settings-server-latest-release",
            "server-release-update-available",
            "server-release-refresh",
            "server-update-guide",
        ],
        &["server-release-up-to-date", "server-release-error"],
    );
    click(&mut view, "server-update-guide");
    assert_eq!(
        view.cx.opened_url().as_deref(),
        Some("https://github.com/owner/voice/blob/main/docs/self-hosting.md#update-the-server")
    );

    state.update(cx, |state, cx| {
        state
            .server_versions
            .insert(origin.clone(), server_version_fixture("0.8.0"));
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["server-release-up-to-date"],
        &["server-release-update-available", "server-update-guide"],
    );

    state.update(cx, |state, cx| {
        state
            .server_versions
            .insert(origin.clone(), server_version_fixture("0.9.0"));
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["server-release-newer-than-latest"],
        &["server-release-up-date", "server-release-up-to-date"],
    );

    state.update(cx, |state, cx| {
        state.server_versions.remove(&origin);
        state.release_manifest_error = Some("Could not reach the release manifest.".into());
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "server-release-unavailable",
            "server-release-error",
            "server-release-refresh",
        ],
        &["server-release-update-available"],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        state.settings_section = SettingsSection::Server;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[],
        &[
            "settings-server-release",
            "server-release-refresh",
            "server-update-guide",
            "settings-tab-Server",
        ],
    );
}

#[gpui::test]
fn rendered_server_release_status_fits_compact_window(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    update::save_cached_release_manifest(dir.path(), &release_manifest_fixture("0.8.0")).unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state
            .server_versions
            .insert(origin, server_version_fixture("0.7.0"));
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        cx.notify();
    });
    let window = cx.open_window(size(px(700.0), px(600.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-dialog",
            "settings-server-release",
            "server-release-update-available",
        ],
        &[],
    );
    settings_scroll_to(&mut view, &state, "settings-server-release");
    let dialog = view.debug_bounds("settings-dialog").unwrap();
    let release = view.debug_bounds("settings-server-release").unwrap();
    assert!(release.left() >= dialog.left() && release.right() <= dialog.right());
    assert!(release.top() >= dialog.top() && release.bottom() <= dialog.bottom());
}

#[gpui::test]
fn rendered_compatibility_errors_offer_role_specific_update_guides(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.release_config = Some(update::ReleaseConfig {
            url: "https://github.com/owner/voice/releases/latest/download/releases.json".into(),
        });
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.apply(
            Reply::HomeLoaded {
                origin: origin.clone(),
                result: Err(ApiError::Compatibility {
                    message: "This server is Voice 0.7.0, but this client is Voice 0.8.0 (protocol 2). Ask the host to update the server.".into(),
                    action: CompatibilityAction::UpdateServer,
                }),
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "server-unavailable-message",
            "compatibility-server-instructions",
            "compatibility-server-guide",
        ],
        &[
            "compatibility-client-guide",
            "compatibility-member-instructions",
        ],
    );
    click(&mut view, "compatibility-server-guide");
    assert_eq!(
        view.cx.opened_url().as_deref(),
        Some("https://github.com/owner/voice/blob/main/docs/self-hosting.md#update-the-server")
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        state.apply(
            Reply::HomeLoaded {
                origin: origin.clone(),
                result: Err(ApiError::Compatibility {
                    message: "This server is Voice 0.7.0, but this client is Voice 0.8.0 (protocol 2). Ask the host to update the server.".into(),
                    action: CompatibilityAction::UpdateServer,
                }),
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["compatibility-member-instructions"],
        &["compatibility-server-guide", "compatibility-client-guide"],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.apply(
            Reply::HomeLoaded {
                origin,
                result: Err(ApiError::Compatibility {
                    message:
                        "This server requires Voice 0.8.0 or newer. Update Voice before continuing."
                            .into(),
                    action: CompatibilityAction::UpdateClient,
                }),
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "compatibility-client-instructions",
            "compatibility-client-guide",
        ],
        &[
            "compatibility-server-guide",
            "compatibility-member-instructions",
        ],
    );
    click(&mut view, "compatibility-client-guide");
    assert_eq!(
        view.cx.opened_url().as_deref(),
        Some(
            "https://github.com/owner/voice/blob/main/docs/release-updates.md#enabling-client-updates"
        )
    );
}
