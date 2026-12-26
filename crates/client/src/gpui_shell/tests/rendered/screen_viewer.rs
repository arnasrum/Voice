use super::*;
use crate::screen_capture::{ScreenFps, ScreenQuality, ScreenResolution};

fn screen_share(id: &str, name: &str) -> voice_protocol::ScreenShare {
    voice_protocol::ScreenShare {
        id: id.into(),
        member_id: "member-1".into(),
        display_name: name.into(),
        audio: false,
    }
}

fn test_frame() -> Arc<gpui::RenderImage> {
    let image = image::RgbaImage::from_pixel(320, 180, image::Rgba([30, 120, 240, 255]));
    Arc::new(gpui::RenderImage::new([image::Frame::new(image)]))
}

struct ScreenSetup {
    state: Entity<ShellState>,
    _dir: tempfile::TempDir,
    window: gpui::WindowHandle<MessageActionsView>,
    view: VisualTestContext,
    commands: tokio::sync::mpsc::UnboundedReceiver<Command>,
    screen: tokio::sync::watch::Sender<voice::ScreenView>,
    call_id: Uuid,
    share: voice_protocol::ScreenShare,
}

fn setup_screen_viewer(
    cx: &mut gpui::TestAppContext,
    width: f32,
    height: f32,
    connect: bool,
) -> ScreenSetup {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let call_id = state.update(cx, |state, cx| {
        state.native_screen_picker = false;
        state.servers[0].channels = vec![
            text_channel("general", "General", false),
            Channel {
                id: "voice-1".into(),
                name: "Lounge".into(),
                kind: ChannelKind::Voice,
                archived: false,
            },
        ];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::new(),
            loaded: true,
            ..Conversation::default()
        });
        state.select_channel("general".into(), cx);
        let command = state.voice.join(
            origin.clone(),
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
        cx.notify();
        id
    });
    let window = cx.open_window(size(px(width), px(height)), |_, _| {
        MessageActionsView(state.clone())
    });
    let view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}
    if connect {
        state.update(cx, |state, cx| {
            state.apply(
                Reply::Voice {
                    id: call_id,
                    update: voice::Update::Connected,
                },
                cx,
            );
        });
    }
    let (screen, receiver) = tokio::sync::watch::channel(voice::ScreenView::default());
    state.update(cx, |state, cx| {
        state.apply(
            Reply::Voice {
                id: call_id,
                update: voice::Update::Screen(receiver),
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    while commands.try_recv().is_ok() {}
    ScreenSetup {
        state,
        _dir: dir,
        window,
        view,
        commands,
        screen,
        call_id,
        share: screen_share("11111111-2222-3333-4444-555555555555", "Alice"),
    }
}

#[gpui::test]
fn rendered_screen_watch_opt_in_view_and_stop(cx: &mut gpui::TestAppContext) {
    let ScreenSetup {
        state,
        window,
        mut view,
        mut commands,
        screen,
        call_id,
        share,
        ..
    } = setup_screen_viewer(cx, 1100.0, 760.0, true);
    expect_controls(
        &mut view,
        &["voice-bar", "composer-input"],
        &["voice-screen-sharer", "voice-watch-screen", "screen-viewer"],
    );

    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["voice-bar", "voice-screen-sharer", "voice-watch-screen"],
        &["screen-viewer"],
    );
    click(&mut view, "voice-watch-screen");
    match commands.try_recv() {
        Ok(Command::Voice(_, _, voice::Command::WatchScreen { id, share_id })) => {
            assert_eq!(id, call_id);
            assert_eq!(share_id, share.id);
        }
        _ => panic!("expected WatchScreen command"),
    }

    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            watching: true,
            frame: None,
            error: None,
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &[
            "voice-bar",
            "voice-screen-sharer",
            "screen-viewer",
            "screen-viewer-sharer",
            "screen-viewer-waiting",
            "screen-viewer-stop",
            "screen-viewer-zoom-out",
            "screen-viewer-zoom-in",
            "screen-viewer-fit",
            "screen-viewer-fullscreen",
        ],
        &["voice-watch-screen", "composer-input"],
    );
    let stop = view.debug_bounds("screen-viewer-stop").unwrap();
    let pane = view.debug_bounds("screen-viewer").unwrap();
    assert!(stop.bottom() <= pane.bottom() && stop.right() <= pane.right());
    let stop_focus = state.read_with(cx, |state, _| state.screen_stop_focus.clone());
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(stop_focus))
        })
        .unwrap();
    click(&mut view, "screen-viewer-zoom-in");
    state.read_with(cx, |state, _| {
        assert_eq!(format!("{:?}", state.screen_zoom), "Percent(100)");
    });
    click(&mut view, "screen-viewer-fit");
    state.read_with(cx, |state, _| {
        assert_eq!(format!("{:?}", state.screen_zoom), "Fit");
    });

    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            watching: true,
            frame: Some(test_frame()),
            error: None,
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["screen-viewer-video", "screen-viewer-stop"],
        &["screen-viewer-waiting"],
    );
    let video = view.debug_bounds("screen-viewer-video").unwrap();
    let bar = view.debug_bounds("voice-bar").unwrap();
    assert_eq!(bar.top(), px(0.0));
    assert!(video.top() >= bar.bottom() - px(1.0));

    click(&mut view, "screen-viewer-stop");
    match commands.try_recv() {
        Ok(Command::Voice(_, _, voice::Command::StopWatchingScreen { id })) => {
            assert_eq!(id, call_id);
        }
        _ => panic!("expected StopWatchingScreen command"),
    }

    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["voice-watch-screen", "composer-input"],
        &["screen-viewer", "screen-viewer-stop", "screen-viewer-video"],
    );
    let watch_focus = state.read_with(cx, |state, _| state.screen_watch_focus.clone());
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(watch_focus))
        })
        .unwrap();

    click(&mut view, "voice-watch-screen");
    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            watching: true,
            frame: None,
            error: None,
            ..Default::default()
        })
        .unwrap();
    expect_controls(&mut view, &["screen-viewer"], &[]);
    while commands.try_recv().is_ok() {}
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    match commands.try_recv() {
        Ok(Command::Voice(_, _, voice::Command::StopWatchingScreen { id })) => {
            assert_eq!(id, call_id);
        }
        _ => panic!("expected Escape to stop watching"),
    }

    state.update(cx, |state, _| {
        assert!(state.voice.active().unwrap().screen.watching);
    });
}

#[gpui::test]
fn rendered_screen_escape_defers_to_pickers_and_opening_join_stops_watching(
    cx: &mut gpui::TestAppContext,
) {
    let ScreenSetup {
        state,
        mut view,
        mut commands,
        screen,
        share,
        ..
    } = setup_screen_viewer(cx, 1100.0, 760.0, true);
    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            watching: true,
            frame: None,
            error: None,
            ..Default::default()
        })
        .unwrap();
    expect_controls(&mut view, &["screen-viewer"], &[]);
    while commands.try_recv().is_ok() {}

    click(&mut view, "voice-input-device-btn");
    expect_controls(&mut view, &["call-device-picker"], &[]);
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &["screen-viewer"], &["call-device-picker"]);
    assert!(
        commands.try_recv().is_err(),
        "Escape closed the picker, not watching"
    );

    view.simulate_keystrokes("escape");
    view.run_until_parked();
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Voice(
            _,
            _,
            voice::Command::StopWatchingScreen { .. }
        ))
    ));

    screen
        .send(voice::ScreenView {
            share: Some(share),
            watching: true,
            frame: None,
            error: None,
            ..Default::default()
        })
        .unwrap();
    expect_controls(&mut view, &["screen-viewer"], &[]);
    while commands.try_recv().is_ok() {}
    click(&mut view, "add-server-rail");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Voice(
            _,
            _,
            voice::Command::StopWatchingScreen { .. }
        ))
    ));
    assert!(state.read_with(cx, |state, _| state.show_join));
}

#[gpui::test]
fn rendered_screen_remote_end_and_errors_clear_the_viewer(cx: &mut gpui::TestAppContext) {
    let ScreenSetup {
        state,
        mut view,
        screen,
        share,
        ..
    } = setup_screen_viewer(cx, 340.0, 520.0, true);
    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["voice-screen-sharer", "voice-watch-screen"],
        &[],
    );

    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            watching: true,
            frame: Some(test_frame()),
            error: None,
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["screen-viewer-stop", "screen-viewer-video"],
        &["voice-watch-screen"],
    );
    let stop = view.debug_bounds("screen-viewer-stop").unwrap();
    assert!(stop.right() <= px(340.0));

    screen
        .send(voice::ScreenView {
            share: None,
            watching: false,
            frame: None,
            error: None,
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["voice-bar"],
        &[
            "screen-viewer",
            "screen-viewer-video",
            "voice-watch-screen",
            "voice-screen-sharer",
        ],
    );

    screen
        .send(voice::ScreenView {
            share: Some(share),
            watching: false,
            frame: None,
            error: Some("The screen video stopped. Start watching again to retry.".into()),
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["voice-screen-error", "voice-watch-screen"],
        &["screen-viewer"],
    );
    state.update(cx, |state, _| {
        assert!(!state.voice.active().unwrap().screen.watching)
    });
}

fn capture_source(
    id: crate::screen_capture::ScreenSourceId,
    title: &str,
    subtitle: &str,
) -> crate::screen_capture::ScreenSource {
    let is_main = matches!(id, crate::screen_capture::ScreenSourceId::Display(_));
    crate::screen_capture::ScreenSource {
        id,
        title: title.into(),
        subtitle: subtitle.into(),
        is_main,
    }
}

#[gpui::test]
fn rendered_screen_share_picker_start_and_stop(cx: &mut gpui::TestAppContext) {
    let ScreenSetup {
        state,
        window,
        mut view,
        mut commands,
        screen,
        call_id,
        ..
    } = setup_screen_viewer(cx, 1100.0, 760.0, true);
    screen
        .send(voice::ScreenView {
            can_publish: true,
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["voice-share-screen-btn", "voice-share-screen-menu-btn"],
        &["screen-picker", "voice-screen-sharing"],
    );
    let share_control = view.debug_bounds("voice-share-screen-btn").unwrap();
    let share_menu = view.debug_bounds("voice-share-screen-menu-btn").unwrap();
    let leave = view.debug_bounds("voice-leave-btn").unwrap();
    assert!(share_control.right() <= share_menu.left());
    assert!(share_menu.right() <= leave.left());
    assert!(leave.right() >= share_menu.right());

    click(&mut view, "voice-share-screen-btn");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { id }) if id == call_id
    ));
    expect_controls(
        &mut view,
        &[
            "screen-picker",
            "screen-picker-loading",
            "screen-resolution-1080",
            "screen-resolution-720",
            "screen-resolution-480",
            "screen-fps-15",
            "screen-fps-30",
            "screen-picker-cancel",
            "voice-share-screen-btn",
        ],
        &[],
    );
    let display = capture_source(
        crate::screen_capture::ScreenSourceId::Display(1),
        "Main display",
        "Display",
    );
    let window_source = capture_source(
        crate::screen_capture::ScreenSourceId::Window(42),
        "Voice",
        "Voice",
    );
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Ok(vec![display, window_source]),
            },
            cx,
        );
    });
    expect_controls(
        &mut view,
        &[
            "screen-picker",
            "screen-picker-tab-screens",
            "screen-picker-tab-windows",
            "screen-source-0",
            "screen-picker-cancel",
        ],
        &["screen-picker-loading", "screen-source-1"],
    );
    let picker_focus = state.read_with(cx, |state, _| state.screen_picker_focus.clone());
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(picker_focus))
        })
        .unwrap();

    click(&mut view, "screen-resolution-720");
    click(&mut view, "screen-fps-30");
    state.read_with(cx, |state, _| {
        let picker = state.screen_picker.as_ref().unwrap();
        assert_eq!(picker.quality.resolution, ScreenResolution::P720);
        assert_eq!(picker.quality.fps, ScreenFps::Fps30);
    });
    click(&mut view, "screen-picker-tab-windows");
    expect_controls(
        &mut view,
        &[
            "screen-picker-tab-screens",
            "screen-picker-tab-windows",
            "screen-source-1",
        ],
        &["screen-source-0"],
    );
    click(&mut view, "screen-source-1");
    match commands.try_recv() {
        Ok(Command::Voice(
            _,
            _,
            voice::Command::StartScreenShare {
                id,
                source,
                quality,
            },
        )) => {
            assert_eq!(id, call_id);
            assert_eq!(source.id, crate::screen_capture::ScreenSourceId::Window(42));
            assert_eq!(
                quality,
                ScreenQuality {
                    resolution: ScreenResolution::P720,
                    fps: ScreenFps::Fps30,
                }
            );
        }
        _ => panic!("expected StartScreenShare command"),
    }
    expect_controls(&mut view, &["voice-share-screen-btn"], &["screen-picker"]);

    screen
        .send(voice::ScreenView {
            can_publish: true,
            starting: true,
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["voice-screen-starting"],
        &["voice-share-screen-btn", "voice-screen-sharing"],
    );

    screen
        .send(voice::ScreenView {
            share: Some(screen_share("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee", "Me")),
            sharing: true,
            can_publish: true,
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &[
            "voice-screen-sharing",
            "voice-share-screen-btn",
            "voice-share-screen-menu-btn",
        ],
        &[
            "voice-screen-starting",
            "voice-stop-sharing",
            "voice-watch-screen",
        ],
    );

    click(&mut view, "voice-share-screen-menu-btn");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { id }) if id == call_id
    ));
    expect_controls(&mut view, &["screen-picker"], &[]);
    let replacement = capture_source(
        crate::screen_capture::ScreenSourceId::Display(2),
        "Second display",
        "Display",
    );
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Ok(vec![replacement]),
            },
            cx,
        );
    });
    click(&mut view, "screen-source-0");
    match commands.try_recv() {
        Ok(Command::Voice(
            _,
            _,
            voice::Command::StartScreenShare {
                id,
                source,
                quality,
            },
        )) => {
            assert_eq!(id, call_id);
            assert_eq!(source.id, crate::screen_capture::ScreenSourceId::Display(2));
            assert_eq!(quality, ScreenQuality::default());
        }
        _ => panic!("expected StartScreenShare for the replacement source"),
    }
    expect_controls(
        &mut view,
        &[
            "voice-screen-sharing",
            "voice-share-screen-btn",
            "voice-share-screen-menu-btn",
        ],
        &["screen-picker", "voice-stop-sharing"],
    );

    click(&mut view, "voice-share-screen-btn");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Voice(_, _, voice::Command::StopScreenShare { id })) if id == call_id
    ));
}

#[gpui::test]
fn rendered_screen_picker_tabs_sources_and_arrow_closes_it(cx: &mut gpui::TestAppContext) {
    let ScreenSetup {
        state,
        mut view,
        mut commands,
        screen,
        call_id,
        ..
    } = setup_screen_viewer(cx, 1100.0, 760.0, true);
    screen
        .send(voice::ScreenView {
            can_publish: true,
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["voice-share-screen-btn", "voice-share-screen-menu-btn"],
        &[],
    );
    click(&mut view, "voice-share-screen-menu-btn");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { id }) if id == call_id
    ));
    let window_source = capture_source(
        crate::screen_capture::ScreenSourceId::Window(42),
        "Editor",
        "Editor",
    );
    let display = capture_source(
        crate::screen_capture::ScreenSourceId::Display(1),
        "Main display",
        "Display",
    );
    let terminal = capture_source(
        crate::screen_capture::ScreenSourceId::Window(7),
        "Terminal",
        "Terminal",
    );
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Ok(vec![window_source, display, terminal]),
            },
            cx,
        );
        cx.notify();
    });
    expect_controls(
        &mut view,
        &[
            "screen-picker",
            "screen-picker-tab-screens",
            "screen-picker-tab-windows",
            "screen-source-1",
            "screen-picker-cancel",
        ],
        &[
            "screen-picker-loading",
            "screen-group-screens",
            "screen-group-windows",
            "screen-source-0",
            "screen-source-2",
        ],
    );
    let screens_tab = view.debug_bounds("screen-picker-tab-screens").unwrap();
    let windows_tab = view.debug_bounds("screen-picker-tab-windows").unwrap();
    assert!(screens_tab.left() < windows_tab.left());
    click(&mut view, "screen-picker-tab-windows");
    expect_controls(
        &mut view,
        &[
            "screen-picker-tab-screens",
            "screen-picker-tab-windows",
            "screen-source-0",
            "screen-source-2",
        ],
        &["screen-source-1"],
    );
    let editor_row = view.debug_bounds("screen-source-0").unwrap();
    let terminal_row = view.debug_bounds("screen-source-2").unwrap();
    assert!(editor_row.bottom() <= terminal_row.top());

    click(&mut view, "voice-share-screen-menu-btn");
    expect_controls(&mut view, &["voice-share-screen-btn"], &["screen-picker"]);
    assert!(commands.try_recv().is_err());

    click(&mut view, "voice-share-screen-menu-btn");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { id }) if id == call_id
    ));
    expect_controls(
        &mut view,
        &[
            "screen-picker",
            "screen-picker-loading",
            "screen-picker-cancel",
        ],
        &[],
    );
    let cancel = view.debug_bounds("screen-picker-cancel").unwrap();
    assert_eq!(cancel.size.width, px(28.0));
    assert_eq!(cancel.size.height, px(28.0));

    let only_window = capture_source(
        crate::screen_capture::ScreenSourceId::Window(99),
        "Only window",
        "Only window",
    );
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Ok(vec![only_window]),
            },
            cx,
        );
    });
    expect_controls(
        &mut view,
        &[
            "screen-picker-tab-screens",
            "screen-picker-tab-windows",
            "screen-source-0",
        ],
        &["screen-picker-loading", "screen-picker-tab-empty"],
    );
}

#[gpui::test]
fn rendered_own_share_survives_navigation_across_servers(cx: &mut gpui::TestAppContext) {
    let ScreenSetup {
        state,
        mut view,
        screen,
        share,
        ..
    } = setup_screen_viewer(cx, 1100.0, 760.0, true);
    state.update(cx, |state, _| {
        let other = server(&Options {
            origin: Origin::parse("https://other.example").unwrap(),
        });
        state.servers.push(other);
    });
    screen
        .send(voice::ScreenView {
            share: Some(share),
            watching: false,
            sharing: true,
            can_publish: true,
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &[
            "voice-screen-sharing",
            "voice-share-screen-btn",
            "voice-share-screen-menu-btn",
            "voice-bar",
        ],
        &["voice-watch-screen", "voice-stop-sharing"],
    );
    state.update(cx, |state, cx| {
        state.selected = Some(1);
        cx.notify();
    });
    expect_controls(
        &mut view,
        &[
            "voice-screen-sharing",
            "voice-share-screen-btn",
            "voice-share-screen-menu-btn",
            "voice-other-server",
            "voice-bar",
        ],
        &["voice-watch-screen", "voice-stop-sharing"],
    );
}

#[gpui::test]
fn rendered_native_screen_picker_starts_cancels_and_reports_errors(cx: &mut gpui::TestAppContext) {
    let ScreenSetup {
        state,
        window,
        mut view,
        mut commands,
        screen,
        call_id,
        ..
    } = setup_screen_viewer(cx, 1100.0, 760.0, true);
    state.update(cx, |state, cx| {
        state.native_screen_picker = true;
        cx.notify();
    });
    screen
        .send(voice::ScreenView {
            can_publish: true,
            ..Default::default()
        })
        .unwrap();
    expect_controls(&mut view, &["voice-share-screen-btn"], &[]);

    click(&mut view, "voice-share-screen-btn");
    assert!(commands.try_recv().is_err());
    expect_controls(
        &mut view,
        &[
            "screen-picker",
            "screen-picker-choose",
            "screen-resolution-1080",
            "screen-fps-15",
            "screen-picker-cancel",
        ],
        &["screen-picker-loading"],
    );
    click(&mut view, "screen-picker-choose");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { id }) if id == call_id
    ));
    expect_controls(
        &mut view,
        &[
            "screen-picker",
            "screen-picker-loading",
            "screen-picker-cancel",
        ],
        &["screen-picker-choose"],
    );

    // Canceling the system picker returns no source: close silently and restore focus.
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Ok(Vec::new()),
            },
            cx,
        );
    });
    expect_controls(
        &mut view,
        &["voice-share-screen-btn"],
        &["screen-picker", "voice-screen-error"],
    );
    let share_focus = state.read_with(cx, |state, _| state.screen_share_focus.clone());
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(share_focus))
        })
        .unwrap();
    assert!(commands.try_recv().is_err());

    // A picker failure stays visible with a Cancel action.
    click(&mut view, "voice-share-screen-btn");
    assert!(commands.try_recv().is_err());
    click(&mut view, "screen-picker-choose");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { id }) if id == call_id
    ));
    let denied = "Windows denied screen sharing permission. Check that screen capture is allowed for Voice in Windows settings, then try again.".to_owned();
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Err(denied.clone()),
            },
            cx,
        );
    });
    expect_controls(
        &mut view,
        &[
            "screen-picker",
            "screen-picker-error",
            "screen-picker-choose",
            "screen-picker-cancel",
        ],
        &[],
    );
    click(&mut view, "screen-picker-cancel");
    expect_controls(&mut view, &["voice-share-screen-btn"], &["screen-picker"]);

    // Choosing a source in the system picker starts sharing without a second click.
    click(&mut view, "voice-share-screen-btn");
    assert!(commands.try_recv().is_err());
    click(&mut view, "screen-resolution-480");
    click(&mut view, "screen-fps-30");
    click(&mut view, "screen-picker-choose");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { id }) if id == call_id
    ));
    let source = capture_source(
        crate::screen_capture::ScreenSourceId::Native(11),
        "Voice",
        "Screen or window",
    );
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Ok(vec![source]),
            },
            cx,
        );
    });
    match commands.try_recv() {
        Ok(Command::Voice(
            _,
            _,
            voice::Command::StartScreenShare {
                id,
                source,
                quality,
            },
        )) => {
            assert_eq!(id, call_id);
            assert_eq!(source.id, crate::screen_capture::ScreenSourceId::Native(11));
            assert_eq!(
                quality,
                ScreenQuality {
                    resolution: ScreenResolution::P480,
                    fps: ScreenFps::Fps30,
                }
            );
        }
        _ => panic!("native picker selection should start sharing immediately"),
    }
    expect_controls(&mut view, &["voice-share-screen-btn"], &["screen-picker"]);
}

#[gpui::test]
fn rendered_screen_picker_selects_source_by_keyboard(cx: &mut gpui::TestAppContext) {
    let ScreenSetup {
        state,
        window,
        mut view,
        mut commands,
        screen,
        call_id,
        ..
    } = setup_screen_viewer(cx, 1100.0, 760.0, true);
    screen
        .send(voice::ScreenView {
            can_publish: true,
            ..Default::default()
        })
        .unwrap();
    expect_controls(&mut view, &["voice-share-screen-btn"], &[]);
    let share_focus = state.read_with(cx, |state, _| state.screen_share_focus.clone());
    window
        .update(cx, |_, window, cx| window.focus(&share_focus, cx))
        .unwrap();
    view.run_until_parked();
    view.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(share_focus.clone()))
        })
        .unwrap();
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { id }) if id == call_id
    ));
    let display = capture_source(
        crate::screen_capture::ScreenSourceId::Display(1),
        "Main display",
        "Display",
    );
    let window_source = capture_source(
        crate::screen_capture::ScreenSourceId::Window(42),
        "Voice",
        "Voice",
    );
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Ok(vec![display, window_source]),
            },
            cx,
        );
    });
    expect_controls(
        &mut view,
        &[
            "screen-picker-tab-screens",
            "screen-picker-tab-windows",
            "screen-source-0",
            "screen-picker-cancel",
        ],
        &["screen-source-1"],
    );
    click(&mut view, "screen-picker-tab-windows");
    expect_controls(&mut view, &["screen-source-1"], &["screen-source-0"]);
    view.simulate_keystrokes("tab");
    view.run_until_parked();
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    match commands.try_recv() {
        Ok(Command::Voice(
            _,
            _,
            voice::Command::StartScreenShare {
                id,
                source,
                quality,
            },
        )) => {
            assert_eq!(id, call_id);
            assert_eq!(source.id, crate::screen_capture::ScreenSourceId::Window(42));
            assert_eq!(quality, ScreenQuality::default());
        }
        _ => panic!("Enter on the focused source row should start sharing"),
    }
    expect_controls(&mut view, &["voice-share-screen-btn"], &["screen-picker"]);
}

#[gpui::test]
fn rendered_screen_picker_errors_escape_and_compact(cx: &mut gpui::TestAppContext) {
    let ScreenSetup {
        state,
        window,
        mut view,
        mut commands,
        screen,
        call_id,
        ..
    } = setup_screen_viewer(cx, 340.0, 520.0, true);
    screen
        .send(voice::ScreenView {
            can_publish: true,
            ..Default::default()
        })
        .unwrap();
    expect_controls(&mut view, &["voice-share-screen-btn"], &[]);
    click(&mut view, "voice-share-screen-btn");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { id }) if id == call_id
    ));
    let denied = "Screen sharing is blocked. Allow Voice in System Settings → Privacy & Security → Screen & System Audio Recording, then try again.".to_owned();
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Err(denied.clone()),
            },
            cx,
        );
    });
    expect_controls(
        &mut view,
        &[
            "screen-picker",
            "screen-picker-error",
            "screen-picker-cancel",
        ],
        &["screen-source-0"],
    );
    let picker = view.debug_bounds("screen-picker").unwrap();
    assert!(picker.right() <= px(340.0) && picker.bottom() <= px(520.0));

    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &["voice-share-screen-btn"], &["screen-picker"]);
    let share_focus = state.read_with(cx, |state, _| state.screen_share_focus.clone());
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(share_focus))
        })
        .unwrap();
    assert!(commands.try_recv().is_err());

    screen
        .send(voice::ScreenView {
            can_publish: true,
            error: Some("Someone is already sharing.".into()),
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["voice-screen-error", "voice-share-screen-btn"],
        &["screen-picker"],
    );

    click(&mut view, "voice-share-screen-btn");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::ListScreenSources { .. })
    ));
    let display = capture_source(
        crate::screen_capture::ScreenSourceId::Display(7),
        "Main display",
        "Display",
    );
    state.update(cx, |state, cx| {
        state.apply(
            Reply::ScreenSources {
                id: call_id,
                result: Ok(vec![display]),
            },
            cx,
        );
    });
    expect_controls(&mut view, &["screen-source-0", "screen-picker-cancel"], &[]);
    let source = view.debug_bounds("screen-source-0").unwrap();
    assert!(source.right() <= px(340.0) && source.bottom() <= px(520.0));
    click(&mut view, "screen-picker-cancel");
    expect_controls(&mut view, &["voice-share-screen-btn"], &["screen-picker"]);
    assert!(commands.try_recv().is_err());
}

#[gpui::test]
fn rendered_screen_viewer_shows_audio_volume_when_available(cx: &mut gpui::TestAppContext) {
    let ScreenSetup {
        mut view,
        screen,
        share,
        ..
    } = setup_screen_viewer(cx, 1100.0, 760.0, true);
    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            watching: true,
            audio: true,
            frame: Some(test_frame()),
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &[
            "screen-viewer-volume-row",
            "screen-viewer-volume",
            "screen-viewer-fullscreen",
        ],
        &[],
    );
    let slider = view.debug_bounds("screen-viewer-volume").unwrap();
    let pane = view.debug_bounds("screen-viewer").unwrap();
    assert!(slider.left() >= pane.left() && slider.right() <= pane.right());
    screen
        .send(voice::ScreenView {
            share: Some(share),
            watching: true,
            audio: false,
            frame: Some(test_frame()),
            ..Default::default()
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["screen-viewer-fullscreen"],
        &["screen-viewer-volume-row", "screen-viewer-volume"],
    );
}
