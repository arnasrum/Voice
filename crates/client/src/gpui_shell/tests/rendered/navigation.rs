use super::*;

#[gpui::test]
fn quick_switcher_copies_selected_message_text_with_primary_c(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state
            .message_text_context
            .select_for_test("hello world", 0, 5);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let focus = state.read_with(cx, |state, _| state.message_text_context.focus.clone());
    view.update(|window, cx| window.focus(&focus, cx));
    view.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    });
    view.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("hello")
    );
}

#[gpui::test]
fn quick_switcher_searches_messages_and_jumps_to_hit(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.servers[0].chat.expected.clear();
        if let Some(conversation) = state.servers[0].chat.conversation.as_mut() {
            conversation.awaiting = None;
        }
        state.servers[0]
            .channels
            .push(text_channel("random", "Random", false));
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    flush_commands(&mut commands);
    click(&mut view, "composer-input");
    let open_switcher = if cfg!(target_os = "macos") {
        "cmd-k"
    } else {
        "ctrl-k"
    };
    view.simulate_keystrokes(open_switcher);
    view.run_until_parked();
    view.simulate_keystrokes("z z z");
    view.run_until_parked();
    let requests = {
        let mut found = Vec::new();
        while let Ok(command) = commands.try_recv() {
            if let Command::Text(_, _, text::Command::Request { request, .. }) = command
                && let TextRequest::Search { request_id, query } = request
            {
                found.push((request_id, query));
            }
        }
        found
    };
    assert_eq!(
        requests.last().map(|(_, query)| query.as_str()),
        Some("zzz")
    );
    state.update(cx, |state, cx| {
        for (request_id, query) in requests {
            let results = if query == "zzz" {
                vec![MessageSearchHit {
                    channel_id: Some("random".into()),
                    conversation_id: None,
                    message_id: 42,
                    author_id: "bob".into(),
                    author_name: "Bob".into(),
                    body: "found zzz here".into(),
                    sent_at_unix_ms: Some(100),
                }]
            } else {
                Vec::new()
            };
            state.apply_text_event(
                0,
                TextEvent::SearchResults {
                    request_id,
                    query,
                    results,
                },
                cx,
            );
        }
    });
    view.run_until_parked();
    expect_controls(&mut view, &["quick-switcher-message-0"], &[]);
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(!state.quick_switcher.open);
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .map(|conversation| conversation.channel_id.as_str()),
            Some("random")
        );
        assert!(
            state
                .pending_search_jump
                .as_ref()
                .is_some_and(|jump| jump.message_id == 42 && !jump.requested)
        );
    });
    flush_commands(&mut commands);
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "random".into(),
                before: None,
                messages: vec![
                    channel_message(100, "random", "bob", "Bob", "latest", None).message,
                ],
                has_more: true,
            },
            cx,
        );
    });
    view.run_until_parked();
    let jump_read = {
        let mut found = None;
        while let Ok(command) = commands.try_recv() {
            if let Command::Text(_, _, text::Command::Request { request, .. }) = command
                && let TextRequest::Read { channel_id, before } = request
            {
                found = Some((channel_id, before));
            }
        }
        found.expect("jump read request")
    };
    assert_eq!(jump_read.0, "random");
    assert_eq!(jump_read.1, Some(43));
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "random".into(),
                before: Some(43),
                messages: vec![
                    channel_message(42, "random", "bob", "Bob", "found zzz here", None).message,
                ],
                has_more: true,
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.highlight_message, Some(42));
        assert!(state.pending_search_jump.is_none());
        assert!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .is_some_and(|conversation| conversation.messages.contains_key(&42))
        );
    });
}

#[gpui::test]
fn quick_switcher_filters_selects_and_esc_preserves_draft(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.servers[0]
            .channels
            .push(text_channel("random", "Random", false));
        state.servers[0].channels.push(Channel {
            id: "voice".into(),
            name: "Lounge".into(),
            kind: ChannelKind::Voice,
            archived: false,
        });
        state.servers[0].chat.direct.conversations = vec![
            conversation("c-bob", member("bob", "Bob"), true, None),
            conversation("c-carol", member("carol", "Carol"), true, None),
        ];
        state.composer.update(cx, |input, cx| {
            input.set_content("keep draft".into(), "Message #General".into(), cx)
        });
        let labels = |query: &str| {
            state
                .quick_switcher_filtered(query)
                .into_iter()
                .map(|entry| format!("{:?}:{}", entry.kind, entry.label))
                .collect::<Vec<_>>()
        };
        assert!(labels("ran").iter().any(|label| label.contains("Random")));
        assert!(labels("lou").iter().any(|label| label.contains("Lounge")));
        assert!(labels("bob").iter().any(|label| label.contains("Bob")));
        assert!(labels("no-such-result").is_empty());
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "composer-input");
    let open_switcher = if cfg!(target_os = "macos") {
        "cmd-k"
    } else {
        "ctrl-k"
    };
    view.simulate_keystrokes(open_switcher);
    view.run_until_parked();
    expect_controls(&mut view, &["quick-switcher", "quick-switcher-input"], &[]);
    view.simulate_keystrokes(open_switcher);
    view.simulate_keystrokes("down down up");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.quick_switcher.open);
        assert_eq!(state.quick_switcher.selected, 1);
    });
    view.simulate_keystrokes("r a n");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.quick_switcher.input.read(app).value(), "ran");
        let entries = state.quick_switcher_filtered("ran");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "Random");
    });
    view.simulate_keystrokes("down up enter");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(!state.quick_switcher.open);
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .map(|conversation| conversation.channel_id.as_str()),
            Some("random")
        );
    });
    state.update(cx, |state, cx| {
        state.select_channel("general".into(), cx);
        state.composer.update(cx, |input, cx| {
            input.set_content("keep draft".into(), "Message #General".into(), cx)
        });
        cx.notify();
    });
    view.run_until_parked();
    click(&mut view, "conversation-switcher-button");
    expect_controls(&mut view, &["quick-switcher"], &[]);
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &[], &["quick-switcher"]);
    state.read_with(cx, |state, app| {
        assert!(!state.quick_switcher.open);
        assert_eq!(state.composer.read(app).content, "keep draft");
    });

    let open_settings = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    view.simulate_keystrokes(open_settings);
    view.run_until_parked();
    state.read_with(cx, |state, _| assert!(state.show_settings));
    click(&mut view, "settings-tab-Shortcuts");
    expect_controls(&mut view, &["settings-shortcuts"], &[]);
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert!(!state.show_settings);
        assert_eq!(state.composer.read(app).content, "keep draft");
    });

    click(&mut view, "composer-input");
    view.simulate_keystrokes(open_settings);
    view.run_until_parked();
    state.read_with(cx, |state, _| assert!(state.show_settings));
    view.simulate_keystrokes(open_switcher);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.quick_switcher.open);
        assert!(!state.show_settings);
    });
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert!(!state.quick_switcher.open);
        assert_eq!(state.composer.read(app).content, "keep draft");
    });
}

#[gpui::test]
fn unread_cycling_and_context_menu_mark_read_unread(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let other_origin = Origin::parse("https://other.example").unwrap();
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.servers[0]
            .channels
            .push(text_channel("random", "Random", false));
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaries {
                channels: vec![
                    ChannelSummary {
                        channel_id: "general".into(),
                        latest_message_id: Some(10),
                        latest_mention_id: None,
                        last_read_message_id: Some(10),
                        unread_count: 0,
                        mention_count: 0,
                    },
                    ChannelSummary {
                        channel_id: "random".into(),
                        latest_message_id: Some(11),
                        latest_mention_id: None,
                        last_read_message_id: None,
                        unread_count: 1,
                        mention_count: 0,
                    },
                ],
            },
            cx,
        );
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        state.servers[0].chat.direct.conversations[0].unread_count = 1;
        let mut other = server(&Options {
            origin: other_origin.clone(),
        });
        other.name = Some("Other".into());
        other.chat.connection = Conn::Online(8);
        state.servers.push(other);
        state.set_channels(1, vec![text_channel("ops", "Ops", false)], cx);
        state.apply_text_event(
            1,
            TextEvent::ChannelSummaries {
                channels: vec![ChannelSummary {
                    channel_id: "ops".into(),
                    latest_message_id: Some(22),
                    latest_mention_id: None,
                    last_read_message_id: None,
                    unread_count: 1,
                    mention_count: 0,
                }],
            },
            cx,
        );
        assert!(state.cycle_unread_conversation(1, cx));
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .map(|conversation| conversation.channel_id.as_str()),
            Some("random")
        );
        assert!(state.cycle_unread_conversation(1, cx));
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
        assert!(state.cycle_unread_conversation(1, cx));
        assert_eq!(state.selected, Some(1));
        assert_eq!(
            state.servers[1]
                .chat
                .conversation
                .as_ref()
                .map(|conversation| conversation.channel_id.as_str()),
            Some("ops")
        );
        assert!(state.cycle_unread_conversation(-1, cx));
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
        state.leave_dm_view(cx);
        state.select_channel("general".into(), cx);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "composer-input");
    view.simulate_keystrokes("alt-shift-down");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .map(|conversation| conversation.channel_id.as_str()),
            Some("general"),
            "unread cycling must not fire while typing in a text input"
        );
    });
    while receiver.try_recv().is_ok() {}
    right_click(&mut view, "channel-general");
    expect_controls(&mut view, &["conversation-menu"], &[]);
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &[], &["conversation-menu"]);

    // Mark channel unread, then read, from the context menu.
    right_click(&mut view, "channel-general");
    click(&mut view, "conversation-mark-unread");
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Unread)
        );
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::MarkUnread { .. },
                ..
            }
        ))
    ));
    right_click(&mut view, "channel-general");
    click(&mut view, "conversation-mark-read");
    state.read_with(cx, |state, _| {
        assert_eq!(state.channel_marker(0, "general"), None);
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::MarkRead { .. },
                ..
            }
        ))
    ));

    // DM menu toggles read/unread as well.
    state.update(cx, |state, cx| {
        state.servers[0].chat.direct.conversations = vec![conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            Some(message(7, "c-bob", "bob", "Bob", "hi", 10)),
        )];
        state.open_aggregate_dm(0, "c-bob".into(), cx);
    });
    view.run_until_parked();
    while receiver.try_recv().is_ok() {}
    right_click(&mut view, "dm-c-bob");
    click(&mut view, "conversation-mark-unread");
    state.read_with(cx, |state, _| {
        let conversation = state.servers[0]
            .chat
            .direct
            .conversations
            .iter()
            .find(|conversation| conversation.id == "c-bob")
            .unwrap();
        assert_eq!(conversation.unread_count, 1);
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::DirectMarkUnread { .. },
                ..
            }
        ))
    ));
    right_click(&mut view, "dm-c-bob");
    click(&mut view, "conversation-mark-read");
    state.read_with(cx, |state, _| {
        let conversation = state.servers[0]
            .chat
            .direct
            .conversations
            .iter()
            .find(|conversation| conversation.id == "c-bob")
            .unwrap();
        assert_eq!(conversation.unread_count, 0);
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::DirectMarkRead { .. },
                ..
            }
        ))
    ));

    state.update(cx, |state, cx| {
        let summary = state.servers[0]
            .chat
            .channel_summaries
            .get_mut("general")
            .unwrap();
        summary.unread_count = 0;
        summary.mention_count = 0;
        summary.latest_message_id = Some(10);
        let menu = ConversationMenu {
            server_index: 0,
            kind: ConversationMenuKind::Channel("general".into()),
            position: gpui::point(px(0.0), px(0.0)),
        };
        assert!(state.mark_channel_conversation_unread(0, "general", cx));
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Unread)
        );
        state.apply_text_event(
            0,
            TextEvent::ReadMarkerRejected {
                channel_id: Some("general".into()),
                conversation_id: None,
                message: "Cannot mark that message unread.".into(),
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "general"), None);
        assert!(
            state.servers[0]
                .chat
                .notice
                .as_deref()
                .is_some_and(|notice| notice.contains("Cannot"))
        );
        state.servers[0].chat.connection = Conn::Offline("offline".into());
        assert!(!state.conversation_menu_can_toggle(&menu));
    });
}

#[gpui::test]
fn keyboard_shortcut_toggles_selected_conversation_unread(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                channel_message(1, "general", "bob", "Bob", "Unread", None),
            )]),
            cx,
        );
        state.servers[0].chat.channel_summaries.insert(
            "general".into(),
            ChannelSummary {
                channel_id: "general".into(),
                latest_message_id: Some(1),
                latest_mention_id: None,
                last_read_message_id: None,
                unread_count: 1,
                mention_count: 0,
            },
        );
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}
    view.simulate_keystrokes("alt-shift-m");
    view.run_until_parked();
    let mut marked = false;
    while let Ok(command) = commands.try_recv() {
        if let Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::MarkRead { channel_id, .. },
                ..
            },
        ) = command
            && channel_id == "general"
        {
            marked = true;
        }
    }
    assert!(marked, "Alt+Shift+M should mark the selected channel read");
}
