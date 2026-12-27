use super::*;

#[gpui::test]
fn rendered_channel_actions_distinguish_author_admin_and_archived(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([
                (1, channel_message(1, "general", "me", "Me", "Mine", None)),
                (2, channel_message(2, "general", "bob", "Bob", "His", None)),
            ]),
            cx,
        );
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    expect_controls(
        &mut view,
        &["message-0-1", "message-0-2", "send-btn"],
        &[
            "edit-0-1",
            "delete-0-1",
            "edit-0-2",
            "delete-0-2",
            "message-menu",
        ],
    );
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &[
            "message-menu",
            "reply-menu-0-1",
            "edit-0-1",
            "copy-0-1",
            "delete-0-1",
        ],
        &["edit-0-2", "delete-0-2", "reply-menu-0-2", "copy-0-2"],
    );
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["message-0-1"],
        &["message-menu", "reply-menu-0-1", "edit-0-1", "copy-0-1"],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        cx.notify();
    });
    right_click(&mut view, "message-0-2");
    expect_controls(
        &mut view,
        &["message-menu", "reply-menu-0-2", "copy-0-2", "delete-0-2"],
        &[
            "edit-0-2",
            "edit-0-1",
            "delete-0-1",
            "reply-menu-0-1",
            "copy-0-1",
        ],
    );
    view.simulate_click(gpui::point(px(2.0), px(2.0)), gpui::Modifiers::none());
    view.run_until_parked();

    state.update(cx, |state, cx| {
        state.servers[0].channels[0].archived = true;
        cx.notify();
    });
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &["message-menu", "delete-0-1", "copy-0-1"],
        &["edit-0-1", "edit-0-2", "send-btn", "reply-menu-0-1"],
    );
    view.simulate_click(gpui::point(px(2.0), px(2.0)), gpui::Modifiers::none());
    view.run_until_parked();

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        cx.notify();
    });
    right_click(&mut view, "message-0-2");
    expect_controls(
        &mut view,
        &["message-menu", "copy-0-2"],
        &["delete-0-2", "edit-0-2", "reply-menu-0-2"],
    );
    // Heartbeat/direct refreshes prune message actions; a Copy-only menu
    // must stay open on another member's non-editable message.
    state.update(cx, |state, cx| {
        state.prune_message_actions();
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["message-menu", "copy-0-2"],
        &["delete-0-2", "edit-0-2", "reply-menu-0-2"],
    );
    view.simulate_click(gpui::point(px(2.0), px(2.0)), gpui::Modifiers::none());
    view.run_until_parked();
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &["message-menu", "copy-0-1", "delete-0-1"],
        &["edit-0-1", "edit-0-2", "delete-0-2", "reply-menu-0-1"],
    );

    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Offline("Offline".into());
        cx.notify();
    });
    expect_controls(
        &mut view,
        &["message-0-1", "message-0-2"],
        &[
            "message-menu",
            "edit-0-1",
            "delete-0-1",
            "delete-0-2",
            "reply-menu-0-1",
            "copy-0-1",
        ],
    );
    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Online(7);
        state.servers[0].removed = Some(true);
        cx.notify();
    });
    expect_controls(
        &mut view,
        &[],
        &["message-menu", "edit-0-1", "delete-0-1", "delete-0-2"],
    );
    state.update(cx, |state, cx| {
        state.servers[0].removed = None;
        state.servers[0].membership = None;
        cx.notify();
    });
    expect_controls(
        &mut view,
        &[],
        &["message-menu", "edit-0-1", "delete-0-1", "delete-0-2"],
    );
}

#[gpui::test]
fn rendered_live_changes_preserve_the_visible_message_position(cx: &mut gpui::TestAppContext) {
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
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    state.update(cx, |state, cx| {
        let scroll = &state.servers[0].chat.scroll;
        assert!(scroll.max_offset().y > px(400.));
        scroll.set_offset(gpui::point(px(0.), px(-340.)));
        cx.notify();
    });
    view.run_until_parked();
    let before = view.debug_bounds("message-0-9").unwrap().top();
    state.update(cx, |state, cx| {
        let message = TextMessage {
            body: "A new line of text that wraps when the edited message grows. ".repeat(20),
            edited_at_unix_ms: Some(101),
            ..state.servers[0]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .messages[&1]
                .message
                .clone()
        };
        state.apply_text_event(0, TextEvent::MessageEdited { message }, cx);
    });
    view.run_until_parked();
    assert!((view.debug_bounds("message-0-9").unwrap().top() - before).abs() <= px(1.));
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::MessageDeleted {
                channel_id: "general".into(),
                message_id: 1,
                summary: None,
            },
            cx,
        )
    });
    view.run_until_parked();
    assert!(view.debug_bounds("message-0-1").is_none());
    assert!((view.debug_bounds("message-0-9").unwrap().top() - before).abs() <= px(1.));
    state.update(cx, |state, cx| {
        state.servers[0]
            .chat
            .conversation
            .as_mut()
            .unwrap()
            .messages
            .get_mut(&2)
            .unwrap()
            .expires_at = Some(Instant::now() - Duration::from_secs(1));
        assert!(state.prune_expired_chat_messages(0, Instant::now()));
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("message-0-2").is_none());
    assert!((view.debug_bounds("message-0-9").unwrap().top() - before).abs() <= px(1.));
}

#[gpui::test]
fn rendered_direct_actions_are_author_only_and_require_an_available_conversation(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.dm_view = true;
        let server = &mut state.servers[0];
        server.membership.as_mut().unwrap().is_admin = true;
        server.chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        let mut open = DirectChat::new("c-bob".into());
        open.loaded = true;
        open.messages = BTreeMap::from([
            (1, message(1, "c-bob", "me", "Me", "Mine", 1).into()),
            (2, message(2, "c-bob", "bob", "Bob", "His", 2).into()),
        ]);
        server.chat.direct.open = Some(open);
        cx.notify();
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &["message-menu", "edit-0-1", "delete-0-1"],
        &["edit-0-2", "delete-0-2"],
    );

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation("c-bob", member("bob", "Bob"), false, None)],
            },
            cx,
        );
        cx.notify();
    });
    let actions = ["edit-0-1", "delete-0-1", "edit-0-2", "delete-0-2"];
    expect_controls(&mut view, &["message-0-1", "message-0-2"], &actions);

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: Vec::new(),
            },
            cx,
        );
        cx.notify();
    });
    expect_controls(&mut view, &[], &actions);
}

#[gpui::test]
fn rendered_direct_edit_and_delete_handle_errors_attachments_and_quotes(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let original = state.update(cx, |state, cx| {
        state.dm_view = true;
        let server = &mut state.servers[0];
        server.membership.as_mut().unwrap().is_admin = true;
        let mut mine = message(1, "c-bob", "me", "Me", "Old DM", 10);
        mine.attachments = vec![test_attachment("dm-original", AttachmentKind::Image)];
        let mut reply = message(2, "c-bob", "bob", "Bob", "Bob reply", 20);
        reply.reply_to = Some(ReplyPreview {
            id: 1,
            author_id: "me".into(),
            author_name: "Me".into(),
            excerpt: "Old DM".into(),
            sent_at_unix_ms: Some(10),
        });
        server.chat.direct.conversations = vec![conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            Some(reply.clone()),
        )];
        let mut open = DirectChat::new("c-bob".into());
        open.loaded = true;
        open.messages.insert(1, mine.clone().into());
        open.messages.insert(2, reply.into());
        server.chat.direct.open = Some(open);
        state.composer.update(cx, |input, cx| {
            input.set_content("DM unsent draft".into(), "Message to Bob".into(), cx);
        });
        assert!(state.stage_attachment("dm-draft.png".into(), tiny_attachment_png()));
        mine
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    flush_commands(&mut commands);
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &[
            "message-menu",
            "edit-0-1",
            "delete-0-1",
            "staged-attachments",
        ],
        &["edit-0-2", "delete-0-2"],
    );
    click(&mut view, "edit-0-1");
    expect_controls(
        &mut view,
        &["edit-save", "edit-cancel", "edit-original-attachments"],
        &["edit-mention", "staged-attachments"],
    );
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "Old DM");
        assert!(state.active_mentions().is_empty());
    });
    state.update(cx, |state, cx| {
        state.composer_input().update(cx, |input, cx| {
            input.set_content("Edited DM".into(), "Edit message".into(), cx);
        });
        cx.notify();
    });
    click(&mut view, "edit-save");
    expect_controls(&mut view, &["edit-pending"], &["edit-save", "edit-cancel"]);
    let rejected = match commands.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request:
                    TextRequest::DirectEdit {
                        conversation_id,
                        message_id,
                        request_id,
                        body,
                    },
                ..
            },
        )) => {
            assert_eq!(conversation_id, "c-bob");
            assert_eq!(message_id, 1);
            assert_eq!(body, "Edited DM");
            request_id
        }
        Ok(Command::Text(_, _, text::Command::Request { request, .. })) => {
            panic!("expected DM edit, got {request:?}")
        }
        Ok(_) => panic!("expected DM edit, got another command"),
        Err(_) => panic!("expected DM edit, but no command was sent"),
    };
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::MutationRejected {
                request_id: rejected,
                message: "DM edit refused".into(),
            },
            cx,
        );
        cx.notify();
    });
    expect_controls(
        &mut view,
        &["edit-error", "edit-save", "edit-cancel", "message-0-1"],
        &["edit-pending"],
    );
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "Edited DM");
        assert_eq!(
            state.servers[0].chat.direct.open.as_ref().unwrap().messages[&1]
                .message
                .body,
            "Old DM"
        );
    });
    click(&mut view, "edit-cancel");
    expect_controls(
        &mut view,
        &["staged-attachments"],
        &["edit-error", "edit-save"],
    );
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "DM unsent draft");
        assert_eq!(state.staged_attachments[0].name, "dm-draft.png");
    });

    menu_click(&mut view, "message-0-1", "edit-0-1");
    state.update(cx, |state, cx| {
        state.composer_input().update(cx, |input, cx| {
            input.set_content("Final DM".into(), "Edit message".into(), cx);
        });
        cx.notify();
    });
    click(&mut view, "edit-save");
    let accepted = match commands.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::DirectEdit { request_id, .. },
                ..
            },
        )) => request_id,
        _ => panic!("expected accepted DM edit"),
    };
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectEditAccepted {
                request_id: accepted,
                message: DirectMessage {
                    body: "Final DM".into(),
                    edited_at_unix_ms: Some(30),
                    ..original
                },
            },
            cx,
        );
        cx.notify();
    });
    expect_controls(
        &mut view,
        &["edited-0-1", "attachments-0-1", "staged-attachments"],
        &["edit-save"],
    );
    state.read_with(cx, |state, _| {
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert_eq!(open.messages[&1].message.body, "Final DM");
        assert_eq!(
            open.messages[&2].message.reply_to.as_ref().unwrap().excerpt,
            "Final DM"
        );
    });

    menu_click(&mut view, "message-0-1", "delete-0-1");
    expect_controls(
        &mut view,
        &["message-0-1", "delete-confirm-0-1", "delete-cancel-0-1"],
        &["delete-pending-0-1"],
    );
    assert!(commands.try_recv().is_err());
    click(&mut view, "delete-confirm-0-1");
    let rejected_delete = match commands.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request:
                    TextRequest::DirectDelete {
                        conversation_id,
                        message_id,
                        request_id,
                    },
                ..
            },
        )) => {
            assert_eq!(conversation_id, "c-bob");
            assert_eq!(message_id, 1);
            request_id
        }
        _ => panic!("expected DM delete"),
    };
    expect_controls(
        &mut view,
        &["message-0-1", "delete-pending-0-1"],
        &["delete-confirm-0-1"],
    );
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::MutationRejected {
                request_id: rejected_delete,
                message: "DM delete refused".into(),
            },
            cx,
        );
        cx.notify();
    });
    expect_controls(
        &mut view,
        &["message-0-1", "delete-error-0-1", "delete-confirm-0-1"],
        &["delete-pending-0-1"],
    );
    click(&mut view, "delete-cancel-0-1");
    expect_controls(
        &mut view,
        &["message-0-1"],
        &["delete-error-0-1", "delete-confirm-0-1"],
    );

    menu_click(&mut view, "message-0-1", "delete-0-1");
    click(&mut view, "delete-confirm-0-1");
    let accepted_delete = match commands.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::DirectDelete { request_id, .. },
                ..
            },
        )) => request_id,
        _ => panic!("expected confirmed DM delete"),
    };
    state.update(cx, |state, cx| {
        let reply = state.servers[0].chat.direct.open.as_ref().unwrap().messages[&2]
            .message
            .clone();
        state.apply_text_event(
            0,
            TextEvent::DirectDeleteAccepted {
                request_id: accepted_delete,
                conversation_id: "c-bob".into(),
                message_id: 1,
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectMessageDeleted {
                conversation_id: "c-bob".into(),
                message_id: 1,
                last_message: Some(reply),
                last_read_message_id: None,
                unread_count: 0,
                mention_count: 0,
            },
            cx,
        );
        cx.notify();
    });
    expect_controls(
        &mut view,
        &["message-0-2", "staged-attachments"],
        &["message-0-1", "delete-confirm-0-1"],
    );
    state.read_with(cx, |state, _| {
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert!(!open.messages.contains_key(&1));
        assert!(open.messages[&2].message.reply_to.is_none());
    });
}

#[gpui::test]
fn rendered_edit_and_delete_timeouts_and_invalid_bodies_keep_draft_and_message(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                channel_message(1, "general", "me", "Me", "Original", None),
            )]),
            cx,
        );
        state.composer.update(cx, |input, cx| {
            input.set_content("Keep draft".into(), "Message #General".into(), cx);
        });
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    flush_commands(&mut commands);
    menu_click(&mut view, "message-0-1", "edit-0-1");
    click(&mut view, "composer-input");
    view.simulate_keystrokes("home shift-end backspace");
    click(&mut view, "edit-save");
    expect_controls(
        &mut view,
        &["edit-error", "edit-save", "edit-cancel"],
        &["edit-pending"],
    );
    assert!(commands.try_recv().is_err(), "blank edit must not send");
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "");
    });

    state.update(cx, |state, cx| {
        state.composer_input().update(cx, |input, cx| {
            input.set_content("Valid edit".into(), "Edit message".into(), cx);
        });
        cx.notify();
    });
    click(&mut view, "edit-save");
    expect_controls(&mut view, &["edit-pending"], &["edit-save", "edit-cancel"]);
    match commands.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Edit { .. },
                ..
            },
        )) => {}
        _ => panic!("expected edit request"),
    }
    state.update(cx, |state, cx| {
        assert!(state.fail_unconfirmed_mutations(
            None,
            Instant::now() + CONFIRM_TIMEOUT + Duration::from_secs(1),
        ));
        cx.notify();
    });
    expect_controls(
        &mut view,
        &["edit-error", "edit-save", "edit-cancel", "message-0-1"],
        &["edit-pending"],
    );
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "Valid edit");
    });
    assert!(commands.try_recv().is_err(), "timeout must not resend");
    click(&mut view, "edit-cancel");
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "Keep draft");
    });

    menu_click(&mut view, "message-0-1", "delete-0-1");
    click(&mut view, "delete-confirm-0-1");
    expect_controls(
        &mut view,
        &["message-0-1", "delete-pending-0-1"],
        &["delete-confirm-0-1"],
    );
    match commands.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Delete { .. },
                ..
            },
        )) => {}
        _ => panic!("expected delete request"),
    }
    state.update(cx, |state, cx| {
        assert!(state.fail_unconfirmed_mutations(
            None,
            Instant::now() + CONFIRM_TIMEOUT + Duration::from_secs(1),
        ));
        cx.notify();
    });
    expect_controls(
        &mut view,
        &["message-0-1", "delete-error-0-1", "delete-confirm-0-1"],
        &["delete-pending-0-1"],
    );
    click(&mut view, "delete-cancel-0-1");
    expect_controls(
        &mut view,
        &["message-0-1"],
        &["delete-error-0-1", "delete-confirm-0-1"],
    );
    assert!(commands.try_recv().is_err());
}

#[gpui::test]
fn rendered_edit_and_delete_handle_confirmation_rejection_and_acceptance(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let original = state.update(cx, |state, cx| {
        let mut row = channel_message(1, "general", "me", "Me", "Old caption", None);
        row.message.attachments = vec![test_attachment("original", AttachmentKind::Audio)];
        row.message.mentions = vec!["bob".into()];
        let original = row.message.clone();
        show_channel(state, BTreeMap::from([(1, row)]), cx);
        state.composer.update(cx, |input, cx| {
            input.set_content("My unsent draft".into(), "Message #General".into(), cx);
        });
        assert!(state.stage_attachment("draft.png".into(), tiny_attachment_png()));
        original
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    expect_controls(
        &mut view,
        &["attach-btn", "staged-attachments"],
        &["edit-0-1", "edited-0-1"],
    );
    flush_commands(&mut commands);

    right_click(&mut view, "message-0-1");
    click(&mut view, "edit-0-1");
    expect_controls(
        &mut view,
        &["edit-save", "edit-cancel", "edit-original-attachments"],
        &["attach-btn", "send-btn", "staged-attachments", "edit-error"],
    );
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "Old caption");
        assert_eq!(
            state.active_mentions(),
            &[MentionChip {
                id: "bob".into(),
                display_name: "Bob".into()
            }],
        );
    });
    click(&mut view, "composer-input");
    view.simulate_keystrokes("home shift-end b e t t e r");
    click(&mut view, "edit-save");
    expect_controls(
        &mut view,
        &["edit-pending"],
        &["edit-save", "edit-cancel", "attach-btn"],
    );
    let rejected_edit = match commands.try_recv() {
        Ok(Command::Text(
            _,
            3,
            text::Command::Request {
                request:
                    TextRequest::Edit {
                        channel_id,
                        message_id: 1,
                        request_id,
                        body,
                        mentions,
                    },
                ..
            },
        )) => {
            assert_eq!(channel_id, "general");
            assert_eq!(body, "better");
            assert_eq!(mentions, ["bob"]);
            request_id
        }
        _ => panic!("expected edit of the original message"),
    };
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::MutationRejected {
                request_id: rejected_edit,
                message: "Edit was refused".into(),
            },
            cx,
        );
        cx.notify();
    });
    expect_controls(&mut view, &["edit-error", "edit-cancel"], &["edited-0-1"]);
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "better");
    });

    click(&mut view, "edit-cancel");
    expect_controls(
        &mut view,
        &["attach-btn", "staged-attachments"],
        &["edit-save", "edit-error"],
    );
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "My unsent draft");
        assert_eq!(state.staged_attachments[0].name, "draft.png");
    });

    menu_click(&mut view, "message-0-1", "edit-0-1");
    click(&mut view, "composer-input");
    view.simulate_keystrokes("home shift-end backspace");
    click(&mut view, "edit-save");
    let accepted_edit = match commands.try_recv() {
        Ok(Command::Text(
            _,
            3,
            text::Command::Request {
                request:
                    TextRequest::Edit {
                        message_id: 1,
                        request_id,
                        body,
                        ..
                    },
                ..
            },
        )) => {
            assert!(
                body.is_empty(),
                "a message with an attachment can lose its caption",
            );
            request_id
        }
        _ => panic!("expected an attachment-only edit"),
    };
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::EditAccepted {
                request_id: accepted_edit,
                message: TextMessage {
                    body: String::new(),
                    edited_at_unix_ms: Some(1_700_000_001_000),
                    ..original
                },
            },
            cx,
        );
        cx.notify();
    });
    expect_controls(
        &mut view,
        &["edited-0-1", "attachments-0-1", "staged-attachments"],
        &["edit-save"],
    );
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer_input().read(app).content, "My unsent draft");
    });

    menu_click(&mut view, "message-0-1", "delete-0-1");
    expect_controls(
        &mut view,
        &["message-0-1", "delete-confirm-0-1", "delete-cancel-0-1"],
        &[],
    );
    assert!(
        commands.try_recv().is_err(),
        "Delete must wait for confirmation"
    );
    click(&mut view, "delete-cancel-0-1");
    expect_controls(&mut view, &["message-0-1"], &["delete-confirm-0-1"]);
    assert!(
        commands.try_recv().is_err(),
        "Cancel must not delete the message"
    );
    right_click(&mut view, "message-0-1");
    click(&mut view, "delete-0-1");
    click(&mut view, "delete-confirm-0-1");
    let rejected_delete = match commands.try_recv() {
        Ok(Command::Text(
            _,
            3,
            text::Command::Request {
                request:
                    TextRequest::Delete {
                        channel_id,
                        message_id: 1,
                        request_id,
                    },
                ..
            },
        )) => {
            assert_eq!(channel_id, "general");
            request_id
        }
        _ => panic!("expected the confirmed delete"),
    };
    expect_controls(
        &mut view,
        &["message-0-1", "delete-pending-0-1"],
        &["delete-confirm-0-1"],
    );
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::MutationRejected {
                request_id: rejected_delete,
                message: "Delete was refused".into(),
            },
            cx,
        );
        cx.notify();
    });
    expect_controls(
        &mut view,
        &["message-0-1", "edited-0-1", "delete-error-0-1"],
        &["delete-pending-0-1"],
    );
    right_click(&mut view, "message-0-1");
    click(&mut view, "delete-0-1");
    click(&mut view, "delete-confirm-0-1");
    let accepted_delete = match commands.try_recv() {
        Ok(Command::Text(
            _,
            3,
            text::Command::Request {
                request:
                    TextRequest::Delete {
                        message_id: 1,
                        request_id,
                        ..
                    },
                ..
            },
        )) => request_id,
        _ => panic!("expected confirmed delete after rejection"),
    };
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DeleteAccepted {
                request_id: accepted_delete,
                channel_id: "general".into(),
                message_id: 1,
            },
            cx,
        );
    });
    expect_controls(
        &mut view,
        &["attach-btn"],
        &["message-0-1", "delete-confirm-0-1", "edited-0-1"],
    );
}

#[gpui::test]
fn edit_mentions_validation_and_navigation_preserve_the_draft(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        let mut original = channel_message(1, "general", "me", "Me", "Mine", None);
        original.message.mentions = vec!["bob".into()];
        show_channel(state, BTreeMap::from([(1, original)]), cx);
        state.servers[0]
            .channels
            .push(text_channel("other", "Other", false));
        state.composer.update(cx, |input, cx| {
            input.set_content("Unsent".into(), "Message".into(), cx)
        });
        state.pending_mentions.push(MentionChip {
            id: "dave".into(),
            display_name: "Dave".into(),
        });
        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        state.remove_mention("bob");
        state.add_mention(0, "carol".into(), cx);
        assert_eq!(state.active_mentions()[0].id, "carol");
        assert_eq!(state.pending_mentions[0].id, "dave");

        for invalid in [" ".into(), "\u{000c}".into(), "é".repeat(2049)] {
            flush_commands(&mut commands);
            state.composer_input().update(cx, |input, cx| {
                input.set_content(invalid, "Edit".into(), cx)
            });
            state.submit_composer(cx);
            assert!(commands.try_recv().is_err());
            assert!(state.editing.is_some());
        }
        state.composer_input().update(cx, |input, cx| {
            input.set_content("New @Carol".into(), "Edit".into(), cx)
        });
        state.submit_composer(cx);
        assert!(
            matches!(commands.try_recv().unwrap(), Command::Text(_, _, text::Command::Request {
            request: TextRequest::Edit { mentions, body, .. }, ..
        }) if mentions == ["carol"] && body == "New @Carol")
        );
        state.select_channel("other".into(), cx);
        assert!(state.editing.is_none());
        let origin = state.servers[0].origin.clone();
        assert_eq!(
            state
                .drafts
                .get(&ShellState::draft_key(&origin, "general"))
                .map(String::as_str),
            Some("Unsent")
        );
        state.select_channel("general".into(), cx);
        assert_eq!(state.composer_input().read(cx).content, "Unsent");

        let mut open = DirectChat::new("c-bob".into());
        open.messages
            .insert(1, message(1, "c-bob", "me", "Me", "DM edit", 10).into());
        open.loaded = true;
        state.servers[0].chat.direct.conversations = vec![
            conversation("c-bob", member("bob", "Bob"), true, None),
            conversation("c-carol", member("carol", "Carol"), true, None),
        ];
        state.dm_view = true;
        state.servers[0].chat.direct.open = Some(open);
        state.composer.update(cx, |input, cx| {
            input.set_content("DM draft".into(), "Message".into(), cx)
        });
        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        assert!(state.active_mentions().is_empty());
        flush_commands(&mut commands);
        state.submit_composer(cx);
        assert!(
            matches!(commands.try_recv().unwrap(), Command::Text(_, _, text::Command::Request {
            request: TextRequest::DirectEdit { conversation_id, message_id: 1, body, .. }, ..
        }) if conversation_id == "c-bob" && body == "DM edit")
        );
        state.select_dm(0, "c-carol".into(), cx);
        assert!(state.editing.is_none());
        assert_eq!(
            state
                .drafts
                .get(&ShellState::dm_draft_key(&origin, "c-bob"))
                .map(String::as_str),
            Some("DM draft")
        );

        let mut other = server(&Options {
            origin: Origin::parse("https://other.example").unwrap(),
        });
        other.chat.connection = Conn::Online(7);
        state.servers.push(other);
        state.select_dm(0, "c-bob".into(), cx);
        state.servers[0]
            .chat
            .direct
            .open
            .as_mut()
            .unwrap()
            .messages
            .insert(1, message(1, "c-bob", "me", "Me", "DM edit", 10).into());
        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        state.switch_server(1, cx);
        assert!(state.editing.is_none());
        assert_eq!(
            state
                .drafts
                .get(&ShellState::dm_draft_key(&origin, "c-bob"))
                .map(String::as_str),
            Some("DM draft")
        );
    });
}

#[gpui::test]
fn live_channel_mutations_replace_content_clear_quotes_and_drop_expired_controls(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        let old = LinkPreview {
            url: "https://old.example".into(),
            domain: "old.example".into(),
            title: "Old".into(),
        };
        let updated = LinkPreview {
            url: "https://new.example".into(),
            domain: "new.example".into(),
            title: "New".into(),
        };
        let reply = ReplyPreview {
            id: 1,
            author_id: "me".into(),
            author_name: "Me".into(),
            excerpt: "Old https://old.example".into(),
            sent_at_unix_ms: Some(1),
        };
        let mut original = channel_message(1, "general", "me", "Me", &reply.excerpt, None);
        original.message.preview = Some(old);
        original.expires_at = Some(Instant::now() + Duration::from_secs(60));
        let expires = original.expires_at;
        let mut edit = original.message.clone();
        edit.body = "New https://new.example".into();
        edit.preview = None;
        edit.edited_at_unix_ms = Some(99);
        show_channel(
            state,
            BTreeMap::from([
                (1, original),
                (
                    2,
                    channel_message(2, "general", "bob", "Bob", "Reply", Some(reply)),
                ),
            ]),
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::MessageEdited {
                message: edit.clone(),
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::PreviewUpdated {
                channel_id: "general".into(),
                message_id: 1,
                preview: updated.clone(),
            },
            cx,
        );
        state.apply_text_event(0, TextEvent::MessageEdited { message: edit }, cx);
        let messages = &state.servers[0]
            .chat
            .conversation
            .as_ref()
            .unwrap()
            .messages;
        assert_eq!(messages[&1].message.body, "New https://new.example");
        assert_eq!(messages[&1].message.preview.as_ref(), Some(&updated));
        assert_eq!(messages[&1].expires_at, expires);
        assert_eq!(
            messages[&2].message.reply_to.as_ref().unwrap().excerpt,
            "New https://new.example"
        );
        assert_eq!(state.channel_marker(0, "general"), None);

        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        state.servers[0].channels[0].archived = true;
        state.prune_message_actions();
        assert!(state.editing.is_none());
        state.servers[0].channels[0].archived = false;
        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        state.apply_text_event(
            0,
            TextEvent::MessageDeleted {
                channel_id: "general".into(),
                message_id: 1,
                summary: None,
            },
            cx,
        );
        let messages = &state.servers[0]
            .chat
            .conversation
            .as_ref()
            .unwrap()
            .messages;
        assert!(!messages.contains_key(&1));
        assert!(messages[&2].message.reply_to.is_none());
        assert!(state.editing.is_none());

        let mut expiring = channel_message(3, "general", "me", "Me", "Expiring", None);
        expiring.expires_at = Some(Instant::now() + Duration::from_secs(5));
        state.servers[0]
            .chat
            .conversation
            .as_mut()
            .unwrap()
            .messages
            .insert(3, expiring);
        state.start_message_delete(state.current_message_target(0, 3).unwrap());
        assert!(state.deleting.is_some());
        assert!(state.prune_expired_chat_messages(0, Instant::now() + Duration::from_secs(10)));
        assert!(state.deleting.is_none());
    });
}

#[gpui::test]
fn live_direct_mutations_update_preview_unread_and_deletion_without_new_messages(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        let first = message(1, "c-bob", "me", "Me", "Fallback", 10);
        let mut last = message(2, "c-bob", "bob", "Bob", "Old", 20);
        last.reply_to = Some(ReplyPreview {
            id: first.id,
            author_id: first.author_id.clone(),
            author_name: first.author_name.clone(),
            excerpt: first.body.clone(),
            sent_at_unix_ms: first.sent_at_unix_ms,
        });
        let direct = &mut state.servers[0].chat.direct;
        let mut conversation =
            conversation("c-bob", member("bob", "Bob"), true, Some(last.clone()));
        conversation.unread_count = 1;
        direct.conversations = vec![conversation];
        let mut open = DirectChat::new("c-bob".into());
        open.loaded = true;
        open.messages.insert(1, first.clone().into());
        open.messages.insert(2, last.clone().into());
        direct.open = Some(open);
        state.dm_view = true;
        let rows =
            |state: &ShellState| aggregate_direct_rows(&state.servers, &state.thumbnails, None);
        assert!(rows(state)[0].unread);

        last.edited_at_unix_ms = Some(30);
        last.body = "Edited DM".into();
        state.apply_text_event(0, TextEvent::DirectMessageEdited { message: last }, cx);
        assert_eq!(rows(state)[0].preview, "Edited DM");
        assert!(rows(state)[0].unread);
        state.apply_text_event(
            0,
            TextEvent::DirectMessageDeleted {
                conversation_id: "c-bob".into(),
                message_id: 2,
                last_message: Some(first),
                last_read_message_id: None,
                unread_count: 0,
                mention_count: 0,
            },
            cx,
        );
        assert_eq!(rows(state)[0].preview, "Fallback");
        assert!(!rows(state)[0].unread);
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

        state.start_message_delete(state.current_message_target(0, 1).unwrap());
        state.confirm_message_delete(cx);
        let request_id = match commands.try_recv().unwrap() {
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request:
                        TextRequest::DirectDelete {
                            conversation_id,
                            message_id: 1,
                            request_id,
                        },
                    ..
                },
            ) if conversation_id == "c-bob" => request_id,
            _ => panic!("expected confirmed DirectDelete"),
        };
        state.apply_text_event(
            0,
            TextEvent::DirectDeleteAccepted {
                request_id,
                conversation_id: "c-bob".into(),
                message_id: 1,
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectMessageDeleted {
                conversation_id: "c-bob".into(),
                message_id: 1,
                last_message: None,
                last_read_message_id: None,
                unread_count: 0,
                mention_count: 0,
            },
            cx,
        );
        assert!(
            state.servers[0].chat.direct.conversations[0]
                .last_message
                .is_none()
        );
        assert!(
            state.servers[0]
                .chat
                .direct
                .open
                .as_ref()
                .unwrap()
                .messages
                .is_empty()
        );
        assert!(state.deleting.is_none());

        // An edit can be the first event revealing a newer message than the cached list last.
        state.servers[0].chat.direct.conversations[0].last_message =
            Some(message(1, "c-bob", "bob", "Bob", "Stale preview", 10));
        state.servers[0].chat.direct.conversations[0].unread_count = 1;
        let mut newer = message(30, "c-bob", "bob", "Bob", "Newest edited", 30);
        newer.edited_at_unix_ms = Some(40);
        state.apply_text_event(
            0,
            TextEvent::DirectMessageEdited {
                message: newer.clone(),
            },
            cx,
        );
        assert_eq!(rows(state)[0].preview, "Newest edited");
        assert!(
            rows(state)[0].unread,
            "a newly promoted incoming last can be unread"
        );
        assert!(
            !state.servers[0]
                .chat
                .direct
                .open
                .as_ref()
                .unwrap()
                .messages
                .contains_key(&30)
        );
        let mut stale = newer;
        stale.body = "Stale edit".into();
        stale.edited_at_unix_ms = Some(35);
        state.apply_text_event(0, TextEvent::DirectMessageEdited { message: stale }, cx);
        assert_eq!(rows(state)[0].preview, "Newest edited");
        let mut older = message(20, "c-bob", "me", "Me", "Old edit", 10);
        older.edited_at_unix_ms = Some(50);
        state.apply_text_event(0, TextEvent::DirectMessageEdited { message: older }, cx);
        assert_eq!(rows(state)[0].preview, "Newest edited");
    });
}

#[gpui::test]
fn right_click_menu_closes_on_outside_click(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(1, channel_message(1, "general", "me", "Me", "Mine", None))]),
            cx,
        );
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    let pointer = view.debug_bounds("message-0-1").unwrap().center();
    right_click(&mut view, "message-0-1");
    let menu = view.debug_bounds("message-menu").unwrap();
    assert!((menu.left() - pointer.x).abs() <= px(1.0));
    assert!((menu.top() - pointer.y).abs() <= px(1.0));
    view.simulate_click(gpui::point(px(2.0), px(2.0)), gpui::Modifiers::none());
    view.run_until_parked();
    assert!(view.debug_bounds("message-menu").is_none());
}

#[gpui::test]
fn message_menu_clears_on_disconnect_and_channel_switch(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(1, channel_message(1, "general", "me", "Me", "Mine", None))]),
            cx,
        );
        state.servers[0]
            .channels
            .push(text_channel("other", "Other", false));
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    right_click(&mut view, "message-0-1");
    assert!(view.debug_bounds("message-menu").is_some());
    state.update(cx, |state, cx| {
        state.apply_text_update(0, text::Update::Disconnected("Offline".into()), cx);
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("message-menu").is_none());
    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Online(9);
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("message-menu").is_none());
    right_click(&mut view, "message-0-1");
    assert!(view.debug_bounds("message-menu").is_some());
    state.update(cx, |state, cx| {
        state.select_channel("other".into(), cx);
    });
    view.run_until_parked();
    assert!(view.debug_bounds("message-menu").is_none());
}

#[gpui::test]
fn rendered_message_context_menu_has_icon_rows_copy_and_reply(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                channel_message(1, "general", "me", "Me", "Hello *menu*", None),
            )]),
            cx,
        );
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &[
            "message-menu",
            "reply-menu-0-1",
            "edit-0-1",
            "copy-0-1",
            "delete-0-1",
        ],
        &[],
    );
    let menu = view.debug_bounds("message-menu").unwrap();
    let reply = view.debug_bounds("reply-menu-0-1").unwrap();
    let edit = view.debug_bounds("edit-0-1").unwrap();
    let copy = view.debug_bounds("copy-0-1").unwrap();
    let delete = view.debug_bounds("delete-0-1").unwrap();
    assert!(menu.size.width >= px(216.0));
    assert!(reply.size.height >= px(36.0));
    assert_eq!(reply.size.height, edit.size.height);
    assert_eq!(edit.size.height, copy.size.height);
    assert_eq!(copy.size.height, delete.size.height);
    assert!(reply.top() < edit.top());
    assert!(edit.top() <= reply.bottom());
    assert!(delete.top() - copy.bottom() >= px(8.0));

    click(&mut view, "copy-0-1");
    view.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .as_deref(),
        Some("Hello *menu*")
    );
    expect_controls(&mut view, &[], &["message-menu"]);

    right_click(&mut view, "message-0-1");
    click(&mut view, "reply-menu-0-1");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        let reply = state.pending_reply.as_ref().expect("reply target");
        assert_eq!(reply.id, 1);
        assert_eq!(reply.author_name, "Me");
        assert_eq!(reply.excerpt, "Hello *menu*");
    });
    expect_controls(&mut view, &["reply-preview"], &["message-menu"]);
}

#[gpui::test]
fn rendered_hover_action_bar_preserves_layout_and_menu_permissions(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([
                (
                    1,
                    channel_message(1, "general", "bob", "Bob", "His message", None),
                ),
                (
                    2,
                    channel_message(2, "general", "me", "Me", "My message", None),
                ),
            ]),
            cx,
        );
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[],
        &["reply-0-1", "more-0-1", "reply-0-2", "more-0-2"],
    );
    let before = view.debug_bounds("message-0-1").unwrap();
    let center = before.center();
    view.simulate_mouse_move(center, None, gpui::Modifiers::none());
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["reply-0-1", "more-0-1"],
        &["reply-0-2", "more-0-2"],
    );
    let after = view.debug_bounds("message-0-1").unwrap();
    assert_eq!(before.origin, after.origin);
    assert_eq!(before.size, after.size);
    let reply = view.debug_bounds("reply-0-1").unwrap();
    assert!((reply.center().y - after.center().y).abs() <= px(1.0));

    click(&mut view, "more-0-1");
    expect_controls(
        &mut view,
        &["message-menu", "reply-menu-0-1", "copy-0-1"],
        &["edit-0-1", "delete-0-1"],
    );
    let menu = view.debug_bounds("message-menu").unwrap();
    assert!(menu.size.width >= px(216.0));
    assert!(menu.left() >= px(0.0) && menu.top() >= px(0.0));
    assert!(menu.right() <= px(1100.0) && menu.bottom() <= px(750.0));
    view.simulate_keystrokes("escape");
    view.simulate_mouse_move(gpui::point(px(2.0), px(2.0)), None, gpui::Modifiers::none());
    view.run_until_parked();
    expect_controls(&mut view, &["reply-0-1", "more-0-1"], &["message-menu"]);
    view.update(|window, cx| {
        let expected = state.read(cx).message_focus.clone();
        assert_eq!(window.focused(cx), Some(expected));
    });

    click(&mut view, "reply-0-1");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.pending_reply.as_ref().map(|reply| reply.id), Some(1));
    });
    expect_controls(&mut view, &["reply-preview"], &["message-menu"]);

    let row = view.debug_bounds("message-0-2").unwrap();
    view.simulate_mouse_move(row.center(), None, gpui::Modifiers::none());
    view.run_until_parked();
    click(&mut view, "more-0-2");
    expect_controls(
        &mut view,
        &[
            "message-menu",
            "reply-menu-0-2",
            "edit-0-2",
            "copy-0-2",
            "delete-0-2",
        ],
        &[],
    );
}

#[gpui::test]
fn rendered_message_rows_use_roving_focus_and_keyboard_context_menu(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([
                (1, channel_message(1, "general", "bob", "Bob", "One", None)),
                (2, channel_message(2, "general", "me", "Me", "Two", None)),
                (
                    3,
                    channel_message(3, "general", "bob", "Bob", "Three", None),
                ),
            ]),
            cx,
        );
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    state.read_with(cx, |state, _| assert!(state.message_focus.tab_stop));
    let mut reached = false;
    for _ in 0..40 {
        view.simulate_keystrokes("tab");
        view.run_until_parked();
        reached = view.update(|window, cx| {
            let expected = state.read(cx).message_focus.clone();
            window.focused(cx) == Some(expected)
        });
        if reached {
            break;
        }
    }
    assert!(reached, "message row should be reachable by keyboard");
    expect_controls(
        &mut view,
        &["reply-0-3", "more-0-3"],
        &["reply-0-2", "more-0-2", "reply-0-1", "more-0-1"],
    );

    view.simulate_keystrokes("up");
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.focused_message,
            Some(FocusedMessage { index: 0, id: 2 })
        );
    });
    expect_controls(
        &mut view,
        &["reply-0-2", "more-0-2"],
        &["reply-0-3", "more-0-3", "reply-0-1", "more-0-1"],
    );
    view.simulate_keystrokes("up");
    expect_controls(
        &mut view,
        &["reply-0-1", "more-0-1"],
        &["reply-0-2", "more-0-2"],
    );
    view.simulate_keystrokes("down");
    expect_controls(
        &mut view,
        &["reply-0-2", "more-0-2"],
        &["reply-0-1", "more-0-1"],
    );

    view.simulate_keystrokes("shift-f10");
    expect_controls(
        &mut view,
        &[
            "message-menu",
            "reply-menu-0-2",
            "edit-0-2",
            "copy-0-2",
            "delete-0-2",
        ],
        &[],
    );
    let row = view.debug_bounds("message-0-2").unwrap();
    let menu = view.debug_bounds("message-menu").unwrap();
    assert!(menu.left() >= row.left());
    assert!(menu.top() >= row.top() && menu.top() <= row.bottom() + px(24.0));
    view.update(|window, cx| {
        let expected = state.read(cx).message_menu_focus.clone();
        assert_eq!(window.focused(cx), Some(expected));
    });
    let (item_count, item_focuses) = state.read_with(cx, |state, _| {
        (
            state.message_menu_item_count,
            state.message_menu_item_focuses.clone(),
        )
    });
    assert!(item_count >= 2);
    view.simulate_keystrokes("up");
    view.update(|window, cx| {
        assert_eq!(
            window.focused(cx),
            Some(item_focuses[item_count - 1].clone())
        );
    });
    view.simulate_keystrokes("down");
    view.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(item_focuses[0].clone()));
    });
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &["reply-0-2", "more-0-2"], &["message-menu"]);
    view.update(|window, cx| {
        let expected = state.read(cx).message_focus.clone();
        assert_eq!(window.focused(cx), Some(expected));
    });

    view.simulate_keystrokes("tab tab enter");
    view.run_until_parked();
    expect_controls(&mut view, &["message-menu"], &[]);
    let menu = view.debug_bounds("message-menu").unwrap();
    let row = view.debug_bounds("message-0-2").unwrap();
    assert!(menu.left() >= row.left());
    assert!(menu.top() >= row.top() && menu.top() <= row.bottom() + px(24.0));
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    view.update(|window, cx| {
        let expected = state.read(cx).message_focus.clone();
        assert_eq!(window.focused(cx), Some(expected));
    });

    view.simulate_keystrokes("tab");
    view.run_until_parked();
    expect_controls(&mut view, &["reply-0-2", "more-0-2"], &[]);
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.pending_reply.as_ref().map(|reply| reply.id), Some(2));
    });
    expect_controls(&mut view, &["reply-preview"], &["message-menu"]);
    view.simulate_keystrokes("down");
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.focused_message,
            Some(FocusedMessage { index: 0, id: 2 })
        );
    });
    expect_controls(&mut view, &[], &["reply-0-2", "more-0-2"]);
}
