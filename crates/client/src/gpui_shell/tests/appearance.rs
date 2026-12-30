use super::*;
use crate::api::AppearanceError;
use crate::worker::AppearanceResult;

#[gpui::test]
fn appearance_commands_and_replies_update_state(cx: &mut gpui::TestAppContext) {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = cx.new(|cx| {
        ShellState::new(
            sender,
            AudioSettings::default(),
            false,
            PathBuf::new(),
            HashMap::new(),
            cx,
        )
    });
    let origin = Origin::parse("https://voice.example.com").unwrap();
    state.update(cx, |state, cx| {
        assert_eq!(state.theme_accent.read(cx).value(), "#96a0ff");
        state.send_appearance(
            origin.clone(),
            AppearanceAction::SetTheme(ServerTheme {
                accent: "#ff8800".into(),
                background: "#101010".into(),
                surface: "#202020".into(),
                text: "#eeeeee".into(),
            }),
            cx,
        );
        assert!(state.appearance_busy.is_some());
        state.send_appearance(origin.clone(), AppearanceAction::RemoveAvatar, cx);
    });
    match receiver.try_recv() {
        Ok(Command::Appearance(command_origin, AppearanceAction::SetTheme(theme))) => {
            assert!(command_origin == origin);
            assert_eq!(theme.accent, "#ff8800");
        }
        _ => panic!("expected appearance command"),
    }
    assert!(
        receiver.try_recv().is_err(),
        "busy state must drop duplicates"
    );
    state.update(cx, |state, cx| {
        state.apply(
            Reply::Appearance {
                origin: origin.clone(),
                action: AppearanceKind::Theme,
                result: Ok(AppearanceResult::ThemeCleared),
            },
            cx,
        );
        assert!(state.appearance_busy.is_none());
        assert_eq!(
            state.appearance_notice.as_ref().map(|(o, kind, notice)| {
                (
                    o == &origin,
                    *kind == AppearanceKind::Theme,
                    notice.as_str(),
                )
            }),
            Some((true, true, "Server theme applied."))
        );
        state.send_appearance(origin.clone(), AppearanceAction::UploadAvatar(vec![1]), cx);
        state.apply(
            Reply::Appearance {
                origin: origin.clone(),
                action: AppearanceKind::Avatar,
                result: Err(AppearanceError::Rejected(
                    "That image is too large (1024x1024 limit).".into(),
                )),
            },
            cx,
        );
        assert!(state.appearance_busy.is_none());
        assert_eq!(
            state.appearance_error.as_ref().map(|(o, kind, error)| {
                (
                    o == &origin,
                    *kind == AppearanceKind::Avatar,
                    error.as_str(),
                )
            }),
            Some((true, true, "That image is too large (1024x1024 limit)."))
        );
    });
}

#[gpui::test]
fn admin_attachment_limits_form_parses_and_emits_setting(cx: &mut gpui::TestAppContext) {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = cx.new(|cx| {
        ShellState::new(
            sender,
            AudioSettings::default(),
            false,
            PathBuf::new(),
            HashMap::new(),
            cx,
        )
    });
    let origin = Origin::parse("https://voice.example.com").unwrap();
    state.update(cx, |state, cx| {
        state.servers.push(ShellServer {
            origin: origin.clone(),
            emotes: Vec::new(),
            name: Some("Server".into()),
            theme: None,
            server_icon: None,
            channels: Vec::new(),
            members: Vec::new(),
            membership: Some(Membership {
                id: "me".into(),
                display_name: "Me".into(),
                username: Some("me".into()),
                is_admin: true,
                avatar: None,
            }),
            self_id: "me".into(),
            generation: 0,
            upload_max_bytes: 8 * MIB,
            message_max_bytes: 4096,
            signed_out: false,
            removed: None,
            unavailable: None,
            chat: ChatData::default(),
        });
        state.selected = Some(0);
        state.admin_origin = Some(origin.clone());
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::AttachmentLimits(AttachmentSettings {
                    upload_max_bytes: 16 * MIB,
                    storage_max_bytes: 512 * MIB,
                    message_max_bytes: 4096,
                }),
            },
            cx,
        );
        assert_eq!(state.attachment_upload_limit.read(cx).value(), "16");
        assert_eq!(state.attachment_storage_limit.read(cx).value(), "512");
        assert_eq!(state.servers[0].upload_max_bytes, 16 * MIB);
        assert!(state.admin_attachment_limits_for.as_ref() == Some(&origin));
        assert!(state.admin_attachment_notice.is_none());
        assert_eq!(format_limit_mib(1024 * 1024 + 512 * 1024), "1.5");
        assert_eq!(parse_limit_mib("1.5"), Ok(1024 * 1024 + 512 * 1024));
        state.attachment_upload_limit.update(cx, |input, cx| {
            input.set_content("32".into(), String::new(), cx)
        });
        state.attachment_storage_limit.update(cx, |input, cx| {
            input.set_content("1.5".into(), String::new(), cx)
        });
        state.submit_attachment_limits(origin.clone(), cx);
    });
    match receiver.try_recv() {
        Ok(Command::Admin(command_origin, AdminAction::SetAttachmentLimits(settings))) => {
            assert!(command_origin == origin);
            assert_eq!(settings.upload_max_bytes, 32 * MIB);
            assert_eq!(settings.storage_max_bytes, 1024 * 1024 + 512 * 1024);
        }
        _ => panic!("expected attachment limit update command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::AttachmentLimits(AttachmentSettings {
                    upload_max_bytes: 32 * MIB,
                    storage_max_bytes: MIB + MIB / 2,
                    message_max_bytes: 4096,
                }),
            },
            cx,
        );
        assert_eq!(
            state.admin_attachment_notice.as_deref(),
            Some("Attachment limits saved.")
        );
        assert_eq!(state.servers[0].upload_max_bytes, 32 * MIB);
        state.attachment_upload_limit.update(cx, |input, cx| {
            input.set_content("0.0001".into(), String::new(), cx)
        });
        state.submit_attachment_limits(origin, cx);
        assert_eq!(
            state.admin_attachment_error.as_deref(),
            Some("Upload limit must be between 1024 bytes and 256 MiB.")
        );
    });
    assert!(receiver.try_recv().is_err());
}

#[gpui::test]
fn server_theme_controls_window_appearance(cx: &mut gpui::TestAppContext) {
    let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = cx.new(|cx| {
        ShellState::new(
            sender,
            AudioSettings::default(),
            false,
            PathBuf::new(),
            HashMap::new(),
            cx,
        )
    });
    let origin = Origin::parse("https://voice.example.com").unwrap();
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ProfileOpened {
                origins: vec![origin],
                signed_out: Vec::new(),
            },
            cx,
        );
        state.sync_system_appearance(WindowAppearance::Light);
        state.apply_window_appearance(cx);
        assert_eq!(state.applied_window_appearance, Some(None));

        state.servers[0].theme = Some(ServerTheme {
            accent: "#ff8800".into(),
            background: "#101010".into(),
            surface: "#202020".into(),
            text: "#eeeeee".into(),
        });
        state.apply_window_appearance(cx);
        assert_eq!(
            state.applied_window_appearance,
            Some(Some(WindowAppearance::Dark))
        );

        state.servers[0].theme = Some(ServerTheme {
            accent: "#3b5bdb".into(),
            background: "#f5f5f5".into(),
            surface: "#ffffff".into(),
            text: "#1f2328".into(),
        });
        state.apply_window_appearance(cx);
        assert_eq!(
            state.applied_window_appearance,
            Some(Some(WindowAppearance::Light))
        );

        state.servers[0].theme = Some(ServerTheme {
            accent: "invalid".into(),
            background: "#ffffff".into(),
            surface: "#ffffff".into(),
            text: "#111111".into(),
        });
        state.apply_window_appearance(cx);
        assert_eq!(state.applied_window_appearance, Some(None));
    });
}

#[gpui::test]
fn system_appearance_changes_apply_only_to_the_system_theme(cx: &mut gpui::TestAppContext) {
    let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = cx.new(|cx| {
        ShellState::new(
            sender,
            AudioSettings::default(),
            false,
            PathBuf::new(),
            HashMap::new(),
            cx,
        )
    });
    state.update(cx, |state, _cx| {
        assert_eq!(state.default_theme, DefaultTheme::System);
        assert!(state.sync_system_appearance(WindowAppearance::Light));
        assert_eq!(state.palette(), Palette::LIGHT);
        assert!(state.sync_system_appearance(WindowAppearance::Dark));
        assert_eq!(state.palette(), Palette::DARK);
        state.default_theme = DefaultTheme::Light;
        assert!(!state.sync_system_appearance(WindowAppearance::Light));
        assert_eq!(state.palette(), Palette::LIGHT);
    });
}

#[gpui::test]
fn applied_theme_updates_server_and_form_immediately(cx: &mut gpui::TestAppContext) {
    let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = cx.new(|cx| {
        ShellState::new(
            sender,
            AudioSettings::default(),
            false,
            PathBuf::new(),
            HashMap::new(),
            cx,
        )
    });
    let origin = Origin::parse("https://voice.example.com").unwrap();
    let theme = ServerTheme {
        accent: "#ff8800".into(),
        background: "#2a0a0a".into(),
        surface: "#3d1111".into(),
        text: "#ffe8d6".into(),
    };
    state.update(cx, |state, cx| {
        state.servers.push(ShellServer {
            emotes: Vec::new(),
            origin: origin.clone(),
            name: Some("Server".into()),
            theme: None,
            server_icon: None,
            channels: Vec::new(),
            members: Vec::new(),
            membership: None,
            self_id: String::new(),
            generation: 0,
            upload_max_bytes: 100 * 1024 * 1024,
            message_max_bytes: 4096,
            signed_out: false,
            removed: None,
            unavailable: None,
            chat: ChatData::default(),
        });
        state.selected = Some(0);
        state.show_settings = true;
        state.sync_theme_form(cx);
        state.apply(
            Reply::Appearance {
                origin: origin.clone(),
                action: AppearanceKind::Theme,
                result: Ok(AppearanceResult::ThemeSet(theme.clone())),
            },
            cx,
        );
        assert_eq!(state.servers[0].theme, Some(theme.clone()));
        assert_eq!(state.palette().accent, (255, 136, 0));
        assert_eq!(state.theme_accent.read(cx).value(), "#ff8800");
        state.apply(
            Reply::Appearance {
                origin,
                action: AppearanceKind::Theme,
                result: Ok(AppearanceResult::ThemeCleared),
            },
            cx,
        );
        assert_eq!(state.servers[0].theme, None);
        assert_eq!(state.palette(), Palette::DEFAULT);
        assert_eq!(state.theme_accent.read(cx).value(), "#96a0ff");
    });
}

#[test]
fn upload_file_read_is_bounded_to_two_mib() {
    let dir = tempfile::tempdir().unwrap();
    let small = dir.path().join("small.png");
    std::fs::write(&small, b"abc").unwrap();
    assert_eq!(read_upload_file(&small).unwrap(), b"abc");

    let empty = dir.path().join("empty.png");
    std::fs::write(&empty, b"").unwrap();
    assert!(read_upload_file(&empty).unwrap_err().contains("empty"));

    assert!(read_upload_file(dir.path()).is_err());

    let exact = dir.path().join("exact.png");
    std::fs::write(&exact, vec![1u8; MAX_UPLOAD_BYTES as usize]).unwrap();
    assert_eq!(
        read_upload_file(&exact).unwrap().len(),
        MAX_UPLOAD_BYTES as usize
    );

    let too_big = dir.path().join("big.png");
    std::fs::write(&too_big, vec![1u8; MAX_UPLOAD_BYTES as usize + 1]).unwrap();
    assert!(
        read_upload_file(&too_big)
            .unwrap_err()
            .contains("2 MiB limit")
    );
}

#[gpui::test]
fn restart_to_update_blocks_duplicate_starts_and_keeps_restarting_state(
    cx: &mut gpui::TestAppContext,
) {
    let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = cx.new(|cx| {
        let mut state = ShellState::new(
            sender,
            AudioSettings::default(),
            false,
            PathBuf::new(),
            HashMap::new(),
            cx,
        );
        state.update_status = UpdateUi::Ready {
            update: update::AvailableUpdate {
                version: "0.2.0".to_owned(),
                notes: String::new(),
                asset: update::UpdateAsset {
                    url: "https://example.com/voice-client".to_owned(),
                    sha256: "00".repeat(32),
                    format: update::AssetFormat::Binary,
                },
            },
            staged: PathBuf::from("/tmp/voice-client-update"),
        };
        state
    });
    state.update(cx, |state, cx| {
        assert!(state.begin_update_restart(cx));
        assert!(matches!(state.update_status, UpdateUi::Restarting));
        assert!(!state.begin_update_restart(cx));
        assert!(matches!(state.update_status, UpdateUi::Restarting));
    });
}

#[gpui::test]
fn rendered_settings_update_panel_offers_check_and_restart(cx: &mut gpui::TestAppContext) {
    struct View(Entity<ShellState>);
    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }
    let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
    let state = cx.new(|cx| {
        let mut state = ShellState::new(
            sender,
            AudioSettings::default(),
            false,
            PathBuf::new(),
            HashMap::new(),
            cx,
        );
        state.show_settings = true;
        state.settings_section = SettingsSection::Account;
        state.update_config = Some(update::UpdateConfig {
            url: "https://example.com/update.json".to_owned(),
            public_key: vec![0; 32],
        });
        state.update_status = UpdateUi::Ready {
            update: update::AvailableUpdate {
                version: "0.2.0".to_owned(),
                notes: "Test notes".to_owned(),
                asset: update::UpdateAsset {
                    url: "https://example.com/voice-client".to_owned(),
                    sha256: "00".repeat(32),
                    format: update::AssetFormat::Binary,
                },
            },
            staged: PathBuf::from("/tmp/voice-client-update"),
        };
        state
    });
    let window = cx.add_window(|_, _| View(state.clone()));
    let mut view = gpui::VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(view.debug_bounds("update-restart").is_some());
    assert!(view.debug_bounds("update-check").is_none());
    state.update(cx, |state, cx| {
        state.update_status = UpdateUi::Idle;
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("update-check").is_some());
    assert!(view.debug_bounds("update-restart").is_none());
}

#[gpui::test]
fn rendered_settings_about_shows_client_and_selected_server_versions(
    cx: &mut gpui::TestAppContext,
) {
    struct View(Entity<ShellState>);
    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.show_settings = true;
        state.settings_section = SettingsSection::Account;
        state.server_versions.insert(
            origin,
            ServerVersion {
                server_version: "0.7.0".into(),
                protocol_version: 1,
                minimum_client_protocol: 1,
                minimum_client_version: "0.7.0".into(),
                build: Some("abc123".into()),
            },
        );
        cx.notify();
    });
    let window = cx.add_window(|_, _| View(state.clone()));
    let mut view = gpui::VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    for id in [
        "settings-about",
        "settings-client-version",
        "settings-server-version",
    ] {
        assert!(view.debug_bounds(id).is_some(), "missing {id}");
    }
    assert_eq!(update::current_version(), voice_protocol::APP_VERSION);
}

#[gpui::test]
fn compatibility_error_preserves_cached_server_data(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0]
            .channels
            .push(text_channel("general", "General", false));
        state.apply(
            Reply::HomeLoaded {
                origin,
                result: Err(ApiError::Compatibility {
                    message: "This server requires Voice 0.8.0. Update Voice.".into(),
                    action: CompatibilityAction::UpdateClient,
                }),
            },
            cx,
        );
        assert_eq!(
            state.servers[0].unavailable.as_deref(),
            Some("This server requires Voice 0.8.0. Update Voice.")
        );
        assert!(
            state.servers[0]
                .channels
                .iter()
                .any(|channel| channel.id == "general"),
            "cached channels must remain readable after a compatibility error"
        );
        assert!(
            !state.servers[0].members.is_empty(),
            "cached members must remain readable after a compatibility error"
        );
    });
}
