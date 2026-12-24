use super::*;

#[gpui::test]
fn rendered_voice_bar_deafen_mute_join_and_rejoin_states(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let call_id = state.update(cx, |state, cx| {
        state.servers[0].channels = vec![Channel {
            id: "voice-1".into(),
            name: "Lounge".into(),
            kind: ChannelKind::Voice,
            archived: false,
        }];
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
        state.call_devices = Some(("Mic A".into(), "Out A".into()));
        state.device_lists = Some(DeviceLists {
            inputs: vec!["Mic A".into()],
            outputs: vec!["Out A".into()],
            default_input: Some("Mic A".into()),
            default_output: Some("Out A".into()),
        });
        cx.notify();
        id
    });
    let window = cx.open_window(size(px(1100.0), px(760.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}
    expect_controls(
        &mut view,
        &[
            "voice-bar",
            "voice-status-joining",
            "voice-mute-btn",
            "voice-deafen-btn",
            "voice-leave-btn",
            "voice-input-device-btn",
            "voice-output-device-btn",
        ],
        &["voice-rejoin-btn", "call-device-picker"],
    );

    state.update(cx, |state, cx| {
        state.apply(
            Reply::Voice {
                id: call_id,
                update: voice::Update::Connected,
            },
            cx,
        );
    });
    view.run_until_parked();
    while commands.try_recv().is_ok() {}
    expect_controls(&mut view, &["voice-status-connected"], &[]);

    let other_origin = Origin::parse("https://other.example").unwrap();
    state.update(cx, |state, cx| {
        state.servers.push(server(&Options {
            origin: other_origin,
        }));
        state.selected = Some(1);
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &["voice-bar", "voice-status-connected"], &[]);

    click(&mut view, "voice-deafen-btn");
    match commands.try_recv() {
        Ok(Command::Voice(_, _, voice::Command::SetDeafened { deafened: true, .. })) => {}
        _ => panic!("expected deafen command"),
    }
    state.read_with(cx, |state, _| {
        assert!(state.voice.active().unwrap().deafened);
        assert_eq!(state.voice.microphone(), Microphone::Muted);
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["voice-status-connected-deafened"],
        &["voice-status-connected"],
    );

    click(&mut view, "voice-mute-btn");
    match commands.try_recv() {
        Ok(Command::Voice(_, _, voice::Command::SetMuted { muted: false, .. })) => {}
        _ => panic!("expected effective unmute command"),
    }
    state.read_with(cx, |state, _| {
        assert!(state.voice.active().unwrap().deafened);
        assert_eq!(state.voice.microphone(), Microphone::Open);
    });
    click(&mut view, "voice-deafen-btn");
    match commands.try_recv() {
        Ok(Command::Voice(
            _,
            _,
            voice::Command::SetDeafened {
                deafened: false, ..
            },
        )) => {}
        _ => panic!("expected undeafen command"),
    }
    state.read_with(cx, |state, _| {
        assert!(!state.voice.active().unwrap().deafened);
        assert_eq!(state.voice.microphone(), Microphone::Open);
    });

    state.update(cx, |state, cx| {
        state.apply(
            Reply::Voice {
                id: call_id,
                update: voice::Update::Ended(voice::End::Unavailable("lost".into())),
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["voice-rejoin-btn"],
        &[
            "voice-mute-btn",
            "voice-deafen-btn",
            "voice-input-device-btn",
        ],
    );
    state.update(cx, |state, cx| {
        state.servers[0].generation = 9;
        state.rejoin_voice(cx);
    });
    match commands.try_recv() {
        Ok(Command::Voice(_, 9, voice::Command::Join { .. })) => {}
        _ => panic!("expected muted rejoin command with current generation"),
    }
    state.read_with(cx, |state, _| {
        let call = state.voice.active().unwrap();
        assert!(!call.deafened && !call.connected);
        assert_eq!(state.voice.microphone(), Microphone::Muted);
    });
}

#[gpui::test]
fn voice_push_to_talk_transmits_only_while_held_and_captures_key(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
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
        state.audio_settings.push_to_talk = true;
        state.audio_settings.push_to_talk_shortcut = audio::Shortcut::key("v");
        state.apply_push_to_talk_settings(cx);
        state.apply(
            Reply::Voice {
                id,
                update: voice::Update::Connected,
            },
            cx,
        );
        state.toggle_mute_voice(cx);
    });
    while commands.try_recv().is_ok() {}

    let down = KeyDownEvent {
        keystroke: gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "v".into(),
            key_char: Some("v".into()),
        },
        is_held: false,
        prefer_character_input: false,
    };
    state.update(cx, |state, cx| {
        assert!(state.handle_voice_shortcut_key_down(&down, cx));
        assert_eq!(state.voice.microphone(), Microphone::PushToTalkLive);
    });
    match commands.try_recv() {
        Ok(Command::Voice(_, _, voice::Command::SetMuted { muted: false, .. })) => {}
        _ => panic!("expected PTT transmit command"),
    }
    let up = KeyUpEvent {
        keystroke: gpui::Keystroke {
            modifiers: gpui::Modifiers::default(),
            key: "v".into(),
            key_char: Some("v".into()),
        },
    };
    state.update(cx, |state, cx| {
        assert!(state.handle_voice_shortcut_key_up(&up, cx));
        assert_eq!(state.voice.microphone(), Microphone::PushToTalkIdle);
    });
    match commands.try_recv() {
        Ok(Command::Voice(_, _, voice::Command::SetMuted { muted: true, .. })) => {}
        _ => panic!("expected PTT release-to-mute command"),
    }

    state.update(cx, |state, cx| {
        assert!(state.handle_voice_shortcut_key_down(&down, cx));
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::Voice(
                _,
                _,
                voice::Command::SetMuted { muted: false, .. }
            ))
        ));
        state.periodic_tick(cx);
        assert_eq!(state.voice.microphone(), Microphone::PushToTalkIdle);
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::Voice(
                _,
                _,
                voice::Command::SetMuted { muted: true, .. }
            ))
        ));
        assert!(!state.handle_voice_shortcut_key_up(&up, cx));

        // Losing focus must also clear a press blocked by manual mute.
        state.toggle_mute_voice(cx);
        while commands.try_recv().is_ok() {}
        assert!(state.handle_voice_shortcut_key_down(&down, cx));
        assert_eq!(state.voice.microphone(), Microphone::Muted);
        assert!(commands.try_recv().is_err());
        state.periodic_tick(cx);
        assert!(state.handle_voice_shortcut_key_down(&down, cx));
        assert!(commands.try_recv().is_err());
    });
    while commands.try_recv().is_ok() {}

    // Capturing a new key updates the persisted setting.
    state.update(cx, |state, cx| {
        state.capture_voice_shortcut = Some(VoiceShortcutAction::PushToTalk);
        let space = KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: "space".into(),
                key_char: Some(" ".into()),
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert!(state.handle_push_to_talk_key_down(&space, cx));
        assert!(state.capture_push_to_talk_key);
        assert_eq!(state.audio_settings.push_to_talk_key, "v");
        let event = KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers::default(),
                key: "b".into(),
                key_char: Some("b".into()),
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert!(state.handle_push_to_talk_key_down(&event, cx));
        assert!(!state.capture_push_to_talk_key);
        assert_eq!(state.audio_settings.push_to_talk_key, "b");
    });
    let mut saved = false;
    while let Ok(command) = commands.try_recv() {
        if let Command::SetAudioDevices(settings) = command {
            assert_eq!(settings.push_to_talk_shortcut, audio::Shortcut::key("b"));
            assert!(settings.push_to_talk);
            saved = true;
        }
    }
    assert!(saved);
    state.update(cx, |state, _cx| {
        state.capture_voice_shortcut = Some(VoiceShortcutAction::PushToTalk);
        state.dismiss_settings();
        assert!(state.capture_voice_shortcut.is_none());
    });
}

#[gpui::test]
fn rendered_audio_settings_exposes_ptt_controls(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.show_settings = true;
        state.settings_section = SettingsSection::Audio;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(760.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "ptt-toggle",
            "ptt-key-capture",
            "mute-shortcut-capture",
            "deafen-shortcut-capture",
            "noise-toggle",
            "voice-shortcuts",
        ],
        &["settings-notifications"],
    );
    settings_click(&mut view, &state, "ptt-toggle");
    state.read_with(cx, |state, _| assert!(state.audio_settings.push_to_talk));
    let mut saved = false;
    while let Ok(command) = commands.try_recv() {
        if let Command::SetAudioDevices(settings) = command {
            assert!(settings.push_to_talk);
            saved = true;
        }
    }
    assert!(saved);
    settings_click(&mut view, &state, "ptt-key-capture");
    state.read_with(cx, |state, _| assert!(state.capture_push_to_talk_key));
}

#[gpui::test]
fn rendered_voice_device_pickers_show_in_use_choices_and_errors(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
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
        state.device_lists = Some(DeviceLists {
            inputs: vec!["Mic A".into(), "Mic B".into()],
            outputs: vec!["Out A".into(), "Out B".into()],
            default_input: Some("Mic A".into()),
            default_output: Some("Out A".into()),
        });
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(820.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}
    click(&mut view, "voice-input-device-btn");
    state.update(cx, |state, cx| {
        state.device_lists = Some(DeviceLists {
            inputs: vec!["Mic A".into(), "Mic B".into()],
            outputs: vec!["Out A".into(), "Out B".into()],
            default_input: Some("Mic A".into()),
            default_output: Some("Out A".into()),
        });
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "call-device-picker",
            "call-device-in-System default",
            "call-device-in-Mic A",
            "call-device-in-Mic B",
        ],
        &[],
    );
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &[], &["call-device-picker"]);
    let input_focus = state.read_with(cx, |state, _| state.voice_input_device_focus.clone());
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(input_focus.clone()));
        })
        .unwrap();
    click(&mut view, "voice-input-device-btn");
    state.update(cx, |state, cx| {
        state.device_lists = Some(DeviceLists {
            inputs: vec!["Mic A".into(), "Mic B".into()],
            outputs: vec!["Out A".into(), "Out B".into()],
            default_input: Some("Mic A".into()),
            default_output: Some("Out A".into()),
        });
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &["call-device-picker"], &[]);
    click(&mut view, "call-device-in-Mic B");
    window
        .update(cx, |_, window, cx| {
            assert_eq!(window.focused(cx), Some(input_focus));
        })
        .unwrap();
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.audio_settings.input,
            DeviceChoice::Named("Mic B".into())
        );
        assert!(state.call_device_menu.is_none());
        assert_eq!(state.call_devices, Some(("Mic A".into(), "Out A".into())));
    });
    match commands.try_recv() {
        Ok(Command::SetAudioDevices(settings)) => {
            assert_eq!(settings.input, DeviceChoice::Named("Mic B".into()));
        }
        _ => panic!("expected audio settings save"),
    }
    state.update(cx, |state, cx| {
        state.apply(Reply::AudioSettingsSaveFailed, cx);
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &["call-device-error"], &["call-device-picker"]);
}

#[gpui::test]
fn rendered_voice_participants_show_state_and_volume_entry(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![Channel {
            id: "voice-1".into(),
            name: "Lounge".into(),
            kind: ChannelKind::Voice,
            archived: false,
        }];
        state.servers[0].chat.voice_presence = Some(HashMap::from([(
            "voice-1".to_owned(),
            vec![
                VoiceParticipant {
                    member_id: "bob".into(),
                    display_name: "Bob".into(),
                    muted: false,
                    speaking: true,
                },
                VoiceParticipant {
                    member_id: "carol".into(),
                    display_name: "Carol".into(),
                    muted: true,
                    speaking: false,
                },
            ],
        )]));
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(760.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "participant-bob",
            "participant-carol",
            "gain-toggle-bob",
            "gain-toggle-carol",
        ],
        &["gain-track-bob"],
    );
    click(&mut view, "gain-toggle-bob");
    view.run_until_parked();
    expect_controls(&mut view, &["gain-track-bob"], &[]);
    state.read_with(cx, |state, _| {
        let origin = &state.servers[0].origin;
        assert!(
            state
                .gain_open
                .as_ref()
                .is_some_and(|(open_origin, id)| open_origin == origin && id == "bob")
        );
    });
}
