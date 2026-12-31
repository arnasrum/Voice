use super::*;

fn theme(accent: &str, background: &str, surface: &str, text: &str) -> ServerTheme {
    ServerTheme {
        accent: accent.to_owned(),
        background: background.to_owned(),
        surface: surface.to_owned(),
        text: text.to_owned(),
    }
}

#[test]
fn hex_parsing() {
    assert_eq!(parse_hex_color("#FF8800"), Some((255, 136, 0)));
    assert_eq!(parse_hex_color("#ff8800"), Some((255, 136, 0)));
    assert_eq!(parse_hex_color("ff8800"), None);
    assert_eq!(parse_hex_color("#ff880"), None);
    assert_eq!(parse_hex_color("#gggggg"), None);
    assert_eq!(parse_hex_color(""), None);
    assert_eq!(parse_hex_color("#ééé"), None);
    assert_eq!(parse_hex_color("#aééa"), None);
}

#[test]
fn contrast_known_values() {
    assert!((contrast_ratio((0, 0, 0), (255, 255, 255)) - 21.0).abs() < 0.01);
    assert!((contrast_ratio((255, 255, 255), (255, 255, 255)) - 1.0).abs() < 0.01);
    let grey = (0x76, 0x76, 0x76);
    assert!((contrast_ratio(grey, (255, 255, 255)) - 4.54).abs() < 0.02);
}

#[test]
fn valid_theme_maps_to_palette() {
    let palette = resolve_palette(Some(&theme("#FF8800", "#101010", "#202020", "#EEEEEE")));
    assert_eq!(palette.accent, (255, 136, 0));
    assert_eq!(palette.background, (16, 16, 16));
    assert_eq!(palette.surface, (32, 32, 32));
    assert_eq!(palette.text, (238, 238, 238));
    assert_eq!(resolve_palette(None), Palette::DEFAULT);
}

#[test]
fn default_themes_are_distinct_and_server_themes_win() {
    assert_eq!(DefaultTheme::default(), DefaultTheme::System);
    assert_eq!(
        DefaultTheme::System.resolved_palette(Palette::LIGHT),
        Palette::LIGHT
    );
    assert_eq!(
        DefaultTheme::System.resolved_palette(Palette::DARK),
        Palette::DARK
    );
    assert_eq!(
        DefaultTheme::Dark.resolved_palette(Palette::LIGHT),
        Palette::DARK
    );
    assert_eq!(
        DefaultTheme::Light.resolved_palette(Palette::DARK),
        Palette::LIGHT
    );
    assert!(Palette::LIGHT.is_light());
    assert!(!Palette::DARK.is_light());
    assert_eq!(
        resolve_palette_with_fallback(None, Palette::LIGHT),
        Palette::LIGHT
    );
    assert_eq!(
        resolve_palette_with_fallback(
            Some(&theme("#FF8800", "#101010", "#202020", "#EEEEEE")),
            Palette::LIGHT
        ),
        resolve_palette(Some(&theme("#FF8800", "#101010", "#202020", "#EEEEEE")))
    );
    let invalid = theme("orange", "#ffffff", "#ffffff", "#111111");
    assert_eq!(
        resolve_palette_with_fallback(Some(&invalid), Palette::LIGHT),
        Palette::LIGHT
    );
}

#[test]
fn low_contrast_theme_is_discarded_wholesale() {
    assert_eq!(
        resolve_palette(Some(&theme("#FF8800", "#888888", "#202020", "#777777"))),
        Palette::DEFAULT
    );
    assert_eq!(
        resolve_palette(Some(&theme("#FF8800", "#101010", "#DDDDDD", "#EEEEEE"))),
        Palette::DEFAULT
    );
    assert_eq!(
        resolve_palette(Some(&theme("orange", "#101010", "#202020", "#EEEEEE"))),
        Palette::DEFAULT
    );
}

#[test]
fn contrast_boundary_at_three_to_one() {
    let above = resolve_palette(Some(&theme("#0000FF", "#FFFFFF", "#FFFFFF", "#949494")));
    assert_eq!(above.text, (0x94, 0x94, 0x94));
    let below = resolve_palette(Some(&theme("#0000FF", "#FFFFFF", "#FFFFFF", "#969696")));
    assert_eq!(below, Palette::DEFAULT);
}

#[test]
fn selection_fill_guards_text_contrast() {
    let palette = Palette {
        accent: (238, 238, 238),
        background: (16, 16, 16),
        surface: (180, 180, 180),
        text: (238, 238, 238),
    };
    assert_eq!(palette.selection_fill(), palette.surface);
    let default = Palette::DEFAULT;
    assert!(contrast_ratio(default.text, default.selection_fill()) >= 4.5);
    assert!(contrast_ratio(default.accent, default.surface) >= 3.0);
}

#[test]
fn join_form_validation() {
    // Bad origin rejected first for every mode.
    assert!(matches!(
        build_join_command(JoinMode::SignIn, "http://x", "", "", "u", "", "password1"),
        Err((_, JoinField::Origin))
    ));
    // Join mode: each required field maps to its focus target.
    assert!(matches!(
        build_join_command(
            JoinMode::Join,
            "https://v.example",
            " ",
            "D",
            "u",
            "",
            "password1"
        ),
        Err((_, JoinField::Invite))
    ));
    assert!(matches!(
        build_join_command(
            JoinMode::Join,
            "https://v.example",
            "inv",
            "",
            "u",
            "",
            "password1"
        ),
        Err((_, JoinField::DisplayName))
    ));
    assert!(matches!(
        build_join_command(
            JoinMode::Join,
            "https://v.example",
            "inv",
            "D",
            " ",
            "",
            "password1"
        ),
        Err((_, JoinField::Username))
    ));
    for bad in ["1234567", &"x".repeat(129)] {
        assert!(matches!(
            build_join_command(
                JoinMode::Join,
                "https://v.example",
                "inv",
                "D",
                "u",
                "",
                bad
            ),
            Err((_, JoinField::Password))
        ));
    }
    for good in ["12345678", &"x".repeat(128)] {
        assert!(matches!(
            build_join_command(JoinMode::Join, "https://v.example", "inv", "D", " u ", "", good),
            Ok(Command::Join(_, JoinRequest { username, .. })) if username == "u"
        ));
    }
    // Sign-in mode: empty password reported on Password.
    assert!(matches!(
        build_join_command(
            JoinMode::SignIn,
            "https://v.example",
            "",
            "",
            "user",
            "",
            ""
        ),
        Err((_, JoinField::Password))
    ));
    // Reset mode: token required; password is length-checked (8+).
    assert!(matches!(
        build_join_command(
            JoinMode::ResetPassword,
            "https://v.example",
            "",
            "",
            "user",
            "  ",
            "longpassword"
        ),
        Err((_, JoinField::ResetToken))
    ));
    assert!(matches!(
        build_join_command(
            JoinMode::ResetPassword,
            "https://v.example",
            "",
            "",
            "user",
            "tok",
            "short"
        ),
        Err((_, JoinField::Password))
    ));
    assert!(matches!(
        build_join_command(JoinMode::ResetPassword, "https://v.example", "", "", "user", " tok ", "longpassword"),
        Ok(Command::ResetPassword(_, ResetPasswordRequest { reset_token, .. })) if reset_token == "tok"
    ));
}

#[test]
fn server_status_text_matches_egui() {
    let origin = Origin::parse("https://v.example").unwrap();
    let mut server = ShellServer {
        origin,
        name: None,
        emotes: Vec::new(),
        theme: None,
        server_icon: None,
        channels: Vec::new(),
        members: Vec::new(),
        membership: None,
        self_id: String::new(),
        generation: 0,
        upload_max_bytes: 0,
        message_max_bytes: 0,
        signed_out: false,
        removed: None,
        unavailable: None,
        chat: ChatData::default(),
    };
    assert_eq!(server.status(), Some("Loading"));
    server.signed_out = true;
    assert_eq!(server.status(), Some("Signed out"));
    server.signed_out = false;
    server.removed = Some(true);
    assert_eq!(server.status(), Some("Removed"));
    server.removed = None;
    server.unavailable = Some("down".into());
    assert_eq!(server.status(), Some("Offline"));
    server.unavailable = None;
    server.membership = Some(Membership {
        id: "m".into(),
        display_name: "D".into(),
        username: None,
        is_admin: false,
        avatar: None,
    });
    server.chat.connection = Conn::Offline("bye".into());
    assert_eq!(server.status(), Some("Text offline"));
}

#[test]
fn design_tokens_keep_contrast_across_themes() {
    let light = resolve_palette(Some(&theme("#3b5bdb", "#f5f5f5", "#ffffff", "#1f2328")));
    let saturated = Palette {
        accent: (255, 204, 0),
        background: (10, 12, 16),
        surface: (25, 29, 36),
        text: (240, 243, 248),
    };
    for palette in [Palette::DARK, Palette::LIGHT, light, saturated] {
        for surface in [
            palette.canvas(),
            palette.window_fill(),
            palette.surface,
            palette.raised(),
            palette.input_bg(),
            palette.hover(),
            palette.row_hover(),
            palette.call_fill(),
            palette.selection_fill(),
        ] {
            assert!(
                contrast_ratio(palette.text, surface) >= 4.5,
                "text contrast on surface in {palette:?}"
            );
        }
        assert!(contrast_ratio(palette.accent_ink(), palette.accent) >= 4.5);
        let chrome = palette.chrome_backgrounds();
        for role in [
            "accent",
            "secondary",
            "muted",
            "danger",
            "success",
            "warning",
        ] {
            let color = match role {
                "accent" => palette.accent_text(),
                "secondary" => palette.secondary_text(),
                "muted" => palette.muted(),
                "danger" => palette.danger(),
                "success" => palette.success(),
                _ => palette.warning(),
            };
            assert!(
                minimum_contrast(color, &chrome) >= 4.5,
                "{role} contrast across chrome in {palette:?}"
            );
        }
        assert!(minimum_contrast(palette.outline(), &chrome) >= 3.0);
        let shades = [
            palette.canvas(),
            palette.window_fill(),
            palette.surface,
            palette.raised(),
        ];
        assert!(
            shades
                .windows(2)
                .all(|pair| { relative_luminance(pair[0]) <= relative_luminance(pair[1]) }),
            "surface shades ordered in {palette:?}"
        );
    }
}

#[test]
fn accepted_mid_luminance_theme_keeps_semantic_roles_readable() {
    let palette = resolve_palette(Some(&theme("#3b5bdb", "#808080", "#8a8a8a", "#ffffff")));
    assert_eq!(palette.background, (128, 128, 128));
    let chrome = palette.chrome_backgrounds();
    for color in [
        palette.accent_text(),
        palette.secondary_text(),
        palette.muted(),
        palette.danger(),
        palette.success(),
        palette.warning(),
    ] {
        assert!(minimum_contrast(color, &chrome) >= 4.5);
    }
    assert!(minimum_contrast(palette.outline(), &chrome) >= 3.0);
    assert_ne!(palette.danger(), palette.success());
    assert_ne!(palette.success(), palette.warning());
}

#[test]
fn platform_shortcuts_match_native_defaults() {
    let cmd = gpui::Modifiers {
        platform: true,
        ..Default::default()
    };
    let ctrl = gpui::Modifiers {
        control: true,
        ..Default::default()
    };
    let shift = gpui::Modifiers {
        shift: true,
        ..Default::default()
    };
    let cmd_ctrl = gpui::Modifiers {
        platform: true,
        control: true,
        ..Default::default()
    };
    let alt = gpui::Modifiers {
        alt: true,
        ..Default::default()
    };
    if cfg!(target_os = "macos") {
        assert_eq!(platform_shortcut("q", &cmd), Some(PlatformShortcut::Quit));
        assert_eq!(
            platform_shortcut("w", &cmd),
            Some(PlatformShortcut::CloseWindow)
        );
        assert_eq!(
            platform_shortcut("m", &cmd),
            Some(PlatformShortcut::Minimize)
        );
        assert_eq!(platform_shortcut("h", &cmd), Some(PlatformShortcut::Hide));
        assert_eq!(
            platform_shortcut("f", &cmd_ctrl),
            Some(PlatformShortcut::Fullscreen)
        );
        assert_eq!(platform_shortcut("q", &ctrl), None);
        assert_eq!(platform_shortcut("h", &ctrl), None);
    } else {
        assert_eq!(platform_shortcut("q", &ctrl), Some(PlatformShortcut::Quit));
        assert_eq!(
            platform_shortcut("w", &ctrl),
            Some(PlatformShortcut::CloseWindow)
        );
        assert_eq!(
            platform_shortcut("m", &ctrl),
            Some(PlatformShortcut::Minimize)
        );
        assert_eq!(platform_shortcut("q", &cmd), None);
        assert_eq!(platform_shortcut("h", &ctrl), None);
    }
    assert_eq!(platform_shortcut("q", &shift), None);
    assert_eq!(
        platform_shortcut("f11", &gpui::Modifiers::default()),
        Some(PlatformShortcut::Fullscreen)
    );
    assert_eq!(
        platform_shortcut("f4", &alt),
        Some(PlatformShortcut::CloseWindow)
    );
    assert_eq!(platform_shortcut("f4", &gpui::Modifiers::default()), None);
}

#[test]
fn derived_shades_stay_between_endpoints() {
    let palette = Palette::DEFAULT;
    assert_eq!(mix((0, 0, 0), (255, 255, 255), 0.0), (0, 0, 0));
    assert_eq!(mix((0, 0, 0), (255, 255, 255), 1.0), (255, 255, 255));
    assert_eq!(mix((0, 0, 0), (100, 200, 50), 0.5), (50, 100, 25));
    let luminance = relative_luminance;
    assert!(luminance(palette.background) < luminance(palette.window_fill()));
    assert!(luminance(palette.window_fill()) < luminance(palette.surface));
    assert!(luminance(palette.surface) < luminance(palette.muted()));
    assert!(luminance(palette.surface) < luminance(palette.call_fill()));
    assert!(luminance(palette.outline()) < luminance(palette.text));
    assert!(
        (contrast_ratio(palette.text, palette.background)
            - contrast_ratio(palette.background, palette.text))
        .abs()
            < 0.001
    );
    assert!(contrast_ratio(palette.text, palette.background) > 7.0);
}
