use super::*;

#[gpui::test]
fn closing_window_flushes_pending_draft_synchronously(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let key = ShellState::draft_key(&origin, "general");
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            loaded: true,
            ..Conversation::default()
        });
        state.composer.update(cx, |input, cx| {
            input.set_content("unsaved draft".into(), "Message #General".into(), cx)
        });
        state.note_draft_content("unsaved draft".into());
        assert!(!dir.path().join("drafts.json").exists());
    });

    struct View(Entity<ShellState>);
    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }

    let state_for_window = state.clone();
    let profile_dir = dir.path().to_path_buf();
    let window = cx.add_window(move |window, cx| {
        install_close_handler(window, state_for_window.clone(), profile_dir.clone(), cx);
        View(state_for_window.clone())
    });
    let mut view = gpui::VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(view.simulate_close());
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert_eq!(stored.get(&key).map(String::as_str), Some("unsaved draft"));
}

#[gpui::test]
fn active_message_edit_input_counts_as_focused_for_shortcuts(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                channel_message(1, "general", "me", "Me", "hello", None),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        state.edit_last_message(cx);
        assert!(state.editing.is_some());
    });

    struct View(Entity<ShellState>);
    impl Render for View {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }

    let window = cx.add_window(|_, _| View(state.clone()));
    let view = gpui::VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let focus = state.read_with(cx, |state, cx| {
        state.composer_input().read(cx).focus_handle(cx)
    });
    window
        .update(cx, |_, window, cx| window.focus(&focus, cx))
        .unwrap();
    view.run_until_parked();
    window
        .update(cx, |_, window, cx| {
            assert!(state.read_with(cx, |state, cx| state.text_input_focused(window, cx)));
        })
        .unwrap();
}

#[gpui::test]
fn reply_composer_channel_and_dm_retries_and_clears_on_switch(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![
            text_channel("general", "General", false),
            text_channel("random", "Random", false),
        ];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                channel_message(1, "general", "bob", "Bob", "hello   world", None),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        state.composer.update(cx, |input, cx| {
            input.set_content("channel reply".into(), String::new(), cx)
        });
        assert!(state.start_reply(0, 1, "Bob".into(), "hello   world"));
        assert_eq!(
            state
                .pending_reply
                .as_ref()
                .map(|reply| reply.excerpt.as_str()),
            Some("hello world")
        );
        assert!(state.jump_to_reply(0, 1));
        assert_eq!(state.highlight_message, Some(1));
        assert!(!state.jump_to_reply(0, 99));
        assert_eq!(state.highlight_message, Some(1));
        state.add_mention(0, "bob".into(), cx);
        assert_eq!(
            state.pending_mentions,
            vec![MentionChip {
                id: "bob".into(),
                display_name: "Bob".into(),
            }]
        );
        assert!(state.composer.read(cx).content.contains("@Bob "));
        state.submit_composer(cx);
        assert!(state.pending_reply.is_none());
        assert!(state.pending_mentions.is_empty());
        assert_eq!(state.servers[0].chat.pending.len(), 1);
        assert_eq!(state.servers[0].chat.pending[0].reply_to_id, Some(1));
        assert_eq!(state.servers[0].chat.pending[0].mentions, vec!["bob"]);
    });
    let send_id = match receiver.try_recv().expect("channel send") {
        Command::Text(
            _,
            _,
            text::Command::Request {
                request:
                    TextRequest::Send {
                        channel_id,
                        send_id,
                        body,
                        reply_to_id,
                        mentions,
                        attachments: _,
                    },
                ..
            },
        ) => {
            assert_eq!(channel_id, "general");
            assert_eq!(reply_to_id, Some(1));
            assert_eq!(mentions, vec!["bob"]);
            assert!(body.contains("@Bob "));
            send_id
        }
        _ => panic!("expected channel send"),
    };
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Rejected {
                send_id: Some(send_id.clone()),
                message: "rejected".into(),
            },
            cx,
        );
        let item = &state.servers[0].chat.pending[0];
        assert!(matches!(item.status, SendStatus::Failed(_)));
        assert_eq!(item.reply_to_id, Some(1));
        assert_eq!(item.mentions, vec!["bob"]);
        state.retry_pending(0, &send_id);
    });
    match receiver.try_recv().expect("channel retry") {
        Command::Text(
            _,
            _,
            text::Command::Request {
                request:
                    TextRequest::Send {
                        reply_to_id,
                        mentions,
                        ..
                    },
                ..
            },
        ) => {
            assert_eq!(reply_to_id, Some(1));
            assert_eq!(mentions, vec!["bob"]);
        }
        _ => panic!("expected channel retry"),
    }
    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("draft".into(), String::new(), cx)
        });
        assert!(state.start_reply(0, 1, "Bob".into(), "hello   world"));
        state.cancel_reply();
        assert!(state.pending_reply.is_none());
        assert!(state.start_reply(0, 1, "Bob".into(), "hello   world"));
        state.add_mention(0, "carol".into(), cx);
        let _ = state.jump_to_reply(0, 1);
        state.select_channel("random".into(), cx);
        assert!(state.pending_reply.is_none());
        assert!(state.pending_mentions.is_empty());
        assert!(state.highlight_message.is_none());
        assert!(!state.mention_picker_open);
    });
    while receiver.try_recv().is_ok() {}

    state.update(cx, |state, cx| {
        state.servers[0].chat.direct.conversations = vec![
            conversation("c-bob", member("bob", "Bob"), true, None),
            conversation("c-carol", member("carol", "Carol"), true, None),
        ];
        let mut dm = DirectChat::new("c-bob".into());
        dm.messages.insert(
            10,
            DirectVisible::from(message(
                10,
                "c-bob",
                "bob",
                "Bob",
                "dm target",
                1_700_000_000_000,
            )),
        );
        dm.loaded = true;
        dm.oldest = Some(10);
        state.servers[0].chat.direct.open = Some(dm);
        state.composer.update(cx, |input, cx| {
            input.set_content("dm reply".into(), String::new(), cx)
        });
        assert!(state.start_reply(0, 10, "Bob".into(), "dm target"));
        assert_eq!(
            state
                .pending_reply
                .as_ref()
                .map(|reply| reply.excerpt.as_str()),
            Some("dm target")
        );
        state.add_mention(0, "bob".into(), cx);
        assert!(state.pending_mentions.is_empty());
        assert_eq!(state.composer.read(cx).content, "dm reply");
        state.submit_composer(cx);
        assert!(state.pending_reply.is_none());
    });
    let dm_send_id = match receiver.try_recv().expect("dm send") {
        Command::Text(
            _,
            _,
            text::Command::Request {
                request:
                    TextRequest::DirectSend {
                        conversation_id,
                        send_id,
                        body,
                        reply_to_id,
                        attachments: _,
                    },
                ..
            },
        ) => {
            assert_eq!(conversation_id, "c-bob");
            assert_eq!(body, "dm reply");
            assert_eq!(reply_to_id, Some(10));
            send_id
        }
        _ => panic!("expected dm send"),
    };
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Rejected {
                send_id: Some(dm_send_id.clone()),
                message: "dm rejected".into(),
            },
            cx,
        );
        let pending = &state.servers[0].chat.pending;
        assert!(
            pending
                .iter()
                .any(|item| item.id == send_id && matches!(item.status, SendStatus::Pending(_)))
        );
        assert!(pending.iter().any(|item| {
            item.id == dm_send_id
                && matches!(&item.status, SendStatus::Failed(message) if message == "dm rejected")
        }));
        state.retry_pending(0, &dm_send_id);
    });
    match receiver.try_recv().expect("dm retry") {
        Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::DirectSend { reply_to_id, .. },
                ..
            },
        ) => assert_eq!(reply_to_id, Some(10)),
        _ => panic!("expected dm retry"),
    }
    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("again".into(), String::new(), cx)
        });
        assert!(state.start_reply(0, 10, "Bob".into(), "dm target"));
        assert!(state.jump_to_reply(0, 10));
        state.select_dm(0, "c-carol".into(), cx);
        assert!(state.pending_reply.is_none());
        assert!(state.highlight_message.is_none());
        assert_eq!(
            state.servers[0]
                .chat
                .direct
                .open
                .as_ref()
                .map(|open| open.conversation_id.as_str()),
            Some("c-carol")
        );
    });
}

#[gpui::test]
fn mention_chips_filter_self_cap_at_sixteen_remove_and_clear_on_switch(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![
            text_channel("general", "General", false),
            text_channel("random", "Random", false),
        ];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            loaded: true,
            ..Conversation::default()
        });
        state.servers[0].members = vec![member("me", "Me")];
        for index in 0..17 {
            state.servers[0]
                .members
                .push(member(&format!("m{index}"), &format!("M{index}")));
        }
        state.composer.update(cx, |input, cx| {
            input.set_content(String::new(), String::new(), cx)
        });
        state.toggle_mention_picker(0);
        assert!(state.mention_picker_open);
        state.add_mention(0, "me".into(), cx);
        assert!(state.pending_mentions.is_empty());
        for index in 0..16 {
            state.add_mention(0, format!("m{index}"), cx);
            assert_eq!(state.pending_mentions.len(), index + 1);
            assert!(
                state
                    .pending_mentions
                    .iter()
                    .any(|chip| chip.id == format!("m{index}"))
            );
        }
        assert_eq!(state.pending_mentions.len(), 16);
        state.add_mention(0, "m16".into(), cx);
        assert_eq!(state.pending_mentions.len(), 16);
        state.remove_mention("m0");
        assert_eq!(state.pending_mentions.len(), 15);
        assert!(state.composer.read(cx).content.contains("@M0 "));
        state.submit_composer(cx);
    });
    match receiver.try_recv().expect("send after mention removal") {
        Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Send { mentions, .. },
                ..
            },
        ) => {
            assert_eq!(mentions.len(), 15);
            assert!(!mentions.iter().any(|id| id == "m0"));
        }
        _ => panic!("expected channel send"),
    }
    state.update(cx, |state, cx| {
        state.add_mention(0, "m1".into(), cx);
        state.mention_picker_open = true;
        state.select_channel("random".into(), cx);
        assert!(state.pending_mentions.is_empty());
        assert!(!state.mention_picker_open);

        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        state.select_dm(0, "c-bob".into(), cx);
        state.toggle_mention_picker(0);
        assert!(!state.mention_picker_open);
        state.add_mention(0, "m1".into(), cx);
        assert!(state.pending_mentions.is_empty());
    });
}

#[gpui::test]
fn switching_server_clears_reply_mention_and_highlight(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                channel_message(1, "general", "bob", "Bob", "hi", None),
            )]),
            loaded: true,
            ..Conversation::default()
        });
        let origin_b = Origin::parse("https://other.example").unwrap();
        let mut second = server(&Options { origin: origin_b });
        second.chat.connection = Conn::Online(8);
        second.channels = vec![text_channel("general", "General", false)];
        second.chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            loaded: true,
            ..Conversation::default()
        });
        state.servers.push(second);
        assert!(state.start_reply(0, 1, "Bob".into(), "hi"));
        state.add_mention(0, "bob".into(), cx);
        assert!(state.jump_to_reply(0, 1));
        state.switch_server(1, cx);
        assert_eq!(state.selected, Some(1));
        assert!(state.pending_reply.is_none());
        assert!(state.pending_mentions.is_empty());
        assert!(state.highlight_message.is_none());
        assert!(!state.mention_picker_open);
    });
}

#[gpui::test]
fn typing_mention_text_without_chip_sends_no_mentions(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            loaded: true,
            ..Conversation::default()
        });
        state.composer.update(cx, |input, cx| {
            input.set_content("@Bob hello".into(), String::new(), cx)
        });
        state.submit_composer(cx);
    });
    match receiver.try_recv().expect("channel send") {
        Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Send { mentions, .. },
                ..
            },
        ) => assert!(mentions.is_empty()),
        _ => panic!("expected channel send"),
    }
}

#[gpui::test]
fn archived_channel_blocks_sending(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("old", "Old", true)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "old".into(),
            loaded: true,
            ..Conversation::default()
        });
        state.composer.update(cx, |input, cx| {
            input.set_content("blocked".into(), String::new(), cx)
        });
        state.submit_composer(cx);
        assert_eq!(state.composer.read(cx).content, "blocked");
        assert!(state.servers[0].chat.pending.is_empty());
    });
    assert!(receiver.try_recv().is_err());
}

#[test]
fn reply_quote_text_and_visible_rows_preserve_preview_or_expired_fallback() {
    let preview = ReplyPreview {
        id: 1,
        author_id: "bob".into(),
        author_name: "Bob".into(),
        excerpt: "hello".into(),
        sent_at_unix_ms: Some(1_700_000_000_001),
    };
    assert_eq!(reply_quote_text(&preview), "↪ Bob: hello");
    let visible = VisibleMessage::from(TextMessage {
        id: 2,
        channel_id: "general".into(),
        author_id: "me".into(),
        author_name: "Me".into(),
        body: "channel reply".into(),
        sent_at_unix_ms: Some(1_700_000_000_002),
        edited_at_unix_ms: None,
        expires_in_ms: None,
        reply_to: Some(preview.clone()),
        mentions: Vec::new(),
        attachments: Vec::new(),
        preview: None,
    });
    assert_eq!(visible.message.reply_to, Some(preview.clone()));
    let direct = DirectVisible::from(DirectMessage {
        id: 3,
        conversation_id: "c-bob".into(),
        author_id: "me".into(),
        author_name: "Me".into(),
        body: "dm reply".into(),
        sent_at_unix_ms: Some(1_700_000_000_003),
        edited_at_unix_ms: None,
        expires_in_ms: None,
        reply_to: Some(preview),
        attachments: Vec::new(),
        preview: None,
    });
    assert_eq!(
        direct.message.reply_to.as_ref().map(|reply| reply.id),
        Some(1)
    );
    let expired = VisibleMessage::from(TextMessage {
        id: 4,
        channel_id: "general".into(),
        author_id: "me".into(),
        author_name: "Me".into(),
        body: "ordinary".into(),
        sent_at_unix_ms: Some(1_700_000_000_004),
        edited_at_unix_ms: None,
        expires_in_ms: None,
        reply_to: None,
        mentions: Vec::new(),
        attachments: Vec::new(),
        preview: None,
    });
    assert!(expired.message.reply_to.is_none());
}
