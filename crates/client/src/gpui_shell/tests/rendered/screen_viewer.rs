use super::*;

fn screen_share(id: &str, name: &str) -> voice_protocol::ScreenShare {
    voice_protocol::ScreenShare {
        id: id.into(),
        member_id: "member-1".into(),
        display_name: name.into(),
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
        })
        .unwrap();
    expect_controls(
        &mut view,
        &[
            "voice-bar",
            "voice-screen-sharer",
            "screen-viewer",
            "screen-viewer-waiting",
            "screen-viewer-stop",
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

    screen
        .send(voice::ScreenView {
            share: Some(share.clone()),
            watching: true,
            frame: Some(test_frame()),
            error: None,
        })
        .unwrap();
    expect_controls(
        &mut view,
        &["screen-viewer-video", "screen-viewer-stop"],
        &["screen-viewer-waiting"],
    );
    let video = view.debug_bounds("screen-viewer-video").unwrap();
    let bar = view.debug_bounds("voice-bar").unwrap();
    assert!(video.bottom() <= bar.top() + px(1.0));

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
