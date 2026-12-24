use super::*;

#[test]
fn message_timestamps_and_day_labels_use_local_time() {
    let offset = UtcOffset::from_hms(-5, 0, 0).unwrap();
    let instant = time::Date::from_calendar_date(2026, time::Month::December, 23)
        .unwrap()
        .with_hms(2, 5, 9)
        .unwrap()
        .assume_utc();
    let ms = instant.unix_timestamp() * 1000;
    assert_eq!(
        short_local_timestamp(ms, offset).as_deref(),
        Some("9:05 PM")
    );
    assert_eq!(
        full_local_timestamp(ms, offset),
        Some("Tuesday, December 22, 2026 at 9:05:09 PM UTC-05:00".to_owned())
    );

    let today = time::Date::from_calendar_date(2026, time::Month::December, 23).unwrap();
    assert_eq!(day_separator_label(today, today), "Today");
    assert_eq!(
        day_separator_label(today.previous_day().unwrap(), today),
        "Yesterday"
    );
    assert_eq!(
        day_separator_label(
            time::Date::from_calendar_date(2026, time::Month::December, 21).unwrap(),
            today
        ),
        "December 21, 2026"
    );
}

#[gpui::test]
fn rendered_history_groups_messages_and_marks_days_and_unread(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let base = 1_700_000_000_000;
    let day = 24 * 60 * 60 * 1000;
    let mut first = channel_message(1, "general", "bob", "Bob", "One", None);
    first.message.sent_at_unix_ms = Some(base);
    let mut second = channel_message(2, "general", "bob", "Bob", "Two", None);
    second.message.sent_at_unix_ms = Some(base + 60_000);
    let mut third = channel_message(3, "general", "bob", "Bob", "Three", None);
    third.message.sent_at_unix_ms = Some(base + 10 * 60_000);
    let mut fourth = channel_message(4, "general", "carol", "Carol", "Four", None);
    fourth.message.sent_at_unix_ms = Some(base + 11 * 60_000);
    let mut fifth = channel_message(5, "general", "bob", "Bob", "Five", None);
    fifth.message.sent_at_unix_ms = Some(base + day);
    let mut sixth = channel_message(6, "general", "bob", "Bob", "Six", None);
    sixth.message.sent_at_unix_ms = Some(base + day + 60_000);
    let mut seventh = channel_message(7, "general", "bob", "Bob", "Seven", None);
    seventh.message.sent_at_unix_ms = Some(base + day + 90_000);
    seventh.message.reply_to = Some(ReplyPreview {
        id: 5,
        author_id: "bob".into(),
        author_name: "Bob".into(),
        excerpt: "Five".into(),
        sent_at_unix_ms: Some(base + day),
    });
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([
                (1, first),
                (2, second),
                (3, third),
                (4, fourth),
                (5, fifth),
                (6, sixth),
                (7, seventh),
            ]),
            cx,
        );
        let conversation = state.servers[0].chat.conversation.as_mut().unwrap();
        conversation.visit.refresh_marker(|| Some(2));
        conversation.visit.observe_history(
            None,
            conversation
                .messages
                .values()
                .map(|row| (row.message.id, row.message.author_id.as_str())),
            "me",
        );
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    expect_controls(
        &mut view,
        &[
            "message-0-1",
            "message-0-2",
            "message-author-0-1",
            "timestamp-0-1",
            "message-author-0-3",
            "timestamp-0-3",
            "message-author-0-4",
            "message-author-0-5",
            "message-author-0-7",
            "day-separator-1",
            "day-separator-5",
            "unread-divider-3",
        ],
        &[
            "message-author-0-2",
            "timestamp-0-2",
            "message-author-0-6",
            "timestamp-0-6",
            "day-separator-2",
            "day-separator-3",
            "day-separator-6",
            "unread-divider-1",
        ],
    );
}

#[gpui::test]
fn history_captures_unread_divider_once_for_the_visit(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.connection = Conn::Online(1);
        state.servers[0]
            .chat
            .expected
            .push_back(Expected::History(1));
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            awaiting: Some(1),
            visit: ConversationVisit::new(Some(1)),
            ..Conversation::default()
        });
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "general".into(),
                before: None,
                messages: vec![
                    channel_message(1, "general", "bob", "Bob", "Read", None).message,
                    channel_message(2, "general", "bob", "Bob", "New", None).message,
                    channel_message(3, "general", "bob", "Bob", "Newer", None).message,
                ],
                has_more: false,
            },
            cx,
        );
        let conversation = state.servers[0].chat.conversation.as_ref().unwrap();
        assert_eq!(conversation.visit.unread_divider(), Some(2));
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaryUpdated {
                summary: ChannelSummary {
                    channel_id: "general".into(),
                    latest_message_id: Some(3),
                    latest_mention_id: None,
                    last_read_message_id: Some(3),
                    unread_count: 0,
                    mention_count: 0,
                },
            },
            cx,
        );
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .visit
                .unread_divider(),
            Some(2)
        );

        state.servers[0]
            .chat
            .expected
            .push_back(Expected::History(2));
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            awaiting: Some(2),
            visit: ConversationVisit::new(Some(3)),
            ..Conversation::default()
        });
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "general".into(),
                before: None,
                messages: vec![
                    channel_message(1, "general", "bob", "Bob", "Read", None).message,
                    channel_message(2, "general", "bob", "Bob", "Read", None).message,
                    channel_message(3, "general", "bob", "Bob", "Read", None).message,
                ],
                has_more: false,
            },
            cx,
        );
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .visit
                .unread_divider(),
            None
        );
    });
}

#[gpui::test]
fn rendered_direct_history_groups_messages_and_marks_days_and_unread(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let base = 1_700_000_000_000;
    let day = 24 * 60 * 60 * 1000;
    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Online(7);
        state.dm_view = true;
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        let mut open = DirectChat::new("c-bob".into());
        open.loaded = true;
        open.messages.insert(
            1,
            DirectVisible::from(message(1, "c-bob", "bob", "Bob", "One", base)),
        );
        open.messages.insert(
            2,
            DirectVisible::from(message(2, "c-bob", "bob", "Bob", "Two", base + 60_000)),
        );
        open.messages.insert(
            3,
            DirectVisible::from(message(3, "c-bob", "bob", "Bob", "Three", base + day)),
        );
        open.visit.refresh_marker(|| Some(1));
        open.visit.observe_history(
            None,
            open.messages
                .values()
                .map(|row| (row.message.id, row.message.author_id.as_str())),
            "me",
        );
        state.servers[0].chat.direct.open = Some(open);
        cx.notify();
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    expect_controls(
        &mut view,
        &[
            "message-0-1",
            "message-0-2",
            "message-0-3",
            "message-author-0-1",
            "timestamp-0-1",
            "message-author-0-3",
            "timestamp-0-3",
            "day-separator-1",
            "day-separator-3",
            "unread-divider-2",
        ],
        &[
            "message-author-0-2",
            "timestamp-0-2",
            "day-separator-2",
            "unread-divider-1",
        ],
    );
}

#[gpui::test]
fn refreshed_direct_list_marker_prevents_false_unread_divider(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Online(1);
        let mut open = DirectChat::new("c-bob".into());
        open.awaiting = Some(1);
        state.servers[0].chat.direct.open = Some(open);
        let mut listed = conversation("c-bob", member("bob", "Bob"), true, None);
        listed.last_read_message_id = Some(3);
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![listed],
            },
            cx,
        );
        state.servers[0]
            .chat
            .expected
            .push_back(Expected::DirectHistory {
                conversation_id: "c-bob".into(),
                read_id: 1,
            });
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![
                    message(1, "c-bob", "bob", "Bob", "Read", 1),
                    message(2, "c-bob", "bob", "Bob", "Read too", 2),
                    message(3, "c-bob", "bob", "Bob", "Latest read", 3),
                ],
                has_more: false,
            },
            cx,
        );
        assert_eq!(
            state.servers[0]
                .chat
                .direct
                .open
                .as_ref()
                .unwrap()
                .visit
                .unread_divider(),
            None
        );
    });
}

#[gpui::test]
fn direct_read_ack_before_history_keeps_the_visit_divider(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Online(1);
        let mut listed = conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            Some(message(3, "c-bob", "bob", "Bob", "Latest", 3)),
        );
        listed.last_read_message_id = Some(1);
        state.servers[0].chat.direct.conversations = vec![listed.clone()];
        state.select_dm(0, "c-bob".into(), cx);
        assert!(
            std::iter::from_fn(|| commands.try_recv().ok()).any(|command| matches!(
                command,
                Command::Text(_, _, text::Command::Request {
                    request: TextRequest::DirectMarkRead { conversation_id, message_id: Some(3) },
                    ..
                }) if conversation_id == "c-bob"
            ))
        );

        listed.last_read_message_id = Some(3);
        listed.unread_count = 0;
        state.apply_text_event(
            0,
            TextEvent::DirectConversationUpdated {
                conversation: listed,
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![
                    message(1, "c-bob", "bob", "Bob", "Read", 1),
                    message(2, "c-bob", "bob", "Bob", "First unread", 2),
                    message(3, "c-bob", "bob", "Bob", "Latest", 3),
                ],
                has_more: false,
            },
            cx,
        );
        let visit = &state.servers[0].chat.direct.open.as_ref().unwrap().visit;
        assert_eq!(visit.unread_divider(), Some(2));
    });
}

#[gpui::test]
fn rendered_jump_to_present_tracks_new_messages_while_scrolled_away(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            (1..=40)
                .map(|id| {
                    (
                        id,
                        channel_message(id, "general", "bob", "Bob", "Message", None),
                    )
                })
                .collect(),
            cx,
        );
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(view.debug_bounds("jump-present-btn").is_none());
    state.update(cx, |state, cx| {
        let scroll = &state.servers[0].chat.scroll;
        assert!(scroll.max_offset().y > px(400.));
        scroll.set_offset(gpui::point(px(0.), px(-340.)));
        assert!(!state.at_bottom(0));
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("send-btn").is_some());
    expect_controls(&mut view, &["jump-present-btn"], &[]);
    let away_offset = state.read_with(cx, |state, _| state.servers[0].chat.scroll.offset());

    state.update(cx, |state, cx| {
        let message = channel_message(41, "general", "bob", "Bob", "Arrived while away", None);
        state.apply_text_event(
            0,
            TextEvent::Message {
                message: message.message,
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .visit
                .unseen_count(),
            1
        );
        assert_eq!(state.servers[0].chat.scroll.offset(), away_offset);
    });
    expect_controls(&mut view, &["jump-present-btn"], &[]);
    click(&mut view, "jump-present-btn");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        let conversation = state.servers[0].chat.conversation.as_ref().unwrap();
        assert_eq!(conversation.visit.unseen_count(), 0);
        let scroll = &state.servers[0].chat.scroll;
        assert!(scroll.offset().y <= -scroll.max_offset().y + px(2.0));
    });
    assert!(view.debug_bounds("jump-present-btn").is_none());

    state.update(cx, |state, cx| {
        let message = channel_message(42, "general", "bob", "Bob", "At the bottom", None);
        state.apply_text_event(
            0,
            TextEvent::Message {
                message: message.message,
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        let conversation = state.servers[0].chat.conversation.as_ref().unwrap();
        assert_eq!(conversation.visit.unseen_count(), 0);
        let scroll = &state.servers[0].chat.scroll;
        assert!(scroll.offset().y <= -scroll.max_offset().y + px(2.0));
    });
    assert!(view.debug_bounds("jump-present-btn").is_none());
}

#[test]
fn typing_status_uses_names_and_filters_expired_peers() {
    let mut peers = HashMap::new();
    assert_eq!(typing_status(&peers), None);
    peers.insert(
        "a".to_owned(),
        TypingPeer {
            display_name: "Alice".to_owned(),
            expires_at: Instant::now() + Duration::from_secs(2),
        },
    );
    assert_eq!(typing_status(&peers).as_deref(), Some("Alice is typing…"));
    peers.insert(
        "b".to_owned(),
        TypingPeer {
            display_name: "Bob".to_owned(),
            expires_at: Instant::now() + Duration::from_secs(2),
        },
    );
    assert_eq!(
        typing_status(&peers).as_deref(),
        Some("Several people are typing…")
    );
    peers.get_mut("a").unwrap().expires_at = Instant::now() - Duration::from_secs(1);
    assert_eq!(typing_status(&peers).as_deref(), Some("Bob is typing…"));
    peers.get_mut("b").unwrap().expires_at = Instant::now() - Duration::from_secs(1);
    assert_eq!(typing_status(&peers), None);
}

#[gpui::test]
fn client_typing_updates_throttle_and_clear_on_changes(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.servers[0].channels = vec![
            text_channel("general", "General", false),
            text_channel("random", "Random", false),
        ];
    });
    while commands.try_recv().is_ok() {}

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("hello".into(), String::new(), cx);
        });
    });
    let mut initial = Vec::new();
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) = commands.try_recv()
    {
        if let TextRequest::Typing { channel_id, typing } = request {
            initial.push((channel_id, typing));
        }
    }
    assert_eq!(initial, vec![("general".to_string(), true)]);

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("hello again".into(), String::new(), cx);
        });
    });
    let mut throttled = Vec::new();
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) = commands.try_recv()
    {
        if let TextRequest::Typing { .. } = request {
            throttled.push(request);
        }
    }
    assert!(throttled.is_empty());

    state.update(cx, |state, cx| {
        let (target, _) = state.servers[0].chat.typing_sent.clone().unwrap();
        state.servers[0].chat.typing_sent = Some((target, Instant::now() - Duration::from_secs(3)));
        state.periodic_tick(cx);
    });
    let mut refreshed = Vec::new();
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) = commands.try_recv()
    {
        if let TextRequest::Typing { channel_id, typing } = request {
            refreshed.push((channel_id, typing));
        }
    }
    assert_eq!(refreshed, vec![("general".to_string(), true)]);

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content(String::new(), String::new(), cx);
        });
    });
    let mut cleared = Vec::new();
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) = commands.try_recv()
    {
        if let TextRequest::Typing { channel_id, typing } = request {
            cleared.push((channel_id, typing));
        }
    }
    assert_eq!(cleared, vec![("general".to_string(), false)]);

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("move".into(), String::new(), cx);
        });
    });
    while commands.try_recv().is_ok() {}
    state.update(cx, |state, cx| {
        state.select_channel("random".into(), cx);
    });
    let mut switched = Vec::new();
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) = commands.try_recv()
    {
        if let TextRequest::Typing { channel_id, typing } = request {
            switched.push((channel_id, typing));
        }
    }
    assert_eq!(switched, vec![("general".to_string(), false)]);

    state.update(cx, |state, cx| {
        state.dm_view = true;
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        state.select_dm(0, "c-bob".into(), cx);
        state.composer.update(cx, |input, cx| {
            input.set_content("dm typing".into(), String::new(), cx);
        });
    });
    let mut direct_started = Vec::new();
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) = commands.try_recv()
    {
        if let TextRequest::DirectTyping {
            conversation_id,
            typing,
        } = request
        {
            direct_started.push((conversation_id, typing));
        }
    }
    assert_eq!(direct_started, vec![("c-bob".to_string(), true)]);
    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content(String::new(), String::new(), cx);
        });
    });
    let mut direct_stopped = Vec::new();
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) = commands.try_recv()
    {
        if let TextRequest::DirectTyping {
            conversation_id,
            typing,
        } = request
        {
            direct_stopped.push((conversation_id, typing));
        }
    }
    assert_eq!(direct_stopped, vec![("c-bob".to_string(), false)]);
}

#[gpui::test]
fn client_typing_peers_show_for_selected_channel_and_clear(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(1, channel_message(1, "general", "me", "Me", "Mine", None))]),
            cx,
        );
        let self_id = state.servers[0].self_id.clone();
        state.apply_text_event(
            0,
            TextEvent::Typing {
                channel_id: "general".into(),
                member_id: self_id,
                member_name: "Me".into(),
                typing: true,
            },
            cx,
        );
        assert!(state.servers[0].chat.typing_peers.is_empty());
        state.apply_text_event(
            0,
            TextEvent::Typing {
                channel_id: "general".into(),
                member_id: "bob".into(),
                member_name: "Bob".into(),
                typing: true,
            },
            cx,
        );
        assert_eq!(
            typing_status(&state.servers[0].chat.typing_peers).as_deref(),
            Some("Bob is typing…")
        );
        state.servers[0]
            .chat
            .typing_peers
            .get_mut("bob")
            .unwrap()
            .expires_at = Instant::now() - Duration::from_secs(1);
        state.periodic_tick(cx);
        assert!(state.servers[0].chat.typing_peers.is_empty());

        state.apply_text_event(
            0,
            TextEvent::Typing {
                channel_id: "general".into(),
                member_id: "bob".into(),
                member_name: "Bob".into(),
                typing: true,
            },
            cx,
        );
        let message = channel_message(2, "general", "bob", "Bob", "Done", None);
        state.apply_text_event(
            0,
            TextEvent::Message {
                message: message.message,
            },
            cx,
        );
        assert!(state.servers[0].chat.typing_peers.is_empty());

        state.apply_text_event(
            0,
            TextEvent::Typing {
                channel_id: "general".into(),
                member_id: "bob".into(),
                member_name: "Bob".into(),
                typing: true,
            },
            cx,
        );
        state.apply_text_update(0, text::Update::Disconnected("offline".into()), cx);
        assert!(state.servers[0].chat.typing_peers.is_empty());
        assert!(state.servers[0].chat.typing_sent.is_none());
    });

    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Online(8);
        state.dm_view = true;
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        state.select_dm(0, "c-bob".into(), cx);
        state.apply_text_event(
            0,
            TextEvent::DirectTyping {
                conversation_id: "c-bob".into(),
                member_id: "bob".into(),
                member_name: "Bob".into(),
                typing: true,
            },
            cx,
        );
        assert_eq!(
            typing_status(&state.servers[0].chat.typing_peers).as_deref(),
            Some("Bob is typing…")
        );
        state.select_channel("general".into(), cx);
        assert!(state.servers[0].chat.typing_peers.is_empty());
    });
}

#[gpui::test]
fn rendered_typing_indicator_shows_and_clears(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(&mut view, &[], &["typing-indicator"]);
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Typing {
                channel_id: "general".into(),
                member_id: "bob".into(),
                member_name: "Bob".into(),
                typing: true,
            },
            cx,
        );
    });
    view.run_until_parked();
    expect_controls(&mut view, &["typing-indicator"], &[]);
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Typing {
                channel_id: "general".into(),
                member_id: "bob".into(),
                member_name: "Bob".into(),
                typing: false,
            },
            cx,
        );
    });
    view.run_until_parked();
    expect_controls(&mut view, &[], &["typing-indicator"]);
}
