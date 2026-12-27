use super::*;

#[gpui::test]
fn direct_list_open_history_and_server_markers(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let last_bob = message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000);
    let mut bob = conversation("c-bob", member("bob", "Bob"), true, Some(last_bob));
    bob.unread_count = 1;
    let conversations = vec![
        bob,
        conversation(
            "c-carol",
            member("carol", "Carol"),
            true,
            Some(message(7, "c-carol", "me", "Me", "yo", 1_700_000_007_000)),
        ),
    ];
    state.update(cx, |state, cx| {
        state.apply_text_event(0, TextEvent::DirectConversations { conversations }, cx);
        assert_eq!(state.servers[0].chat.direct.conversations.len(), 2);
        assert_eq!(state.servers[0].chat.direct.conversations[0].id, "c-bob");
        assert!(state.servers[0].chat.direct.list_loaded);
        state.select_dm(0, "c-bob".into(), cx);
        assert!(state.servers[0].chat.direct.open.is_some());
        assert_eq!(state.composer.read(cx).placeholder, "Message to Bob");
    });
    let mut marked = false;
    let mut read = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(_, 3, text::Command::Request { request, .. }) = command {
            match request {
                TextRequest::DirectMarkRead {
                    conversation_id,
                    message_id,
                } if conversation_id == "c-bob" && message_id == Some(9) => marked = true,
                TextRequest::DirectRead {
                    conversation_id,
                    before: None,
                } if conversation_id == "c-bob" => read = true,
                _ => {}
            }
        }
    }
    assert!(marked, "opening an unread DM advances its server marker");
    assert!(read);
    assert!(load_dm_reads(dir.path()).is_empty());

    state.update(cx, |state, cx| {
        let mut updated = conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            Some(message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000)),
        );
        updated.last_read_message_id = Some(9);
        state.apply_text_event(
            0,
            TextEvent::DirectConversationUpdated {
                conversation: updated,
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![
                    message(8, "c-bob", "bob", "Bob", "first", 1_700_000_008_000),
                    message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000),
                ],
                has_more: true,
            },
            cx,
        );
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert!(open.loaded);
        assert_eq!(open.messages.len(), 2);
        assert_eq!(open.oldest, Some(8));
        assert!(open.has_more);
        assert!(open.awaiting.is_none());
        let conversation = state.servers[0]
            .chat
            .direct
            .conversations
            .iter()
            .find(|conversation| conversation.id == "c-bob")
            .unwrap();
        assert_eq!(conversation.last_read_message_id, Some(9));
        assert_eq!(conversation.unread_count, 0);
    });
}

#[gpui::test]
fn direct_send_pending_accept_reject_retry(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
    });
    let _ = receiver.try_recv(); // DirectRead
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: Vec::new(),
                has_more: false,
            },
            cx,
        );
        state.composer.update(cx, |input, cx| {
            input.set_content("hello bob".into(), String::new(), cx)
        });
        state.submit_composer(cx);
        assert_eq!(state.servers[0].chat.pending.len(), 1);
        assert_eq!(state.composer.read(cx).content, "");
    });
    let (send_id, sent_body) = match receiver.try_recv() {
        Ok(Command::Text(
            _,
            3,
            text::Command::Request {
                request:
                    TextRequest::DirectSend {
                        conversation_id,
                        send_id,
                        body,
                        ..
                    },
                ..
            },
        )) => {
            assert_eq!(conversation_id, "c-bob");
            assert_eq!(body, "hello bob");
            (send_id, body)
        }
        other => panic!("expected direct send command, got {}", other.is_ok()),
    };
    assert!(!sent_body.is_empty());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectAccepted {
                send_id: send_id.clone(),
                message: Some(message(
                    10,
                    "c-bob",
                    "me",
                    "Me",
                    "hello bob",
                    1_700_000_010_000,
                )),
            },
            cx,
        );
        assert!(state.servers[0].chat.pending.is_empty());
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert!(open.messages.contains_key(&10));
        assert_eq!(
            state.servers[0].chat.direct.conversations[0]
                .last_message
                .as_ref()
                .unwrap()
                .id,
            10
        );
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(_, _, text::Command::Request {
            request: TextRequest::DirectMarkRead { conversation_id, message_id: Some(10) },
            ..
        })) if conversation_id == "c-bob"
    ));
    // Rejected pending sends are marked failed and can be retried.
    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("retry me".into(), String::new(), cx)
        });
        state.submit_composer(cx);
    });
    let retry_id = match receiver.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::DirectSend { send_id, .. },
                ..
            },
        )) => send_id,
        _ => panic!("expected second direct send"),
    };
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Rejected {
                send_id: Some(retry_id.clone()),
                message: "nope".into(),
            },
            cx,
        );
        let pending = &state.servers[0].chat.pending;
        assert!(matches!(&pending[0].status, SendStatus::Failed(message) if message == "nope"));
        state.retry_pending(0, &retry_id);
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(_, _, text::Command::Request { request: TextRequest::DirectSend { send_id, .. }, .. })) if send_id == retry_id
    ));
}

#[gpui::test]
fn removed_member_keeps_history_but_blocks_send(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
    });
    let _ = receiver.try_recv();
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![message(1, "c-bob", "bob", "Bob", "old", 1_700_000_001_000)],
                has_more: false,
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation(
                    "c-bob",
                    member("bob", "Bob"),
                    false,
                    Some(message(1, "c-bob", "bob", "Bob", "old", 1_700_000_001_000)),
                )],
            },
            cx,
        );
        assert!(!state.direct_available(0));
        assert_eq!(
            state.servers[0]
                .chat
                .direct
                .open
                .as_ref()
                .unwrap()
                .messages
                .len(),
            1
        );
        state.composer.update(cx, |input, cx| {
            input.set_content("should not send".into(), String::new(), cx)
        });
        state.submit_composer(cx);
        assert!(state.servers[0].chat.pending.is_empty());
        assert_eq!(state.composer.read(cx).content, "should not send");
    });
    while let Ok(command) = receiver.try_recv() {
        assert!(
            !matches!(
                command,
                Command::Text(
                    _,
                    _,
                    text::Command::Request {
                        request: TextRequest::DirectSend { .. },
                        ..
                    }
                )
            ),
            "removed conversation must not send"
        );
    }
}

#[gpui::test]
fn direct_open_reuses_pairs_and_drafts_swap(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![
                    conversation("c-bob", member("bob", "Bob"), true, None),
                    conversation("c-carol", member("carol", "Carol"), true, None),
                ],
            },
            cx,
        );
        // Existing pair: start_direct opens locally without DirectOpen.
        state.start_direct(0, "bob".into(), cx);
        assert!(matches!(
            receiver.try_recv(),
            Ok(Command::Text(
                _,
                _,
                text::Command::Request {
                    request: TextRequest::DirectRead { .. },
                    ..
                }
            ))
        ));
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: Vec::new(),
                has_more: false,
            },
            cx,
        );
        state.composer.update(cx, |input, cx| {
            input.set_content("bob draft".into(), String::new(), cx)
        });
        state.select_dm(0, "c-carol".into(), cx);
        assert_eq!(state.composer.read(cx).content, "");
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-carol".into(),
                before: None,
                messages: Vec::new(),
                has_more: false,
            },
            cx,
        );
        state.composer.update(cx, |input, cx| {
            input.set_content("carol draft".into(), String::new(), cx)
        });
        state.select_dm(0, "c-bob".into(), cx);
        assert_eq!(state.composer.read(cx).content, "bob draft");
        // New pair: sends DirectOpen, then upserts once on response.
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: Vec::new(),
                has_more: false,
            },
            cx,
        );
        while receiver.try_recv().is_ok() {}
        state.start_direct(0, "dave".into(), cx);
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(_, _, text::Command::Request { request: TextRequest::DirectOpen { member_id }, .. })) if member_id == "dave"
    ));
    state.update(cx, |state, cx| {
        let dave_conv = conversation("c-dave", member("dave", "Dave"), true, None);
        state.apply_text_event(
            0,
            TextEvent::DirectConversation {
                conversation: dave_conv.clone(),
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectConversation {
                conversation: dave_conv,
            },
            cx,
        );
        assert_eq!(state.servers[0].chat.direct.conversations.len(), 3);
        assert_eq!(
            state.servers[0]
                .chat
                .direct
                .open
                .as_ref()
                .unwrap()
                .conversation_id,
            "c-dave"
        );
        assert!(state.servers[0].chat.direct.opening.is_none());
    });
}

#[gpui::test]
fn latest_history_gap_replaces_page(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
    });
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: (1..=5)
                    .map(|id| {
                        message(
                            id,
                            "c-bob",
                            "bob",
                            "Bob",
                            "old",
                            1_700_000_000_000 + id * 1000,
                        )
                    })
                    .collect(),
                has_more: false,
            },
            cx,
        );
        state.read_direct(0, None);
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: (100..=149)
                    .map(|id| {
                        message(
                            id,
                            "c-bob",
                            "bob",
                            "Bob",
                            "new",
                            1_700_000_000_000 + id * 1000,
                        )
                    })
                    .collect(),
                has_more: true,
            },
            cx,
        );
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert_eq!(open.oldest, Some(100));
        assert_eq!(open.messages.len(), 50);
        assert!(open.has_more);
        assert!(!open.messages.contains_key(&1));
        state.read_direct(0, None);
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![
                    message(145, "c-bob", "bob", "Bob", "new", 1_700_000_145_000),
                    message(150, "c-bob", "bob", "Bob", "newest", 1_700_000_150_000),
                ],
                has_more: false,
            },
            cx,
        );
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert_eq!(open.oldest, Some(100));
        assert_eq!(open.messages.len(), 51);
        assert!(open.has_more);
        assert!(open.messages.contains_key(&150));
    });
}

#[gpui::test]
fn unread_markers_only_advance_while_selected(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = Origin::parse("https://other.example").unwrap();
    state.update(cx, |state, cx| {
        let mut second = server(&Options { origin });
        second.name = Some("Other".into());
        state.servers.push(second);
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
    });
    while receiver.try_recv().is_ok() {}
    state.update(cx, |state, cx| {
        state.selected = Some(1);
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![message(
                    3,
                    "c-bob",
                    "bob",
                    "Bob",
                    "hidden",
                    1_700_000_003_000,
                )],
                has_more: false,
            },
            cx,
        );
    });
    while let Ok(command) = receiver.try_recv() {
        assert!(
            !matches!(
                command,
                Command::Text(
                    _,
                    _,
                    text::Command::Request {
                        request: TextRequest::DirectMarkRead { .. },
                        ..
                    }
                )
            ),
            "background conversation must not clear unread"
        );
    }
    state.update(cx, |state, cx| {
        state.selected = Some(0);
        state.read_direct(0, None);
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![message(
                    3,
                    "c-bob",
                    "bob",
                    "Bob",
                    "visible",
                    1_700_000_003_000,
                )],
                has_more: false,
            },
            cx,
        );
    });
    let mut marked = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(
            _,
            _,
            text::Command::Request {
                request:
                    TextRequest::DirectMarkRead {
                        conversation_id,
                        message_id,
                    },
                ..
            },
        ) = command
            && conversation_id == "c-bob"
            && message_id == Some(3)
        {
            marked = true;
        }
    }
    assert!(marked, "visible conversation advances its server marker");
}

#[gpui::test]
fn channel_selection_cancels_pending_direct_open(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels.push(Channel {
            id: "chan".into(),
            name: "General".into(),
            kind: ChannelKind::Text,
            archived: false,
        });
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
        state.select_channel("chan".into(), cx);
        assert!(state.servers[0].chat.direct.open.is_none());
        state.start_direct(0, "dave".into(), cx);
        assert_eq!(
            state.servers[0].chat.direct.opening.as_deref(),
            Some("dave")
        );
        state.select_channel("chan".into(), cx);
        assert!(state.servers[0].chat.direct.opening.is_none());
        state.apply_text_event(
            0,
            TextEvent::DirectConversation {
                conversation: conversation("c-dave", member("dave", "Dave"), true, None),
            },
            cx,
        );
        assert!(
            state.servers[0].chat.direct.open.is_none(),
            "late open must not steal channel"
        );
    });
}

#[gpui::test]
fn aggregate_rows_merge_servers_and_filter(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin_b = Origin::parse("https://second.example").unwrap();
    state.update(cx, |state, cx| {
        let mut second = server(&Options {
            origin: origin_b.clone(),
        });
        second.name = Some("Second".into());
        second.chat.connection = Conn::Online(8);
        let mut eve = conversation(
            "c-eve",
            member("eve", "Eve"),
            true,
            Some(message(
                4,
                "c-eve",
                "eve",
                "Eve",
                "second server",
                1_700_000_004_000,
            )),
        );
        eve.unread_count = 1;
        second.chat.direct.conversations = vec![eve];
        let mut bob = conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            Some(message(
                3,
                "c-bob",
                "bob",
                "Bob",
                "first server",
                1_700_000_003_000,
            )),
        );
        bob.unread_count = 1;
        state.servers[0].chat.direct.conversations = vec![bob];
        state.servers.push(second);
        let all = aggregate_direct_rows(&state.servers, &state.thumbnails, None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, "c-eve");
        assert_eq!(all[0].server_index, 1);
        assert_eq!(all[0].server_label, "Second");
        assert!(all[0].unread);
        assert_eq!(all[1].id, "c-bob");
        assert_eq!(all[1].server_label, "Server");
        let filtered = aggregate_direct_rows(
            &state.servers,
            &state.thumbnails,
            Some(&state.servers[1].origin),
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "c-eve");
        state.dm_filter = Some(state.servers[1].origin.clone());
        let _ = cx;
    });
}

#[gpui::test]
fn opening_other_server_dm_switches_server_without_polling(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin_b = Origin::parse("https://second.example").unwrap();
    state.update(cx, |state, cx| {
        let mut second = server(&Options {
            origin: origin_b.clone(),
        });
        second.name = Some("Second".into());
        second.chat.connection = Conn::Online(8);
        second.chat.direct.conversations = vec![conversation(
            "c-eve",
            member("eve", "Eve"),
            true,
            Some(message(4, "c-eve", "eve", "Eve", "hi", 1_700_000_004_000)),
        )];
        state.servers.push(second);
        state.selected = Some(0);
        state.loaded = true;
        state.open_aggregate_dm(1, "c-eve".into(), cx);
        assert_eq!(state.selected, Some(1));
        assert_eq!(
            state.servers[1]
                .chat
                .direct
                .open
                .as_ref()
                .unwrap()
                .conversation_id,
            "c-eve"
        );
        assert_eq!(state.composer.read(cx).placeholder, "Message to Eve");
        state.tick_count = 19;
        state.periodic_tick(cx);
    });
    let mut requests = Vec::new();
    let mut read_requested = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(origin, _, text::Command::Request { request, .. }) = command {
            match request {
                TextRequest::DirectRead {
                    conversation_id, ..
                } => {
                    assert_eq!(conversation_id, "c-eve");
                    read_requested = true;
                }
                TextRequest::DirectList => requests.push(origin.as_str().to_owned()),
                _ => {}
            }
        }
    }
    assert!(
        read_requested,
        "opening a DM should request its latest history"
    );
    assert!(
        requests.len() <= 1 && requests.iter().all(|origin| origin == origin_b.as_str()),
        "opening a DM should only load the selected server, got {requests:?}"
    );
}

#[gpui::test]
fn dm_view_is_outside_server_and_restores_channel_draft(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            ..Conversation::default()
        });
        state.drafts.insert(
            ShellState::draft_key(&origin, "general"),
            "channel draft".into(),
        );
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        state.servers[0].chat.direct.open = Some(DirectChat::new("c-bob".into()));
        state.dm_view = true;
        state.dm_picker_open = true;
        state.composer.update(cx, |input, cx| {
            input.set_content("dm draft".into(), "Message to Bob".into(), cx)
        });
        state.open_server(0, cx);
        assert!(!state.dm_view);
        assert!(!state.dm_picker_open);
        assert!(state.servers[0].chat.direct.open.is_none());
        assert_eq!(state.composer.read(cx).value(), "channel draft");
        assert_eq!(
            state
                .drafts
                .get(&ShellState::dm_draft_key(&origin, "c-bob"))
                .map(String::as_str),
            Some("dm draft")
        );
    });
}

#[gpui::test]
fn opening_member_from_server_enters_dm_view(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].chat.direct.conversations = vec![conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            Some(message(9, "c-bob", "bob", "Bob", "hi", 1_700_000_009_000)),
        )];
        state.open_member_dm(0, "bob".into(), cx);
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
    state.update(cx, |state, cx| {
        state.open_dm_view(cx);
        state.open_server(0, cx);
        assert!(!state.dm_view);
        assert!(state.servers[0].chat.direct.open.is_none());
    });
}

#[gpui::test]
fn late_direct_burst_message_fills_history_without_regressing_summary(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let first = message(1, "c-bob", "bob", "Bob", "first", 1_700_000_001_000);
    let second = message(2, "c-bob", "bob", "Bob", "second", 1_700_000_002_000);
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation(
                    "c-bob",
                    member("bob", "Bob"),
                    true,
                    Some(second.clone()),
                )],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![second],
                has_more: false,
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectConversationUpdated {
                conversation: conversation(
                    "c-bob",
                    member("bob", "Bob"),
                    true,
                    Some(first.clone()),
                ),
            },
            cx,
        );
        let listed = &state.servers[0].chat.direct.conversations[0];
        assert_eq!(
            listed.last_message.as_ref().map(|message| message.id),
            Some(2)
        );
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert_eq!(
            open.messages.keys().copied().collect::<Vec<_>>(),
            vec![1, 2]
        );
        assert_eq!(open.messages[&1].message.body, first.body);
    });
}

#[gpui::test]
fn direct_live_message_survives_initial_history_loading(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
        state.apply_text_event(
            0,
            TextEvent::DirectConversationUpdated {
                conversation: conversation(
                    "c-bob",
                    member("bob", "Bob"),
                    true,
                    Some(message(
                        5,
                        "c-bob",
                        "bob",
                        "Bob",
                        "live while loading",
                        1_700_000_005_000,
                    )),
                ),
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![message(
                    4,
                    "c-bob",
                    "bob",
                    "Bob",
                    "history",
                    1_700_000_004_000,
                )],
                has_more: false,
            },
            cx,
        );
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert!(open.loaded);
        assert!(open.messages.contains_key(&4));
        assert!(open.messages.contains_key(&5));
    });
}
