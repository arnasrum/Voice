use super::*;
use gpui::VisualTestContext;

struct MessageActionsView(Entity<ShellState>);

impl Render for MessageActionsView {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

fn show_channel(
    state: &mut ShellState,
    messages: BTreeMap<i64, VisibleMessage>,
    cx: &mut Context<ShellState>,
) {
    state.servers[0].channels = vec![text_channel("general", "General", false)];
    state.select_channel("general".into(), cx);
    state.servers[0].chat.conversation = Some(Conversation {
        channel_id: "general".into(),
        messages,
        loaded: true,
        ..Conversation::default()
    });
}

fn click(view: &mut VisualTestContext, control: &'static str) {
    let point = view
        .debug_bounds(control)
        .unwrap_or_else(|| panic!("missing rendered control {control}"))
        .center();
    view.simulate_mouse_move(point, None, gpui::Modifiers::none());
    view.simulate_click(point, gpui::Modifiers::none());
    view.run_until_parked();
}

fn settings_scroll_to(
    view: &mut VisualTestContext,
    state: &Entity<ShellState>,
    control: &'static str,
) {
    for _ in 0..60 {
        let Some(bounds) = view.debug_bounds(control) else {
            break;
        };
        let scroll = view.debug_bounds("settings-scroll").unwrap();
        if bounds.top() >= scroll.top() + px(4.0)
            && bounds.bottom() <= scroll.bottom() - px(4.0)
        {
            break;
        }
        let delta = if bounds.center().y < scroll.top() {
            px(140.0)
        } else {
            px(-140.0)
        };
        state.update(&mut view.cx, |state, cx| {
            let offset = state.settings_scroll.offset();
            let max = state.settings_scroll.max_offset();
            let y = (offset.y + delta).clamp(-max.y, px(0.0));
            state.settings_scroll.set_offset(gpui::point(offset.x, y));
            cx.notify();
        });
        view.run_until_parked();
    }
}

fn settings_click(
    view: &mut VisualTestContext,
    state: &Entity<ShellState>,
    control: &'static str,
) {
    settings_scroll_to(view, state, control);
    click(view, control);
}

fn right_click(view: &mut VisualTestContext, message: &'static str) {
    let point = view
        .debug_bounds(message)
        .unwrap_or_else(|| panic!("missing rendered message {message}"))
        .center();
    view.simulate_mouse_move(point, None, gpui::Modifiers::none());
    view.simulate_mouse_down(point, MouseButton::Right, gpui::Modifiers::none());
    view.simulate_mouse_up(point, MouseButton::Right, gpui::Modifiers::none());
    view.run_until_parked();
}

fn menu_click(view: &mut VisualTestContext, message: &'static str, action: &'static str) {
    right_click(view, message);
    click(view, action);
}

fn expect_controls(view: &mut VisualTestContext, shown: &[&'static str], hidden: &[&'static str]) {
    view.run_until_parked();
    for &id in shown {
        assert!(view.debug_bounds(id).is_some(), "missing {id}");
    }
    for &id in hidden {
        assert!(view.debug_bounds(id).is_none(), "unexpected {id}");
    }
}

#[gpui::test]
fn rendered_channel_actions_distinguish_author_admin_and_archived(
    cx: &mut gpui::TestAppContext,
) {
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
        &["edit-0-1", "delete-0-1", "edit-0-2", "delete-0-2", "message-menu"],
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
        &[
            "edit-0-2",
            "delete-0-2",
            "reply-menu-0-2",
            "copy-0-2",
        ],
    );
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["message-0-1"],
        &[
            "message-menu",
            "reply-menu-0-1",
            "edit-0-1",
            "copy-0-1",
        ],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        cx.notify();
    });
    right_click(&mut view, "message-0-2");
    expect_controls(
        &mut view,
        &[
            "message-menu",
            "reply-menu-0-2",
            "copy-0-2",
            "delete-0-2",
        ],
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
    expect_controls(&mut view, &[], &["message-menu", "edit-0-1", "delete-0-1", "delete-0-2"]);
    state.update(cx, |state, cx| {
        state.servers[0].removed = None;
        state.servers[0].membership = None;
        cx.notify();
    });
    expect_controls(&mut view, &[], &["message-menu", "edit-0-1", "delete-0-1", "delete-0-2"]);
}

#[gpui::test]
fn rendered_live_changes_preserve_the_visible_message_position(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, (1..=40).map(|id| {
            (id, channel_message(id, "general", "bob", "Bob", "Message", None))
        }).collect(), cx);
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
            ..state.servers[0].chat.conversation.as_ref().unwrap().messages[&1].message.clone()
        };
        state.apply_text_event(0, TextEvent::MessageEdited { message }, cx);
    });
    view.run_until_parked();
    assert!((view.debug_bounds("message-0-9").unwrap().top() - before).abs() <= px(1.));
    state.update(cx, |state, cx| state.apply_text_event(0, TextEvent::MessageDeleted {
        channel_id: "general".into(), message_id: 1, summary: None,
    }, cx));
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
        &["message-menu", "edit-0-1", "delete-0-1", "staged-attachments"],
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
    expect_controls(
        &mut view,
        &["edit-pending"],
        &["edit-save", "edit-cancel"],
    );
    let rejected = match commands.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::DirectEdit {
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
                request: TextRequest::DirectDelete {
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
            BTreeMap::from([(1, channel_message(1, "general", "me", "Me", "Original", None))]),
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
    expect_controls(
        &mut view,
        &["edit-pending"],
        &["edit-save", "edit-cancel"],
    );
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
            &[MentionChip { id: "bob".into(), display_name: "Bob".into() }],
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
                request: TextRequest::Edit { channel_id, message_id: 1, request_id, body, mentions },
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
                request: TextRequest::Edit { message_id: 1, request_id, body, .. },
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
    assert!(commands.try_recv().is_err(), "Delete must wait for confirmation");
    click(&mut view, "delete-cancel-0-1");
    expect_controls(&mut view, &["message-0-1"], &["delete-confirm-0-1"]);
    assert!(commands.try_recv().is_err(), "Cancel must not delete the message");
    right_click(&mut view, "message-0-1");
    click(&mut view, "delete-0-1");
    click(&mut view, "delete-confirm-0-1");
    let rejected_delete = match commands.try_recv() {
        Ok(Command::Text(
            _,
            3,
            text::Command::Request {
                request: TextRequest::Delete { channel_id, message_id: 1, request_id },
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
                request: TextRequest::Delete { message_id: 1, request_id, .. },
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
        state.servers[0].channels.push(text_channel("other", "Other", false));
        state.composer.update(cx, |input, cx| input.set_content("Unsent".into(), "Message".into(), cx));
        state.pending_mentions.push(MentionChip { id: "dave".into(), display_name: "Dave".into() });
        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        state.remove_mention("bob");
        state.add_mention(0, "carol".into(), cx);
        assert_eq!(state.active_mentions()[0].id, "carol");
        assert_eq!(state.pending_mentions[0].id, "dave");

        for invalid in [" ".into(), "\u{000c}".into(), "é".repeat(2049)] {
            flush_commands(&mut commands);
            state.composer_input().update(cx, |input, cx| input.set_content(invalid, "Edit".into(), cx));
            state.submit_composer(cx);
            assert!(commands.try_recv().is_err());
            assert!(state.editing.is_some());
        }
        state.composer_input().update(cx, |input, cx| input.set_content("New @Carol".into(), "Edit".into(), cx));
        state.submit_composer(cx);
        assert!(matches!(commands.try_recv().unwrap(), Command::Text(_, _, text::Command::Request {
            request: TextRequest::Edit { mentions, body, .. }, ..
        }) if mentions == ["carol"] && body == "New @Carol"));
        state.select_channel("other".into(), cx);
        assert!(state.editing.is_none());
        let origin = state.servers[0].origin.clone();
        assert_eq!(state.drafts.get(&ShellState::draft_key(&origin, "general")).map(String::as_str), Some("Unsent"));
        state.select_channel("general".into(), cx);
        assert_eq!(state.composer_input().read(cx).content, "Unsent");

        let mut open = DirectChat::new("c-bob".into());
        open.messages.insert(1, message(1, "c-bob", "me", "Me", "DM edit", 10).into());
        open.loaded = true;
        state.servers[0].chat.direct.conversations = vec![
            conversation("c-bob", member("bob", "Bob"), true, None),
            conversation("c-carol", member("carol", "Carol"), true, None),
        ];
        state.dm_view = true;
        state.servers[0].chat.direct.open = Some(open);
        state.composer.update(cx, |input, cx| input.set_content("DM draft".into(), "Message".into(), cx));
        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        assert!(state.active_mentions().is_empty());
        flush_commands(&mut commands);
        state.submit_composer(cx);
        assert!(matches!(commands.try_recv().unwrap(), Command::Text(_, _, text::Command::Request {
            request: TextRequest::DirectEdit { conversation_id, message_id: 1, body, .. }, ..
        }) if conversation_id == "c-bob" && body == "DM edit"));
        state.select_dm(0, "c-carol".into(), cx);
        assert!(state.editing.is_none());
        assert_eq!(state.drafts.get(&ShellState::dm_draft_key(&origin, "c-bob")).map(String::as_str), Some("DM draft"));

        let mut other = server(&Options { origin: Origin::parse("https://other.example").unwrap() });
        other.chat.connection = Conn::Online(7);
        state.servers.push(other);
        state.select_dm(0, "c-bob".into(), cx);
        state.servers[0].chat.direct.open.as_mut().unwrap().messages.insert(1,
            message(1, "c-bob", "me", "Me", "DM edit", 10).into());
        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        state.switch_server(1, cx);
        assert!(state.editing.is_none());
        assert_eq!(state.drafts.get(&ShellState::dm_draft_key(&origin, "c-bob")).map(String::as_str), Some("DM draft"));
    });
}

#[gpui::test]
fn live_channel_mutations_replace_content_clear_quotes_and_drop_expired_controls(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        let old = LinkPreview { url: "https://old.example".into(), domain: "old.example".into(), title: "Old".into() };
        let updated = LinkPreview { url: "https://new.example".into(), domain: "new.example".into(), title: "New".into() };
        let reply = ReplyPreview { id: 1, author_id: "me".into(), author_name: "Me".into(),
            excerpt: "Old https://old.example".into(), sent_at_unix_ms: Some(1) };
        let mut original = channel_message(1, "general", "me", "Me", &reply.excerpt, None);
        original.message.preview = Some(old);
        original.expires_at = Some(Instant::now() + Duration::from_secs(60));
        let expires = original.expires_at;
        let mut edit = original.message.clone();
        edit.body = "New https://new.example".into();
        edit.preview = None;
        edit.edited_at_unix_ms = Some(99);
        show_channel(state, BTreeMap::from([(1, original), (2, channel_message(2, "general", "bob", "Bob", "Reply", Some(reply)))]), cx);
        state.apply_text_event(0, TextEvent::MessageEdited { message: edit.clone() }, cx);
        state.apply_text_event(0, TextEvent::PreviewUpdated { channel_id: "general".into(), message_id: 1, preview: updated.clone() }, cx);
        state.apply_text_event(0, TextEvent::MessageEdited { message: edit }, cx);
        let messages = &state.servers[0].chat.conversation.as_ref().unwrap().messages;
        assert_eq!(messages[&1].message.body, "New https://new.example");
        assert_eq!(messages[&1].message.preview.as_ref(), Some(&updated));
        assert_eq!(messages[&1].expires_at, expires);
        assert_eq!(messages[&2].message.reply_to.as_ref().unwrap().excerpt, "New https://new.example");
        assert_eq!(state.channel_marker(0, "general"), None);

        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        state.servers[0].channels[0].archived = true;
        state.prune_message_actions();
        assert!(state.editing.is_none());
        state.servers[0].channels[0].archived = false;
        state.start_message_edit(state.current_message_target(0, 1).unwrap(), cx);
        state.apply_text_event(0, TextEvent::MessageDeleted { channel_id: "general".into(), message_id: 1, summary: None }, cx);
        let messages = &state.servers[0].chat.conversation.as_ref().unwrap().messages;
        assert!(!messages.contains_key(&1));
        assert!(messages[&2].message.reply_to.is_none());
        assert!(state.editing.is_none());

        let mut expiring = channel_message(3, "general", "me", "Me", "Expiring", None);
        expiring.expires_at = Some(Instant::now() + Duration::from_secs(5));
        state.servers[0].chat.conversation.as_mut().unwrap().messages.insert(3, expiring);
        state.start_message_delete(state.current_message_target(0, 3).unwrap());
        assert!(state.deleting.is_some());
        assert!(state.prune_expired_chat_messages(0, Instant::now() + Duration::from_secs(10)));
        assert!(state.deleting.is_none());
    });
}

#[gpui::test]
fn live_direct_mutations_update_preview_unread_and_deletion_without_new_messages(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        let first = message(1, "c-bob", "me", "Me", "Fallback", 10);
        let mut last = message(2, "c-bob", "bob", "Bob", "Old", 20);
        last.reply_to = Some(ReplyPreview { id: first.id, author_id: first.author_id.clone(), author_name: first.author_name.clone(), excerpt: first.body.clone(), sent_at_unix_ms: first.sent_at_unix_ms });
        let direct = &mut state.servers[0].chat.direct;
        let mut conversation = conversation("c-bob", member("bob", "Bob"), true, Some(last.clone()));
        conversation.unread_count = 1;
        direct.conversations = vec![conversation];
        let mut open = DirectChat::new("c-bob".into());
        open.loaded = true;
        open.messages.insert(1, first.clone().into());
        open.messages.insert(2, last.clone().into());
        direct.open = Some(open);
        state.dm_view = true;
        let rows = |state: &ShellState| aggregate_direct_rows(&state.servers, &state.thumbnails, None);
        assert!(rows(state)[0].unread);

        last.edited_at_unix_ms = Some(30);
        last.body = "Edited DM".into();
        state.apply_text_event(0, TextEvent::DirectMessageEdited { message: last }, cx);
        assert_eq!(rows(state)[0].preview, "Edited DM");
        assert!(rows(state)[0].unread);
        state.apply_text_event(0, TextEvent::DirectMessageDeleted {
            conversation_id: "c-bob".into(),
            message_id: 2,
            last_message: Some(first),
            last_read_message_id: None,
            unread_count: 0,
            mention_count: 0,
        }, cx);
        assert_eq!(rows(state)[0].preview, "Fallback");
        assert!(!rows(state)[0].unread);
        assert_eq!(state.servers[0].chat.direct.open.as_ref().unwrap().messages.len(), 1);

        state.start_message_delete(state.current_message_target(0, 1).unwrap());
        state.confirm_message_delete(cx);
        let request_id = match commands.try_recv().unwrap() {
            Command::Text(_, _, text::Command::Request { request: TextRequest::DirectDelete { conversation_id, message_id: 1, request_id }, .. }) if conversation_id == "c-bob" => request_id,
            _ => panic!("expected confirmed DirectDelete"),
        };
        state.apply_text_event(0, TextEvent::DirectDeleteAccepted { request_id, conversation_id: "c-bob".into(), message_id: 1 }, cx);
        state.apply_text_event(0, TextEvent::DirectMessageDeleted {
            conversation_id: "c-bob".into(),
            message_id: 1,
            last_message: None,
            last_read_message_id: None,
            unread_count: 0,
            mention_count: 0,
        }, cx);
        assert!(state.servers[0].chat.direct.conversations[0].last_message.is_none());
        assert!(state.servers[0].chat.direct.open.as_ref().unwrap().messages.is_empty());
        assert!(state.deleting.is_none());

        // An edit can be the first event revealing a newer message than the cached list last.
        state.servers[0].chat.direct.conversations[0].last_message =
            Some(message(1, "c-bob", "bob", "Bob", "Stale preview", 10));
        state.servers[0].chat.direct.conversations[0].unread_count = 1;
        let mut newer = message(30, "c-bob", "bob", "Bob", "Newest edited", 30);
        newer.edited_at_unix_ms = Some(40);
        state.apply_text_event(0, TextEvent::DirectMessageEdited { message: newer.clone() }, cx);
        assert_eq!(rows(state)[0].preview, "Newest edited");
        assert!(rows(state)[0].unread, "a newly promoted incoming last can be unread");
        assert!(!state.servers[0].chat.direct.open.as_ref().unwrap().messages.contains_key(&30));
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
fn rendered_wide_composer_controls_share_height(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(view.debug_bounds("sidebar-scroll").is_some());
    assert!(view.debug_bounds("members-sidebar").is_some());
    assert!(view.debug_bounds("settings-open-narrow").is_none());
    assert!(view.debug_bounds("composer-hint").is_some());
    let frame = view.debug_bounds("composer-frame").unwrap();
    let attach = view.debug_bounds("attach-btn").unwrap();
    let mention = view.debug_bounds("mention-btn").unwrap();
    let send = view.debug_bounds("send-btn").unwrap();
    assert_eq!(attach.size, size(px(28.0), px(28.0)));
    assert_eq!(mention.size, attach.size);
    assert_eq!(send.size.height, px(32.0));
    assert_eq!(attach.top(), mention.top());
    for control in [attach, mention] {
        assert!(control.left() >= frame.left());
        assert!(control.right() <= frame.right());
        assert!(control.top() >= frame.top());
        assert!(control.bottom() <= frame.bottom());
    }
    assert!(send.left() >= frame.right());
    assert!((send.center().y - frame.center().y).abs() <= px(1.0));
}

#[gpui::test]
fn rendered_compact_shell_chips_and_composer_controls_share_height(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(700.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(view.debug_bounds("sidebar-scroll").is_none());
    assert!(view.debug_bounds("members-sidebar").is_none());
    assert!(view.debug_bounds("settings-open-narrow").is_some());
    assert!(view.debug_bounds("composer-hint").is_none());
    let frame = view.debug_bounds("composer-frame").unwrap();
    let attach = view.debug_bounds("attach-btn").unwrap();
    let mention = view.debug_bounds("mention-btn").unwrap();
    let send = view.debug_bounds("send-btn").unwrap();
    assert_eq!(attach.size, size(px(28.0), px(28.0)));
    assert_eq!(mention.size, attach.size);
    assert_eq!(send.size.height, px(32.0));
    for control in [attach, mention] {
        assert!(control.left() >= frame.left());
        assert!(control.right() <= frame.right());
        assert!(control.top() >= frame.top());
        assert!(control.bottom() <= frame.bottom());
    }
    assert!(send.left() >= frame.right());
}

#[gpui::test]
fn rendered_multiline_composer_grows_wraps_caps_and_scrolls(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(&mut view, &["composer-input", "composer-hint"], &[]);
    let initial_input = view.debug_bounds("composer-input").unwrap();
    let initial_frame = view.debug_bounds("composer-frame").unwrap();
    assert_eq!(initial_input.size.height, px(20.0));

    click(&mut view, "composer-input");
    view.simulate_keystrokes("h e l l o shift-enter w o r l d");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "hello\nworld");
    });
    let two_line_input = view.debug_bounds("composer-input").unwrap();
    let two_line_frame = view.debug_bounds("composer-frame").unwrap();
    assert_eq!(two_line_input.size.height, px(40.0));
    assert!(two_line_frame.size.height > initial_frame.size.height);
    let attach = view.debug_bounds("attach-btn").unwrap();
    let mention = view.debug_bounds("mention-btn").unwrap();
    let emote = view.debug_bounds("emote-btn").unwrap();
    let send = view.debug_bounds("send-btn").unwrap();
    assert_eq!(attach.top(), mention.top());
    assert_eq!(attach.top(), emote.top());
    for control in [attach, mention, emote] {
        assert!((control.center().y - two_line_frame.center().y).abs() <= px(1.0));
        assert!(control.left() >= two_line_frame.left());
        assert!(control.right() <= two_line_frame.right());
        assert!(control.top() >= two_line_frame.top());
        assert!(control.bottom() <= two_line_frame.bottom());
    }
    assert!(send.left() >= two_line_frame.right());
    assert!((send.center().y - two_line_frame.center().y).abs() <= px(1.0));
    let hint = view.debug_bounds("composer-hint").unwrap();
    assert!(hint.top() >= two_line_frame.bottom() - px(1.0));

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("hello\n".into(), "Message #General".into(), cx);
        });
        cx.notify();
    });
    view.run_until_parked();
    assert_eq!(
        view.debug_bounds("composer-input").unwrap().size.height,
        px(40.0)
    );

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("word ".repeat(22), "Message #General".into(), cx);
        });
        cx.notify();
    });
    view.run_until_parked();
    let wrapped_height = view.debug_bounds("composer-input").unwrap().size.height;
    assert!(wrapped_height > px(20.0));
    assert!(wrapped_height < px(120.0));

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("word ".repeat(120), "Message #General".into(), cx);
        });
        cx.notify();
    });
    view.run_until_parked();
    let capped_input = view.debug_bounds("composer-input").unwrap();
    let capped_frame = view.debug_bounds("composer-frame").unwrap();
    assert_eq!(capped_input.size.height, px(120.0));
    assert!(capped_frame.size.height >= px(120.0));
    assert!(capped_frame.size.height <= px(132.0));
    let scrollbar = view.debug_bounds("composer-input-scrollbar").unwrap();
    assert_eq!(scrollbar.size, size(px(3.0), px(120.0)));
    state.read_with(cx, |state, app| {
        let input = state.composer.read(app);
        assert!(input.vscroll.offset().y < px(0.0));
        input
            .vscroll
            .set_offset(gpui::point(Pixels::ZERO, Pixels::ZERO));
    });
    state.update(cx, |_state, cx| cx.notify());
    view.run_until_parked();

    click(&mut view, "composer-input");
    view.simulate_keystrokes("x");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let input = state.composer.read(app);
        assert!(input.vscroll.max_offset().y > px(0.0));
        assert!(input.vscroll.offset().y < px(0.0));
    });
    assert_eq!(
        view.debug_bounds("composer-input").unwrap().size.height,
        px(120.0)
    );

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("short".into(), "Message #General".into(), cx);
        });
        cx.notify();
    });
    view.run_until_parked();
    assert_eq!(
        view.debug_bounds("composer-input").unwrap().size.height,
        px(20.0)
    );

    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Offline("Offline".into());
        state.composer.update(cx, |input, cx| {
            input.set_content("offline one\noffline two".into(), "Message #General".into(), cx);
        });
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["composer-input", "composer-hint", "send-btn"],
        &[],
    );
    assert_eq!(
        view.debug_bounds("composer-input").unwrap().size.height,
        px(40.0)
    );
    click(&mut view, "composer-input");
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(
            state.composer.read(app).content,
            "offline one\noffline two"
        );
        assert!(state.servers[0].chat.pending.is_empty());
    });
}

#[gpui::test]
fn rendered_multiline_composer_edits_across_lines_and_limits_chars(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let copy_key = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    let paste_key = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    click(&mut view, "composer-input");
    view.simulate_keystrokes("h e l l o shift-enter w o r l d");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let input = state.composer.read(app);
        assert_eq!(input.content, "hello\nworld");
        assert_eq!(input.cursor, "hello\nworld".len());
    });

    view.simulate_keystrokes("up");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).cursor, "hello".len());
    });
    view.simulate_keystrokes("down");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).cursor, "hello\nworld".len());
    });
    view.simulate_keystrokes("up shift-down");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let input = state.composer.read(app);
        assert_eq!(input.cursor, "hello\nworld".len());
        assert_eq!(input.anchor, Some("hello".len()));
    });
    view.simulate_keystrokes(copy_key);
    view.run_until_parked();
    assert_eq!(
        cx.read_from_clipboard().and_then(|item| item.text()),
        Some("\nworld".to_owned())
    );

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content(String::new(), "Message #General".into(), cx);
        });
        cx.notify();
    });
    view.run_until_parked();
    cx.write_to_clipboard(ClipboardItem::new_string("first\r\nsecond".into()));
    click(&mut view, "composer-input");
    view.simulate_keystrokes(paste_key);
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "first\nsecond");
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("word ".repeat(120), "Message #General".into(), cx);
        });
        cx.notify();
    });
    view.run_until_parked();
    click(&mut view, "composer-input");
    view.simulate_keystrokes("home");
    view.run_until_parked();
    let last_line_start = state.read_with(cx, |state, app| state.composer.read(app).cursor);
    assert!(last_line_start > 0);
    view.simulate_keystrokes("up");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert!(state.composer.read(app).cursor < last_line_start);
    });
    view.simulate_keystrokes("shift-down");
    view.run_until_parked();
    view.simulate_keystrokes(copy_key);
    view.run_until_parked();
    assert!(cx
        .read_from_clipboard()
        .and_then(|item| item.text())
        .is_some_and(|text| !text.is_empty() && text.starts_with("word")));

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("x".repeat(8191), "Message #General".into(), cx);
        });
        cx.notify();
    });
    view.run_until_parked();
    click(&mut view, "composer-input");
    view.simulate_keystrokes("shift-enter a");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let input = state.composer.read(app);
        assert_eq!(input.content.chars().count(), 8192);
        assert!(input.content.ends_with('\n'));
    });
}

#[gpui::test]
fn rendered_multiline_composer_scrolls_caret_into_view(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.composer.update(cx, |input, cx| {
            input.set_content(
                "l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8".into(),
                "Message #General".into(),
                cx,
            );
        });
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(
            state.composer.read(app).vscroll.offset().y,
            px(-40.0)
        );
    });
    click(&mut view, "composer-input");
    view.simulate_keystrokes("up up up up up up");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let input = state.composer.read(app);
        assert_eq!(input.cursor, "l1\nl2".len());
        assert_eq!(input.vscroll.offset().y, px(-20.0));
    });
    let home = if cfg!(target_os = "macos") {
        "cmd-home"
    } else {
        "ctrl-home"
    };
    let end = if cfg!(target_os = "macos") {
        "cmd-end"
    } else {
        "ctrl-end"
    };
    view.simulate_keystrokes(home);
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let input = state.composer.read(app);
        assert_eq!(input.cursor, 0);
        assert_eq!(input.vscroll.offset().y, px(0.0));
    });
    view.simulate_keystrokes(end);
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let input = state.composer.read(app);
        assert_eq!(input.cursor, input.content.len());
        assert_eq!(input.vscroll.offset().y, px(-40.0));
    });
}

#[gpui::test]
fn rendered_multiline_edit_composer_and_enter_to_send(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(1, channel_message(1, "general", "me", "Me", "Original", None))]),
            cx,
        );
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    flush_commands(&mut commands);

    click(&mut view, "composer-input");
    view.simulate_keystrokes("o n e shift-enter t w o");
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "");
        assert_eq!(state.servers[0].chat.pending.len(), 1);
        assert_eq!(state.servers[0].chat.pending[0].body, "one\ntwo");
    });
    while commands.try_recv().is_ok() {}

    click(&mut view, "composer-input");
    view.simulate_keystrokes("up");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert!(state.editing.is_some());
        assert_eq!(state.composer_input().read(app).content, "Original");
    });
    click(&mut view, "composer-input");
    view.simulate_keystrokes("shift-enter s e c o n d");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let input = state.composer_input().read(app);
        assert_eq!(input.content, "Original\nsecond");
    });
    let input_height = view.debug_bounds("composer-input").unwrap().size.height;
    assert_eq!(input_height, px(58.0));
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    expect_controls(&mut view, &["edit-pending"], &["edit-save"]);
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Edit { .. },
                ..
            }
        ))
    ));
}

#[gpui::test]
fn single_line_inputs_stay_single_line_and_newline_hint_hides_when_compact(
    cx: &mut gpui::TestAppContext,
) {
    let info = cx.new(|cx| TextInput::new(cx));
    let submitted = Rc::new(RefCell::new(0));
    let subscription = cx.update(|cx| {
        let submitted = submitted.clone();
        cx.subscribe(&info, move |_, _: &Submit, _| {
            *submitted.borrow_mut() += 1;
        })
    });
    info.update(cx, |input, cx| {
        input.insert_text("a\r\nb", cx);
        assert_eq!(input.content, "a b");
        input.set_content("unchanged".into(), String::new(), cx);
        input.handle_key(
            &KeyDownEvent {
                keystroke: gpui::Keystroke {
                    modifiers: gpui::Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                    key: "enter".into(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            },
            None,
            cx,
        );
        assert_eq!(input.content, "unchanged");
        input.handle_key(
            &KeyDownEvent {
                keystroke: gpui::Keystroke {
                    modifiers: gpui::Modifiers::default(),
                    key: "enter".into(),
                    key_char: None,
                },
                is_held: false,
                prefer_character_input: false,
            },
            None,
            cx,
        );
        assert_eq!(input.content, "unchanged");
    });
    assert_eq!(*submitted.borrow(), 2);
    drop(subscription);

    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(700.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(&mut view, &["composer-input"], &["composer-hint"]);
}

#[gpui::test]
fn right_click_menu_closes_on_outside_click(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(1, channel_message(
                1, "general", "me", "Me", "Mine", None,
            ))]),
            cx,
        );
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    right_click(&mut view, "message-0-1");
    assert!(view.debug_bounds("message-menu").is_some());
    view.simulate_click(gpui::point(px(2.0), px(2.0)), gpui::Modifiers::none());
    view.run_until_parked();
    assert!(view.debug_bounds("message-menu").is_none());
}

#[gpui::test]
fn pasted_clipboard_image_stages_attachment_and_text_still_pastes(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let paste = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    click(&mut view, "composer-input");
    let png = tiny_attachment_png();
    let image = Image::from_bytes(ImageFormat::Png, png.clone());
    cx.write_to_clipboard(ClipboardItem::new_image(&image));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 1);
        assert_eq!(state.staged_attachments[0].name, "pasted-image.png");
        assert_eq!(state.staged_attachments[0].content_type, "image/png");
        assert_eq!(state.staged_attachments[0].bytes, png);
        assert_eq!(state.attachment_error, None);
    });

    let unsupported = Image::from_bytes(ImageFormat::Svg, b"<svg/>".to_vec());
    cx.write_to_clipboard(ClipboardItem::new_image(&unsupported));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 1);
        assert!(state
            .attachment_error
            .as_deref()
            .is_some_and(|error| error.contains("not supported")));
    });

    let jpeg = Image::from_bytes(
        ImageFormat::Jpeg,
        vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10],
    );
    cx.write_to_clipboard(ClipboardItem::new_image(&jpeg));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    let webp = Image::from_bytes(
        ImageFormat::Webp,
        b"RIFF\x04\x00\x00\x00WEBPVP8 ".to_vec(),
    );
    cx.write_to_clipboard(ClipboardItem::new_image(&webp));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 3);
        assert_eq!(state.staged_attachments[1].name, "pasted-image.jpg");
        assert_eq!(state.staged_attachments[1].content_type, "image/jpeg");
        assert_eq!(state.staged_attachments[2].name, "pasted-image.webp");
        assert_eq!(state.staged_attachments[2].content_type, "image/webp");
        assert_eq!(state.attachment_error, None);
    });

    cx.write_to_clipboard(ClipboardItem::new_string("hello".into()));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "hello");
    });
}

#[gpui::test]
fn pasted_image_while_editing_reports_the_edit_error(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(1, channel_message(
                1, "general", "me", "Me", "Original", None,
            ))]),
            cx,
        );
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    menu_click(&mut view, "message-0-1", "edit-0-1");
    click(&mut view, "composer-input");
    let paste = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    let png = tiny_attachment_png();
    let image = Image::from_bytes(ImageFormat::Png, png);
    cx.write_to_clipboard(ClipboardItem::new_image(&image));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    assert!(view.debug_bounds("edit-error").is_some());
    state.read_with(cx, |state, _| {
        assert!(state.editing.is_some());
        assert!(state.staged_attachments.is_empty());
    });
}

#[gpui::test]
fn message_menu_clears_on_disconnect_and_channel_switch(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(1, channel_message(
                1, "general", "me", "Me", "Mine", None,
            ))]),
            cx,
        );
        state.servers[0].channels.push(text_channel("other", "Other", false));
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    right_click(&mut view, "message-0-1");
    assert!(view.debug_bounds("message-menu").is_some());
    state.update(cx, |state, cx| {
        state.apply_text_update(
            0,
            text::Update::Disconnected("Offline".into()),
            cx,
        );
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
fn up_in_empty_composer_edits_latest_own_message(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([
                (1, channel_message(1, "general", "me", "Me", "First mine", None)),
                (2, channel_message(2, "general", "bob", "Bob", "His", None)),
                (3, channel_message(3, "general", "me", "Me", "Latest mine", None)),
                (4, channel_message(4, "general", "bob", "Bob", "Latest his", None)),
            ]),
            cx,
        );
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "composer-input");
    view.simulate_keystrokes("up");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert!(state.editing.is_some());
        assert_eq!(state.composer_input().read(app).content, "Latest mine");
    });
    state.update(cx, |state, cx| {
        state.cancel_message_edit();
        state.composer.update(cx, |input, cx| {
            input.set_content("draft".into(), "Message".into(), cx)
        });
    });
    view.run_until_parked();
    view.simulate_keystrokes("up");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert!(state.editing.is_none());
        assert_eq!(state.composer_input().read(app).content, "draft");
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        state.servers[0].channels[0].archived = true;
        cx.notify();
    });
    view.run_until_parked();
    view.simulate_keystrokes("up");
    view.run_until_parked();
    state.read_with(cx, |state, _| assert!(state.editing.is_none()));

    state.update(cx, |state, cx| {
        state.servers[0].channels[0].archived = false;
        state.servers[0].chat.connection = Conn::Offline("Offline".into());
        cx.notify();
    });
    view.run_until_parked();
    view.simulate_keystrokes("up");
    view.run_until_parked();
    state.read_with(cx, |state, _| assert!(state.editing.is_none()));

    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Online(7);
        state.dm_view = true;
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        let mut open = DirectChat::new("c-bob".into());
        open.loaded = true;
        open.messages.insert(
            5,
            message(5, "c-bob", "me", "Me", "Latest DM", 50).into(),
        );
        state.servers[0].chat.direct.open = Some(open);
        cx.notify();
    });
    view.run_until_parked();
    click(&mut view, "composer-input");
    view.simulate_keystrokes("up");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert!(state.editing.is_some());
        assert_eq!(state.composer_input().read(app).content, "Latest DM");
    });
}

#[gpui::test]
fn rendered_member_status_and_profile_popup_actions(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].members[1].username = Some("bob".into());
        state.servers[0].members[1].is_admin = true;
        state.servers[0].chat.online_members =
            Some(["bob".to_string()].into_iter().collect());
        state.servers[0].chat.direct.conversations = vec![conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            None,
        )];
        show_channel(
            state,
            BTreeMap::from([(1, channel_message(
                1, "general", "bob", "Bob", "Hello", None,
            ))]),
            cx,
        );
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(view.debug_bounds("members-sidebar").is_some());
    assert!(view.debug_bounds("member-status-bob").is_some());
    assert!(view.debug_bounds("member-status-me").is_some());

    click(&mut view, "member-bob");
    expect_controls(
        &mut view,
        &["profile-popup", "profile-status", "profile-dm-btn"],
        &[],
    );
    state.read_with(cx, |state, _| assert!(!state.dm_view));

    click(&mut view, "member-bob");
    expect_controls(&mut view, &["member-bob"], &["profile-popup"]);
    click(&mut view, "member-bob");
    assert!(view.debug_bounds("profile-popup").is_some());
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &["member-bob"], &["profile-popup"]);

    click(&mut view, "member-me");
    expect_controls(
        &mut view,
        &["profile-popup", "profile-status"],
        &["profile-dm-btn"],
    );
    view.simulate_click(gpui::point(px(2.0), px(2.0)), gpui::Modifiers::none());
    view.run_until_parked();
    assert!(view.debug_bounds("profile-popup").is_none());

    click(&mut view, "message-author-0-1");
    expect_controls(
        &mut view,
        &["profile-popup", "profile-status", "profile-dm-btn"],
        &[],
    );
    click(&mut view, "profile-dm-btn");
    view.run_until_parked();
    expect_controls(&mut view, &["composer-input"], &["profile-popup"]);
    state.read_with(cx, |state, _| {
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
}

#[gpui::test]
fn member_sidebar_omits_status_until_presence_is_known(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(view.debug_bounds("member-bob").is_some());
    assert!(view.debug_bounds("member-status-bob").is_none());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::OnlinePresence {
                members: vec!["bob".into()],
            },
            cx,
        );
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("member-status-bob").is_some());
}

#[gpui::test]
fn rendered_message_context_menu_has_icon_rows_copy_and_reply(
    cx: &mut gpui::TestAppContext,
) {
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
        cx.read_from_clipboard().and_then(|item| item.text()).as_deref(),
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
fn rendered_image_modal_is_fullscreen_and_closes_with_button_escape_and_backdrop(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let attachment = test_attachment("attachment-pic", AttachmentKind::Image);
    let png = tiny_attachment_png();
    let image = media::decode_attachment_image(&png).unwrap();
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![attachment.clone()], None),
            )]),
            cx,
        );
        state.media_images.insert(
            attachment_media_key(&origin, &attachment.id),
            image.clone(),
        );
        state.composer.update(cx, |input, cx| {
            input.set_content("draft".into(), "Message".into(), cx)
        });
        cx.notify();
    });
    flush_commands(&mut commands);
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let image_selector = "attachment-image-0-1-attachment-pic";
    assert!(view.debug_bounds(image_selector).is_some());

    click(&mut view, image_selector);
    expect_controls(
        &mut view,
        &["image-modal", "image-modal-content", "image-modal-close"],
        &["image-modal-download"],
    );
    view.simulate_keystrokes("x enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "draft");
    });
    assert!(
        commands.try_recv().is_err(),
        "typing or Enter while the image modal is open must not edit or send chat"
    );
    let modal = view.debug_bounds("image-modal").unwrap();
    let viewport = view.update(|window, _| window.viewport_size());
    assert!(modal.size.width >= viewport.width - px(1.0));
    assert!(modal.size.height >= viewport.height - px(1.0));

    // Clicking the image/content surface must not dismiss the modal.
    let inside = view.debug_bounds("image-modal-content").unwrap().center();
    view.simulate_mouse_move(inside, None, gpui::Modifiers::none());
    view.simulate_click(inside, gpui::Modifiers::none());
    view.run_until_parked();
    assert!(view.debug_bounds("image-modal").is_some());

    click(&mut view, "image-modal-close");
    expect_controls(&mut view, &[], &["image-modal", "image-modal-content"]);

    click(&mut view, image_selector);
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &[], &["image-modal"]);

    click(&mut view, image_selector);
    let modal = view.debug_bounds("image-modal").unwrap();
    let backdrop = gpui::point(modal.left() + px(2.0), modal.top() + px(2.0));
    view.simulate_mouse_move(backdrop, None, gpui::Modifiers::none());
    view.simulate_click(backdrop, gpui::Modifiers::none());
    view.run_until_parked();
    expect_controls(&mut view, &[], &["image-modal"]);
}

#[gpui::test]
fn rendered_image_download_saves_exact_bytes_and_reports_errors(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let save_dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let attachment = test_attachment("download-pic", AttachmentKind::Image);
    let png = tiny_attachment_png();
    let image = media::decode_attachment_image(&png).unwrap();
    let key = attachment_media_key(&origin, &attachment.id);
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![attachment.clone()], None),
            )]),
            cx,
        );
        state.media_images.insert(key.clone(), image);
        cx.notify();
    });
    flush_commands(&mut commands);
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["attachment-image-0-1-download-pic"],
        &["image-download-0-1-download-pic"],
    );

    let start_download = |view: &mut VisualTestContext| {
        right_click(view, "message-0-1");
        expect_controls(
            view,
            &["message-menu", "download-0-1-download-pic"],
            &["image-download-0-1-download-pic"],
        );
        click(view, "download-0-1-download-pic");
        view.run_until_parked();
    };

    start_download(&mut view);
    assert!(cx.did_prompt_for_new_path());
    state.read_with(cx, |state, _| {
        assert!(state.download_pending.contains(&key));
        assert!(state.download_paths.is_empty());
    });
    // Clicking while pending must not queue a second prompt or command.
    start_download(&mut view);
    let card_destination = save_dir.path().join("saved.png");
    cx.simulate_new_path_selection(|_| Some(card_destination.clone()));
    view.run_until_parked();
    match commands.try_recv() {
        Ok(Command::DownloadAttachment {
            origin: command_origin,
            attachment_id,
            url,
        }) => {
            assert!(command_origin == origin);
            assert_eq!(attachment_id, "download-pic");
            assert_eq!(url, "/v1/attachments/download-pic");
        }
        _ => panic!("download must request exact attachment bytes"),
    }
    state.update(cx, |state, cx| {
        assert!(state.download_paths.contains_key(&key));
        state.apply(
            Reply::AttachmentDownloaded {
                origin: origin.clone(),
                attachment_id: "download-pic".into(),
                result: Ok(png.clone()),
            },
            cx,
        );
    });
    view.run_until_parked();
    assert_eq!(std::fs::read(&card_destination).unwrap(), png);
    state.read_with(cx, |state, _| {
        assert!(!state.download_pending.contains(&key));
        assert!(!state.download_errors.contains_key(&key));
        assert!(!state.download_paths.contains_key(&key));
    });

    // Cancel leaves state usable and sends no download.
    start_download(&mut view);
    cx.simulate_new_path_selection(|_| None);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(!state.download_pending.contains(&key));
        assert!(state.download_paths.is_empty());
    });
    assert!(commands.try_recv().is_err());

    // Transport failure.
    start_download(&mut view);
    cx.simulate_new_path_selection(|_| Some(save_dir.path().join("failed.png")));
    view.run_until_parked();
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::DownloadAttachment { .. })
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentDownloaded {
                origin: origin.clone(),
                attachment_id: "download-pic".into(),
                result: Err(AttachmentError::Rejected(
                    "That attachment is no longer available.".into(),
                )),
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.download_errors.get(&key).map(String::as_str),
            Some("That attachment is no longer available.")
        );
    });
    assert!(view.debug_bounds("image-download-error-0-1-download-pic").is_some());

    // File write failure.
    let unwritable = save_dir.path().join("missing").join("failed.png");
    start_download(&mut view);
    cx.simulate_new_path_selection(|_| Some(unwritable.clone()));
    view.run_until_parked();
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::DownloadAttachment { .. })
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentDownloaded {
                origin: origin.clone(),
                attachment_id: "download-pic".into(),
                result: Ok(png.clone()),
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(
            state
                .download_errors
                .get(&key)
                .is_some_and(|error| error.starts_with("Could not save the file:"))
        );
    });
    assert!(!unwritable.exists());
    assert!(view.debug_bounds("image-download-error-0-1-download-pic").is_some());

    // Directory selection is rejected before a fetch starts.
    start_download(&mut view);
    cx.simulate_new_path_selection(|_| Some(save_dir.path().to_path_buf()));
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(
            state
                .download_errors
                .get(&key)
                .is_some_and(|error| error.contains("file path"))
        );
    });
    assert!(commands.try_recv().is_err());
    assert!(view.debug_bounds("image-download-error-0-1-download-pic").is_some());
}

#[gpui::test]
fn rendered_zip_card_offers_download_of_exact_bytes(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let save_dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let attachment = test_attachment("archive", AttachmentKind::File);
    let key = attachment_media_key(&origin, &attachment.id);
    let zip_bytes = b"PK\x03\x04zip-payload".to_vec();
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![attachment], None),
            )]),
            cx,
        );
    });
    flush_commands(&mut commands);
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["file-card-0-1-archive"],
        &["file-download-0-1-archive"],
    );
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &["message-menu", "download-0-1-archive"],
        &["file-download-0-1-archive"],
    );
    click(&mut view, "download-0-1-archive");
    view.run_until_parked();
    assert!(cx.did_prompt_for_new_path());
    state.read_with(cx, |state, _| assert!(state.download_pending.contains(&key)));
    let destination = save_dir.path().join("archive.zip");
    cx.simulate_new_path_selection(|_| Some(destination.clone()));
    view.run_until_parked();
    match commands.try_recv() {
        Ok(Command::DownloadAttachment {
            origin: command_origin,
            attachment_id,
            url,
        }) => {
            assert!(command_origin == origin);
            assert_eq!(attachment_id, "archive");
            assert_eq!(url, "/v1/attachments/archive");
        }
        _ => panic!("zip download must request exact attachment bytes"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentDownloaded {
                origin: origin.clone(),
                attachment_id: "archive".into(),
                result: Ok(zip_bytes.clone()),
            },
            cx,
        );
    });
    view.run_until_parked();
    assert_eq!(std::fs::read(destination).unwrap(), zip_bytes);
    state.read_with(cx, |state, _| {
        assert!(!state.download_pending.contains(&key));
        assert!(!state.download_errors.contains_key(&key));
    });
}

#[gpui::test]
fn rendered_video_card_offers_download_and_keeps_play_controls(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let attachment = test_attachment("clip", AttachmentKind::Video);
    let key = attachment_media_key(&origin, &attachment.id);
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![attachment], None),
            )]),
            cx,
        );
    });
    flush_commands(&mut commands);
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["video-play-0-1-clip"],
        &["video-download-0-1-clip"],
    );
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &["message-menu", "download-0-1-clip"],
        &["video-download-0-1-clip"],
    );
    click(&mut view, "download-0-1-clip");
    view.run_until_parked();
    assert!(cx.did_prompt_for_new_path());
    state.read_with(cx, |state, _| assert!(state.download_pending.contains(&key)));
    cx.simulate_new_path_selection(|_| None);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(!state.download_pending.contains(&key));
    });
    assert!(commands.try_recv().is_err());
}

fn test_emote(id: &str, name: &str, hash: &str) -> Emote {
    Emote {
        id: id.to_owned(),
        name: name.to_owned(),
        url: format!("/v1/emotes/{id}?v={hash}"),
    }
}

fn emote_images(emote: &Emote) -> HashMap<String, Arc<Image>> {
    HashMap::from([(
        emote.url.clone(),
        Arc::new(Image::from_bytes(
            ImageFormat::Png,
            tiny_attachment_png(),
        )),
    )])
}

fn emote_home(emotes: Vec<Emote>) -> Home {
    Home {
        server_name: "Server".into(),
        membership: member("me", "Me"),
        members: vec![member("me", "Me")],
        channels: vec![text_channel("general", "General", false)],
        server_icon: None,
        theme: None,
        upload_max_bytes: 100 * 1024 * 1024,
        emotes,
        channel_summaries: Vec::new(),
    }
}

struct EmoteBodyView {
    body: String,
    emotes: Vec<Emote>,
    images: HashMap<String, Arc<Image>>,
}

struct EmoteBodyTestView(Entity<EmoteBodyView>);

impl Render for EmoteBodyTestView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

impl Render for EmoteBodyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(message_body_element(
            Palette::DEFAULT,
            "emote-test-body".into(),
            self.body.clone(),
            &self.emotes,
            &self.images,
        ))
    }
}

#[gpui::test]
fn emote_catalog_refreshes_from_home_and_fetches_only_hash_versioned_server_assets(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let party = test_emote("e1", "party", "abcdef");
    let invalid = Emote {
        id: "e2".into(),
        name: "bad".into(),
        url: "/v1/server-icon/e2?v=deadbeef".into(),
    };
    state.update(cx, |state, cx| {
        state.servers[0]
            .emotes
            .push(party.clone());
        state.thumbnails.insert(
            "/v1/emotes/removed?v=aaaa".into(),
            Arc::new(Image::from_bytes(
                ImageFormat::Png,
                tiny_attachment_png(),
            )),
        );
        state.upsert_home(
            origin.clone(),
            ReadyServer {
                home: emote_home(vec![party.clone(), invalid.clone()]),
                generation: 4,
            },
            cx,
        );
        assert_eq!(state.servers[0].emotes.len(), 2);
        assert_eq!(state.servers[0].emotes[0].name, "party");
        assert!(!state
            .thumbnails
            .contains_key("/v1/emotes/removed?v=aaaa"));
        state.ensure_thumbnails();
    });
    let mut fetched = Vec::new();
    while let Ok(command) = commands.try_recv() {
        if let Command::FetchThumbnail(origin, url) = command {
            fetched.push((origin, url));
        }
    }
    assert!(fetched
        .iter()
        .any(|(_, url)| url == &party.url));
    assert!(!fetched
        .iter()
        .any(|(_, url)| url == &invalid.url));

    let replacement = test_emote("e3", "wave", "0123");
    state.update(cx, |state, cx| {
        state.upsert_home(
            origin,
            ReadyServer {
                home: emote_home(vec![replacement.clone()]),
                generation: 5,
            },
            cx,
        );
        assert_eq!(state.servers[0].emotes, vec![replacement]);
    });
}

#[gpui::test]
fn rendered_markdown_emotes_protect_urls_and_previews_and_keep_fallbacks_literal(
    cx: &mut gpui::TestAppContext,
) {
    let party = test_emote("e1", "party", "abcdef");
    let images = emote_images(&party);
    let view = cx.new(|_| EmoteBodyView {
        body: ":party: :unknown: https://example.com/:party: [link](https://example.com/:party:)".into(),
        emotes: vec![party.clone()],
        images,
    });
    let window = cx.add_window(|_, _| EmoteBodyTestView(view.clone()));
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    assert!(visual.debug_bounds("emote-party").is_some());
    assert!(visual.debug_bounds("emote-unknown").is_none());
    assert_eq!(
        crate::gpui_shell::markdown::emote_accessible_label("party"),
        ":party:"
    );

    view.update(cx, |view, cx| {
        view.body = "https://example.com/:party: :missing:".into();
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("emote-party").is_none());
    assert!(visual.debug_bounds("emote-missing").is_none());

    view.update(cx, |view, cx| {
        view.body = ":party:".into();
        view.emotes.clear();
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("emote-party").is_none(), "deleted emote must stay literal");

    let mut broken = view.read_with(cx, |view, _| view.emotes.clone());
    broken.push(party.clone());
    view.update(cx, |view, cx| {
        view.emotes = broken;
        view.images.clear();
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("emote-party").is_none(), "failed image must stay literal");
}

#[gpui::test]
fn custom_emotes_render_in_channels_and_direct_messages(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let party = test_emote("e1", "party", "abcdef");
    state.update(cx, |state, cx| {
        state.servers[0].emotes = vec![party.clone()];
        state.thumbnails = emote_images(&party);
        let mut row = channel_message(1, "general", "bob", "Bob", "plain body", None);
        row.message.preview = Some(LinkPreview {
            url: "https://preview.example/:party:".into(),
            domain: "preview.example".into(),
            title: ":party:".into(),
        });
        show_channel(state, BTreeMap::from([(1, row)]), cx);
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(
        view.debug_bounds("emote-party").is_none(),
        "preview metadata must not render emotes"
    );
    state.update(cx, |state, cx| {
        state.servers[0]
            .chat
            .conversation
            .as_mut()
            .unwrap()
            .messages
            .get_mut(&1)
            .unwrap()
            .message
            .body = "channel :party:".into();
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("emote-party").is_some());

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation(
                    "c-bob",
                    member("bob", "Bob"),
                    true,
                    None,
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
                messages: vec![message(2, "c-bob", "bob", "Bob", "dm :party:", 1_700_000_002_000)],
                has_more: false,
            },
            cx,
        );
    });
    view.run_until_parked();
    assert!(view.debug_bounds("emote-party").is_some());
}

#[gpui::test]
fn emote_picker_searches_inserts_and_hides_for_archived_channels(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let party = test_emote("e1", "party", "abcdef");
    state.update(cx, |state, cx| {
        state.servers[0].emotes = vec![party.clone()];
        state.thumbnails = emote_images(&party);
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "emote-btn");
    expect_controls(
        &mut view,
        &[
            "emote-picker",
            "emote-search-input",
            "emote-option-builtin-smile",
            "emote-option-custom-party",
        ],
        &[],
    );
    view.simulate_keystrokes("s m i l e");
    view.run_until_parked();
    expect_controls(&mut view, &["emote-option-builtin-smile"], &["emote-option-custom-party"]);
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "😄");
        assert!(!state.emote_picker_open);
    });
    expect_controls(&mut view, &[], &["emote-picker"]);

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
    });
    click(&mut view, "emote-btn");
    view.simulate_keystrokes("p a r t y");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["emote-option-custom-party"],
        &["emote-option-builtin-smile"],
    );
    click(&mut view, "emote-option-custom-party");
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, ":party: ");
        assert!(!state.emote_picker_open);
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
    });
    click(&mut view, "emote-btn");
    view.simulate_keystrokes("tab");
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "😄");
        assert!(!state.emote_picker_open);
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        state.servers[0].channels[0].archived = true;
        state.toggle_emote_picker(0, cx);
        assert!(!state.emote_picker_open);
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &[], &["emote-btn", "emote-picker", "composer-frame"]);
}

#[gpui::test]
fn rendered_settings_dialog_groups_sections_preserves_state_and_admin_visibility(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.admin_origin = Some(origin);
        state.admin_members = state.servers[0].members.clone();
        state.show_settings = true;
        state.settings_section = SettingsSection::Audio;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-dialog",
            "settings-tab-Account",
            "settings-tab-Audio",
            "settings-tab-Notifications",
            "settings-tab-Server",
            "noise-toggle",
        ],
        &["remember-me", "admin-emote-list"],
    );
    let account_tab = view.debug_bounds("settings-tab-Account").unwrap();
    let audio_tab = view.debug_bounds("settings-tab-Audio").unwrap();
    let notifications_tab = view.debug_bounds("settings-tab-Notifications").unwrap();
    let server_tab = view.debug_bounds("settings-tab-Server").unwrap();
    assert!(account_tab.top() < audio_tab.top());
    assert!(audio_tab.top() < notifications_tab.top());
    assert!(notifications_tab.top() < server_tab.top());
    assert_eq!(account_tab.left(), audio_tab.left());

    click(&mut view, "settings-tab-Account");
    expect_controls(
        &mut view,
        &[
            "settings-account",
            "remember-me",
            "avatar-upload",
            "display-name-save",
            "sign-out",
        ],
        &["noise-toggle", "admin-emote-list"],
    );
    state.update(cx, |state, cx| {
        state.display_name_input.update(cx, |input, cx| {
            input.set_content("Draft Name".into(), "Display name".into(), cx)
        });
    });
    click(&mut view, "settings-tab-Audio");
    click(&mut view, "settings-tab-Account");
    state.read_with(cx, |state, cx| {
        assert_eq!(state.display_name_input.read(cx).value(), "Draft Name");
    });
    state.update(cx, |state, cx| {
        state.appearance_error = Some((
            state.servers[0].origin.clone(),
            AppearanceKind::Avatar,
            "Avatar too large".into(),
        ));
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &["avatar-error"], &["server-theme-error"]);
    click(&mut view, "settings-tab-Server");
    expect_controls(&mut view, &[], &["avatar-error", "server-theme-error"]);
    state.update(cx, |state, cx| {
        state.appearance_error = Some((
            state.servers[0].origin.clone(),
            AppearanceKind::Theme,
            "Theme rejected".into(),
        ));
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["server-theme-error"],
        &["avatar-error"],
    );
    state.update(cx, |state, cx| {
        state.appearance_error = None;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-server",
            "server-icon-upload",
            "theme-apply",
            "attachment-limits-save",
            "admin-emote-list",
            "admin-refresh",
            "admin-remove-bob",
        ],
        &["remember-me", "noise-toggle"],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        state.admin_origin = None;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-tab-Account",
            "settings-tab-Audio",
            "settings-tab-Notifications",
            "remember-me",
        ],
        &[
            "settings-tab-Server",
            "settings-server",
            "admin-emote-list",
            "server-icon-upload",
        ],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.settings_section = SettingsSection::Notifications;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-tab-Server",
            "settings-notifications",
            "notifications-server-0-all",
            "notifications-server-0-mentions-dms",
            "notifications-server-0-muted",
        ],
        &["settings-server", "remember-me", "noise-toggle"],
    );
}

#[gpui::test]
fn rendered_settings_dialog_compact_navigation_stays_inside_window(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.show_settings = true;
        state.settings_section = SettingsSection::Account;
        cx.notify();
    });
    let window = cx.open_window(size(px(700.0), px(600.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let dialog = view.debug_bounds("settings-dialog").unwrap();
    assert!(dialog.left() >= px(0.0) && dialog.top() >= px(0.0));
    assert!(dialog.right() <= px(700.0) && dialog.bottom() <= px(600.0));
    for id in [
        "settings-tab-Account",
        "settings-tab-Audio",
        "settings-tab-Notifications",
        "settings-tab-Server",
    ] {
        let tab = view.debug_bounds(id).unwrap();
        assert!(tab.left() >= dialog.left() && tab.right() <= dialog.right());
        assert!(tab.top() >= dialog.top() && tab.bottom() <= dialog.bottom());
    }
    let account_tab = view.debug_bounds("settings-tab-Account").unwrap();
    let audio_tab = view.debug_bounds("settings-tab-Audio").unwrap();
    assert!(account_tab.left() < audio_tab.left());
    assert_eq!(account_tab.top(), audio_tab.top());
    let remember = view.debug_bounds("remember-me").unwrap();
    assert!(remember.left() >= dialog.left() && remember.right() <= dialog.right());
    let scroll = view.debug_bounds("settings-scroll").unwrap();
    assert!(scroll.size.width > px(0.0) && scroll.right() <= dialog.right());
    click(&mut view, "settings-tab-Server");
    expect_controls(
        &mut view,
        &["settings-server", "server-icon-upload", "settings-scroll"],
        &["remember-me"],
    );
}

#[gpui::test]
fn rendered_settings_sign_out_confirms_and_reports_errors(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.show_settings = true;
        state.settings_section = SettingsSection::Account;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}

    expect_controls(
        &mut view,
        &["sign-out"],
        &["sign-out-confirm", "sign-out-cancel", "sign-out-error"],
    );
    settings_click(&mut view, &state, "sign-out");
    expect_controls(
        &mut view,
        &["sign-out-confirm", "sign-out-cancel"],
        &["sign-out"],
    );
    settings_click(&mut view, &state, "sign-out-cancel");
    expect_controls(&mut view, &["sign-out"], &["sign-out-confirm", "sign-out-cancel"]);
    assert!(commands.try_recv().is_err());

    settings_click(&mut view, &state, "sign-out");
    settings_click(&mut view, &state, "sign-out-confirm");
    expect_controls(
        &mut view,
        &["sign-out-pending"],
        &["sign-out", "sign-out-confirm", "sign-out-cancel"],
    );
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::SignOut(replied)) if replied == origin
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::SignedOut {
                origin: origin.clone(),
                cleared: false,
            },
            cx,
        );
        state.settings_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    });
    view.run_until_parked();
    assert!(state.read_with(cx, |state, _| state.sign_out_error.is_some()));
    settings_scroll_to(&mut view, &state, "sign-out-error");
    expect_controls(
        &mut view,
        &["sign-out-error", "sign-out"],
        &["sign-out-confirm"],
    );

    settings_click(&mut view, &state, "sign-out");
    settings_click(&mut view, &state, "sign-out-confirm");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::SignOut(replied)) if replied == origin
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::SignedOut {
                origin: origin.clone(),
                cleared: true,
            },
            cx,
        );
        state.settings_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["settings-sign-in"],
        &["sign-out", "sign-out-error"],
    );
    state.read_with(cx, |state, _| {
        assert!(state.servers[0].signed_out);
        assert!(state.servers[0].membership.is_none());
    });
    click(&mut view, "settings-sign-in");
    state.read_with(cx, |state, _| {
        assert!(!state.show_settings);
        assert!(state.show_join);
        assert!(state.join_mode == JoinMode::SignIn);
    });
    view.update(|window, cx| {
        let expected = state
            .read(cx)
            .join_username
            .read(cx)
            .focus_handle(cx);
        assert_eq!(window.focused(cx), Some(expected));
    });
}

#[gpui::test]
fn rendered_settings_admin_member_remove_requires_confirmation(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        state.admin_origin = Some(origin.clone());
        state.admin_members = state.servers[0].members.clone();
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    while commands.try_recv().is_ok() {}

    settings_click(&mut view, &state, "admin-remove-bob");
    expect_controls(
        &mut view,
        &["admin-remove-confirm-bob", "admin-remove-cancel-bob"],
        &["admin-remove-bob"],
    );
    assert!(commands.try_recv().is_err());
    settings_click(&mut view, &state, "admin-remove-cancel-bob");
    expect_controls(
        &mut view,
        &["admin-remove-bob"],
        &["admin-remove-confirm-bob", "admin-remove-cancel-bob"],
    );
    settings_click(&mut view, &state, "admin-remove-bob");
    settings_click(&mut view, &state, "admin-remove-confirm-bob");
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Admin(replied, AdminAction::Remove(id)))
            if replied == origin && id == "bob"
    ));
}

#[gpui::test]
fn rendered_settings_escape_and_close_restore_focus_to_opener(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "settings-open-rail");
    assert!(state.read_with(cx, |state, _| state.show_settings));
    let opener = state.read_with(cx, |state, _| state.settings_return_focus.clone());
    let opener = opener.expect("settings opener focus should be captured");
    view.update(|window, cx| {
        let settings_focus = state.read(cx).settings_focus.clone();
        assert_eq!(window.focused(cx), Some(settings_focus));
    });
    for _ in 0..40 {
        view.simulate_keystrokes("tab");
        view.update(|window, cx| {
            let settings_focus = state.read(cx).settings_focus.clone();
            let focused = window.focused(cx).expect("Tab should focus a dialog control");
            assert!(
                focused == settings_focus || settings_focus.contains(&focused, window),
                "Tab escaped the settings dialog"
            );
        });
    }
    for _ in 0..40 {
        view.simulate_keystrokes("shift-tab");
        view.update(|window, cx| {
            let settings_focus = state.read(cx).settings_focus.clone();
            let focused = window.focused(cx).expect("Shift+Tab should focus a dialog control");
            assert!(
                focused == settings_focus || settings_focus.contains(&focused, window),
                "Shift+Tab escaped the settings dialog"
            );
        });
    }
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    assert!(!state.read_with(cx, |state, _| state.show_settings));
    view.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(opener.clone()));
    });

    click(&mut view, "settings-open-rail");
    assert!(state.read_with(cx, |state, _| state.show_settings));
    let opener = state
        .read_with(cx, |state, _| state.settings_return_focus.clone())
        .unwrap();
    click(&mut view, "settings-close");
    assert!(!state.read_with(cx, |state, _| state.show_settings));
    view.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(opener));
    });
}

#[gpui::test]
fn admin_emotes_visibility_upload_delete_and_errors(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let party = test_emote("e1", "party", "abcdef");
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.servers[0].emotes = vec![party.clone()];
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        state.admin_origin = Some(origin.clone());
        cx.notify();
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "admin-emote-list",
            "emote-file-pick",
            "emote-upload",
            "emote-delete-e1",
        ],
        &["emote-admin-error"],
    );
    while commands.try_recv().is_ok() {}

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[],
        &["admin-emote-list", "emote-file-pick", "emote-upload"],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.admin_origin = Some(origin.clone());
        state.admin_emote_name.update(cx, |input, cx| {
            input.set_content("Bad Name".into(), String::new(), cx)
        });
        state.admin_emote_file = Some(("bad.png".into(), tiny_attachment_png()));
        state.submit_admin_emote(origin.clone(), cx);
        assert!(state
            .admin_emote_error
            .as_deref()
            .is_some_and(|error| error.contains("Emote names must match")));
    });
    assert!(commands.try_recv().is_err());

    state.update(cx, |state, cx| {
        state.admin_emote_name.update(cx, |input, cx| {
            input.set_content("party".into(), String::new(), cx)
        });
        state.submit_admin_emote(origin.clone(), cx);
    });
    match commands.try_recv() {
        Ok(Command::UploadEmote { origin: o, name, bytes }) => {
            assert!(o == origin);
            assert_eq!(name, "party");
            assert!(!bytes.is_empty());
        }
        _ => panic!("expected upload command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::EmoteUploaded {
                origin: origin.clone(),
                name: "party".into(),
                result: Err(crate::api::EmoteError::Rejected(
                    "That emote name is already reserved.".into(),
                )),
            },
            cx,
        );
        assert_eq!(
            state.admin_emote_error.as_deref(),
            Some("That emote name is already reserved.")
        );
        state.apply(
            Reply::EmoteUploaded {
                origin: origin.clone(),
                name: "party".into(),
                result: Ok(party.clone()),
            },
            cx,
        );
        assert_eq!(
            state.admin_emote_notice.as_deref(),
            Some("Custom emote added.")
        );
    });
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::FetchHome(o)) if o == origin
    ));

    state.update(cx, |state, cx| {
        state.submit_admin_emote_delete(origin.clone(), "e1".into(), cx);
    });
    match commands.try_recv() {
        Ok(Command::DeleteEmote { origin: o, id }) => {
            assert!(o == origin);
            assert_eq!(id, "e1");
        }
        _ => panic!("expected delete command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::EmoteDeleted {
                origin: origin.clone(),
                id: "e1".into(),
                result: Ok(()),
            },
            cx,
        );
        assert_eq!(
            state.admin_emote_notice.as_deref(),
            Some("Custom emote deleted.")
        );
    });
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::FetchHome(o)) if o == origin
    ));
}

#[gpui::test]
fn emote_picker_is_available_in_direct_messages(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let party = test_emote("e1", "party", "abcdef");
    state.update(cx, |state, cx| {
        state.dm_view = true;
        state.servers[0].emotes = vec![party.clone()];
        state.thumbnails = emote_images(&party);
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation(
                    "c-bob",
                    member("bob", "Bob"),
                    true,
                    None,
                )],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(&mut view, &["dm-emote-btn"], &["emote-btn", "emote-picker"]);
    click(&mut view, "dm-emote-btn");
    expect_controls(&mut view, &["emote-picker", "emote-search-input"], &[]);
    view.simulate_keystrokes("p a r t y");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["emote-option-custom-party"],
        &["emote-option-builtin-smile"],
    );
    click(&mut view, "emote-option-custom-party");
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, ":party: ");
        assert!(!state.emote_picker_open);
    });
}

#[test]
fn message_timestamps_and_day_labels_use_local_time() {
    let offset = UtcOffset::from_hms(-5, 0, 0).unwrap();
    let instant = time::Date::from_calendar_date(2026, time::Month::December, 23)
        .unwrap()
        .with_hms(2, 5, 9)
        .unwrap()
        .assume_utc();
    let ms = instant.unix_timestamp() * 1000;
    assert_eq!(short_local_timestamp(ms, offset).as_deref(), Some("9:05 PM"));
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
            conversation.messages.values().map(|row| {
                (row.message.id, row.message.author_id.as_str())
            }),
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
        state.servers[0].chat.expected.push_back(Expected::History(1));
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

        state.servers[0].chat.expected.push_back(Expected::History(2));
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
        state.servers[0].chat.direct.conversations = vec![conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            None,
        )];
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
            DirectVisible::from(message(
                3,
                "c-bob",
                "bob",
                "Bob",
                "Three",
                base + day,
            )),
        );
        open.visit.refresh_marker(|| Some(1));
        open.visit.observe_history(
            None,
            open.messages.values().map(|row| (row.message.id, row.message.author_id.as_str())),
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
        assert!(std::iter::from_fn(|| commands.try_recv().ok()).any(|command| matches!(
            command,
            Command::Text(_, _, text::Command::Request {
                request: TextRequest::DirectMarkRead { conversation_id, message_id: Some(3) },
                ..
            }) if conversation_id == "c-bob"
        )));

        listed.last_read_message_id = Some(3);
        listed.unread_count = 0;
        state.apply_text_event(0, TextEvent::DirectConversationUpdated { conversation: listed }, cx);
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
fn rendered_jump_to_present_tracks_new_messages_while_scrolled_away(
    cx: &mut gpui::TestAppContext,
) {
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
        state.apply_text_event(0, TextEvent::Message { message: message.message }, cx);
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
        state.apply_text_event(0, TextEvent::Message { message: message.message }, cx);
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

#[gpui::test]
fn rendered_hover_action_bar_preserves_layout_and_menu_permissions(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([
                (1, channel_message(1, "general", "bob", "Bob", "His message", None)),
                (2, channel_message(2, "general", "me", "Me", "My message", None)),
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
    expect_controls(&mut view, &["reply-0-1", "more-0-1"], &["reply-0-2", "more-0-2"]);
    let after = view.debug_bounds("message-0-1").unwrap();
    assert_eq!(before.origin, after.origin);
    assert_eq!(before.size, after.size);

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
fn rendered_message_rows_use_roving_focus_and_keyboard_context_menu(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([
                (1, channel_message(1, "general", "bob", "Bob", "One", None)),
                (2, channel_message(2, "general", "me", "Me", "Two", None)),
                (3, channel_message(3, "general", "bob", "Bob", "Three", None)),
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
        &["message-menu", "reply-menu-0-2", "edit-0-2", "copy-0-2", "delete-0-2"],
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
        assert_eq!(window.focused(cx), Some(item_focuses[item_count - 1].clone()));
    });
    view.simulate_keystrokes("down");
    view.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(item_focuses[0].clone()));
    });
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["reply-0-2", "more-0-2"],
        &["message-menu"],
    );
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
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) =
        commands.try_recv()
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
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) =
        commands.try_recv()
    {
        if let TextRequest::Typing { .. } = request {
            throttled.push(request);
        }
    }
    assert!(throttled.is_empty());

    state.update(cx, |state, cx| {
        let (target, _) = state.servers[0].chat.typing_sent.clone().unwrap();
        state.servers[0].chat.typing_sent =
            Some((target, Instant::now() - Duration::from_secs(3)));
        state.periodic_tick(cx);
    });
    let mut refreshed = Vec::new();
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) =
        commands.try_recv()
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
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) =
        commands.try_recv()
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
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) =
        commands.try_recv()
    {
        if let TextRequest::Typing { channel_id, typing } = request {
            switched.push((channel_id, typing));
        }
    }
    assert_eq!(switched, vec![("general".to_string(), false)]);

    state.update(cx, |state, cx| {
        state.dm_view = true;
        state.servers[0].chat.direct.conversations = vec![conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            None,
        )];
        state.select_dm(0, "c-bob".into(), cx);
        state.composer.update(cx, |input, cx| {
            input.set_content("dm typing".into(), String::new(), cx);
        });
    });
    let mut direct_started = Vec::new();
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) =
        commands.try_recv()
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
    while let Ok(Command::Text(_, _, text::Command::Request { request, .. })) =
        commands.try_recv()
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
            BTreeMap::from([(
                1,
                channel_message(1, "general", "me", "Me", "Mine", None),
            )]),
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
        state
            .servers[0]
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
        state.apply_text_event(0, TextEvent::Message { message: message.message }, cx);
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
        state.apply_text_update(0, text::Update::Disconnected("offline"), cx);
        assert!(state.servers[0].chat.typing_peers.is_empty());
        assert!(state.servers[0].chat.typing_sent.is_none());
    });

    state.update(cx, |state, cx| {
        state.servers[0].chat.connection = Conn::Online(8);
        state.dm_view = true;
        state.servers[0].chat.direct.conversations = vec![conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            None,
        )];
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

fn type_composer_text(
    state: &Entity<ShellState>,
    cx: &mut gpui::TestAppContext,
    text: &str,
) {
    for character in text.chars() {
        let key = if character == ' ' {
            "space".to_owned()
        } else {
            character.to_string()
        };
        let character = character.to_string();
        state.update(cx, |state, cx| {
            let event = KeyDownEvent {
                keystroke: gpui::Keystroke {
                    modifiers: gpui::Modifiers::default(),
                    key: key.into(),
                    key_char: Some(character.into()),
                },
                is_held: false,
                prefer_character_input: false,
            };
            state
                .composer
                .update(cx, |input, cx| input.handle_key(&event, None, cx));
        });
    }
}

#[gpui::test]
fn rendered_inline_autocomplete_filters_selects_and_gates_offline_archived(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let party = test_emote("e1", "party", "abcdef");
    state.update(cx, |state, cx| {
        state.servers[0].emotes = vec![party.clone()];
        state.thumbnails = emote_images(&party);
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "composer-input");

    type_composer_text(&state, cx, "hi @");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "inline-mention-picker",
            "inline-mention-option-bob",
            "inline-mention-option-carol",
            "inline-mention-option-dave",
        ],
        &["inline-mention-option-me"],
    );
    type_composer_text(&state, cx, "c");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["inline-mention-option-carol"],
        &[
            "inline-mention-option-bob",
            "inline-mention-option-dave",
        ],
    );
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "hi @Carol ");
        assert_eq!(
            state
                .pending_mentions
                .iter()
                .map(|chip| chip.id.as_str())
                .collect::<Vec<_>>(),
            vec!["carol"]
        );
        assert!(state.inline_autocomplete.is_none());
    });
    expect_controls(&mut view, &[], &["inline-mention-picker"]);

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        state.pending_mentions.clear();
        cx.notify();
    });
    type_composer_text(&state, cx, "hello @b");
    view.run_until_parked();
    expect_controls(&mut view, &["inline-mention-picker"], &[]);
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "hello @b");
        assert!(state.inline_autocomplete.is_none());
    });
    expect_controls(&mut view, &[], &["inline-mention-picker"]);

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    });
    type_composer_text(&state, cx, "@c");
    view.run_until_parked();
    click(&mut view, "inline-mention-option-carol");
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "@Carol ");
        assert_eq!(
            state
                .pending_mentions
                .iter()
                .map(|chip| chip.id.as_str())
                .collect::<Vec<_>>(),
            vec!["carol"]
        );
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        state.pending_mentions.clear();
        cx.notify();
    });
    type_composer_text(&state, cx, "hi :par");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["inline-emote-picker", "inline-emote-option-custom-party"],
        &["inline-emote-option-builtin-smile"],
    );
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "hi :party: ");
        assert!(state.inline_autocomplete.is_none());
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    });
    type_composer_text(&state, cx, "hi :smi");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["inline-emote-option-builtin-smile"],
        &["inline-emote-option-custom-party"],
    );
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "hi 😄");
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    });
    type_composer_text(&state, cx, ":zzzz");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.inline_autocomplete.is_none());
    });
    expect_controls(&mut view, &[], &["inline-emote-picker"]);

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    });
    click(&mut view, "mention-btn");
    expect_controls(&mut view, &["mention-picker"], &[]);
    click(&mut view, "mention-option-dave");
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "@Dave ");
        assert_eq!(state.pending_mentions[0].id, "dave");
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        state.pending_mentions.clear();
        cx.notify();
    });
    type_composer_text(&state, cx, "hi :par");
    view.run_until_parked();
    expect_controls(&mut view, &["inline-emote-picker"], &[]);
    state.update(cx, |state, cx| {
        state.apply_text_update(0, text::Update::Disconnected("Offline".into()), cx);
        cx.notify();
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.inline_autocomplete.is_none());
    });
    expect_controls(&mut view, &[], &["inline-emote-picker"]);
    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        cx.notify();
    });
    type_composer_text(&state, cx, ":sm");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.inline_autocomplete.is_none());
    });
    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        state.servers[0].chat.connection = Conn::Online(7);
        state.servers[0].channels[0].archived = true;
        cx.notify();
    });
    type_composer_text(&state, cx, "@b");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.inline_autocomplete.is_none());
    });
}

#[gpui::test]
fn drafts_persist_debounced_restore_and_clear_only_on_confirmed_send(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let key = ShellState::draft_key(&origin, "general");
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.composer.update(cx, |input, cx| {
            input.set_content("persisted draft".into(), "Message #General".into(), cx)
        });
        state.note_draft_content("persisted draft".into());
        state.periodic_tick(cx);
    });
    assert!(!dir.path().join("drafts.json").exists());
    state.update(cx, |state, cx| {
        state.draft_save_due = Some(Instant::now() - Duration::from_millis(1));
        state.periodic_tick(cx);
    });
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert_eq!(stored.get(&key).map(String::as_str), Some("persisted draft"));

    let (restored, _restored_commands) = state_with_server(cx, dir.path(), HashMap::new());
    restored.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        assert_eq!(state.composer.read(cx).content, "persisted draft");
    });

    restored.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("send me".into(), "Message #General".into(), cx)
        });
        state.note_draft_content("send me".into());
        state.flush_drafts(cx);
        state.submit_composer(cx);
        assert!(state.composer.read(cx).content.is_empty());
        state.flush_drafts(cx);
    });
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert_eq!(stored.get(&key).map(String::as_str), Some("send me"));

    let send_id = restored.read_with(cx, |state, _| state.servers[0].chat.pending[0].id.clone());
    restored.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Accepted {
                send_id,
                message: None,
            },
            cx,
        );
        state.flush_drafts(cx);
    });
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert!(!stored.contains_key(&key));

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("discard me".into(), "Message #General".into(), cx)
        });
        state.note_draft_content("discard me".into());
        state.flush_drafts(cx);
        state.composer.update(cx, |input, cx| input.clear(cx));
        state.note_draft_content(String::new());
        state.flush_drafts(cx);
    });
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert!(!stored.contains_key(&key));
}

#[gpui::test]
fn late_send_receipt_preserves_a_newer_draft(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        while commands.try_recv().is_ok() {}
        state.composer.update(cx, |input, cx| {
            input.set_content("first message".into(), String::new(), cx)
        });
        state.submit_composer(cx);
    });
    let Ok(Command::Text(
        _,
        _,
        text::Command::Request {
            request: TextRequest::Send { send_id, .. },
            ..
        },
    )) = commands.try_recv() else {
        panic!("expected a text channel send");
    };
    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("new draft".into(), String::new(), cx)
        });
        state.submit_composer(cx);
        state.flush_drafts(cx);
        state.apply_text_event(0, TextEvent::Accepted { send_id, message: None }, cx);
    });
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::Text(_, _, text::Command::Request {
            request: TextRequest::Send { body, .. },
            ..
        })) if body == "new draft"
    ));
    let (reopened, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    reopened.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        assert_eq!(state.composer.read(cx).content, "new draft");
    });
}

#[gpui::test]
fn retrying_an_older_pending_send_preserves_the_newer_draft(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let png = tiny_attachment_png();
    let older_send = state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        while commands.try_recv().is_ok() {}
        assert!(state.stage_attachment("older.png".into(), png.clone()));
        state.composer.update(cx, |input, cx| {
            input.set_content("older message".into(), String::new(), cx)
        });
        state.submit_composer(cx);
        state.servers[0].chat.pending[0].id.clone()
    });
    let Ok(Command::UploadAttachment { client_id: older_file, .. }) = commands.try_recv() else {
        panic!("expected the older attachment upload");
    };
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: older_file.clone(),
                result: Err(AttachmentError::Rejected("upload failed".into())),
            },
            cx,
        );
        assert!(state.stage_attachment("newer.png".into(), png));
        state.composer.update(cx, |input, cx| {
            input.set_content("newer draft".into(), String::new(), cx)
        });
        state.submit_composer(cx);
        state.flush_drafts(cx);
        state.retry_pending(0, &older_send);
    });
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::UploadAttachment { name, .. }) if name == "newer.png"
    ));
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::UploadAttachment { client_id, .. }) if client_id == older_file
    ));
    state.update(cx, |state, cx| {
        // The retried attachment finishes first; the newer upload is still in flight.
        state.apply(
            Reply::AttachmentUploaded {
                origin,
                client_id: older_file.clone(),
                result: Ok(test_draft(&older_file, AttachmentKind::Image)),
            },
            cx,
        );
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::Text(_, _, text::Command::Request {
                request: TextRequest::Send { send_id, .. },
                ..
            })) if send_id == older_send
        ));
        state.apply_text_event(
            0,
            TextEvent::Accepted { send_id: older_send, message: None },
            cx,
        );
        state.flush_drafts(cx);
    });
    let (reopened, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    reopened.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        assert_eq!(state.composer.read(cx).content, "newer draft");
    });
}

#[gpui::test]
fn draft_cleanup_removes_stale_channels_directs_and_servers(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let general = ShellState::draft_key(&origin, "general");
    let stale_channel = ShellState::draft_key(&origin, "old-channel");
    let stale_dm = ShellState::dm_draft_key(&origin, "c-old");
    let stale_server = "https://removed.example|general".to_owned();
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.drafts.insert(general.clone(), "keep".into());
        state.drafts.insert(stale_channel.clone(), "gone channel".into());
        state.drafts.insert(stale_dm.clone(), "gone dm".into());
        state.drafts.insert(stale_server.clone(), "gone server".into());
        state.apply_text_event(
            0,
            TextEvent::Channels {
                channels: vec![text_channel("general", "General", false)],
            },
            cx,
        );
        assert!(state.drafts.contains_key(&general));
        assert!(!state.drafts.contains_key(&stale_channel));
        assert!(state.drafts.contains_key(&stale_dm));
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation(
                    "c-bob",
                    member("bob", "Bob"),
                    true,
                    None,
                )],
            },
            cx,
        );
        assert!(!state.drafts.contains_key(&stale_dm));
        state.apply(
            Reply::ProfileOpened {
                origins: vec![origin.clone()],
                signed_out: Vec::new(),
            },
            cx,
        );
        assert!(state.drafts.contains_key(&general));
        assert!(!state.drafts.contains_key(&stale_server));
        state.flush_drafts(cx);
    });
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert_eq!(stored.get(&general).map(String::as_str), Some("keep"));
    assert!(!stored.contains_key(&stale_channel));
    assert!(!stored.contains_key(&stale_dm));
    assert!(!stored.contains_key(&stale_server));
}

#[gpui::test]
fn drafts_survive_server_switches_and_dm_view(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let second_origin = Origin::parse("https://second.example").unwrap();
    let second_key = ShellState::draft_key(&second_origin, "general");
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.composer.update(cx, |input, cx| {
            input.set_content("first draft".into(), "Message #General".into(), cx)
        });
        state.note_draft_content("first draft".into());
        state.drafts.insert(second_key.clone(), "second draft".into());
        let mut second = server(&Options {
            origin: second_origin.clone(),
        });
        second.chat.connection = Conn::Online(8);
        state.servers.push(second);
        state.set_channels(
            1,
            vec![text_channel("general", "General", false)],
            cx,
        );
        assert_eq!(
            state.drafts.get(&second_key).map(String::as_str),
            Some("second draft")
        );
        state.switch_server(1, cx);
        assert_eq!(state.composer.read(cx).content, "second draft");
        state.switch_server(0, cx);
        assert_eq!(state.composer.read(cx).content, "first draft");
        state.open_dm_view(cx);
        assert_eq!(
            state.drafts.get(&ShellState::draft_key(&origin, "general")).map(String::as_str),
            Some("first draft")
        );
        state.leave_dm_view(cx);
        assert_eq!(state.composer.read(cx).content, "first draft");
        state.flush_drafts(cx);
    });
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert_eq!(
        stored
            .get(&ShellState::draft_key(&origin, "general"))
            .map(String::as_str),
        Some("first draft")
    );
    assert_eq!(stored.get(&second_key).map(String::as_str), Some("second draft"));
}

#[gpui::test]
fn rejected_send_does_not_resurrect_or_block_draft_discard(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let key = ShellState::draft_key(&origin, "general");
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.composer.update(cx, |input, cx| {
            input.set_content("failed body".into(), "Message #General".into(), cx)
        });
        state.note_draft_content("failed body".into());
        state.flush_drafts(cx);
        state.submit_composer(cx);
        state.flush_drafts(cx);
    });
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert_eq!(stored.get(&key).map(String::as_str), Some("failed body"));
    let send_id = state.read_with(cx, |state, _| state.servers[0].chat.pending[0].id.clone());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Rejected {
                send_id: Some(send_id.clone()),
                message: "refused".into(),
            },
            cx,
        );
        state.flush_drafts(cx);
    });
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert!(!stored.contains_key(&key));
    state.update(cx, |state, cx| {
        state.retry_pending(0, &send_id);
        state.composer.update(cx, |input, cx| {
            input.set_content("new draft".into(), "Message #General".into(), cx)
        });
        state.note_draft_content("new draft".into());
        state.composer.update(cx, |input, cx| input.clear(cx));
        state.note_draft_content(String::new());
        state.flush_drafts(cx);
    });
    let stored: HashMap<String, String> =
        serde_json::from_slice(&std::fs::read(dir.path().join("drafts.json")).unwrap()).unwrap();
    assert!(!stored.contains_key(&key));
}

#[gpui::test]
fn inline_mention_replacement_reconciles_chips_and_spaces(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.composer.update(cx, |input, cx| {
            input.set_content("@Carol".into(), "Message #General".into(), cx)
        });
        state.pending_mentions.push(MentionChip {
            id: "carol".into(),
            display_name: "Carol".into(),
        });
        state.add_mention_replacing(0, "dave".into(), Some((0, 6)), cx);
        assert_eq!(state.composer.read(cx).content, "@Dave ");
        assert_eq!(
            state
                .pending_mentions
                .iter()
                .map(|chip| chip.id.as_str())
                .collect::<Vec<_>>(),
            vec!["dave"]
        );
        state.composer.update(cx, |input, cx| {
            input.set_content("@Car ".into(), "Message #General".into(), cx)
        });
        state.pending_mentions.push(MentionChip {
            id: "carol".into(),
            display_name: "Carol".into(),
        });
        state.add_mention_replacing(0, "carol".into(), Some((0, 4)), cx);
        assert_eq!(state.composer.read(cx).content, "@Carol ");
        assert_eq!(
            state
                .pending_mentions
                .iter()
                .map(|chip| chip.id.as_str())
                .collect::<Vec<_>>(),
            vec!["carol"]
        );
    });
}

#[gpui::test]
fn pasted_and_dropped_files_stage_with_validation_and_drop_hover(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let png_path = files.path().join("pasted.png");
    std::fs::write(&png_path, tiny_attachment_png()).unwrap();
    let text_path = files.path().join("dropped.txt");
    std::fs::write(&text_path, b"dropped text").unwrap();
    let empty_path = files.path().join("empty.bin");
    std::fs::write(&empty_path, b"").unwrap();
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "composer-input");
    let paste = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    cx.write_to_clipboard(ClipboardItem {
        entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
            [png_path.clone()].into_iter().collect(),
        ))],
    });
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 1);
        assert_eq!(state.staged_attachments[0].name, "pasted.png");
        assert_eq!(state.staged_attachments[0].content_type, "image/png");
        assert_eq!(state.staged_attachments[0].bytes, tiny_attachment_png());
    });

    state.update(cx, |state, cx| {
        state.ingest_attachment_paths(vec![text_path.clone()], cx);
    });
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 2);
        assert_eq!(state.staged_attachments[1].name, "dropped.txt");
        assert_eq!(state.staged_attachments[1].bytes, b"dropped text");
    });

    state.update(cx, |state, cx| {
        state.ingest_attachment_paths(vec![empty_path.clone()], cx);
    });
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 2);
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("empty"))
        );
    });

    state.update(cx, |state, cx| {
        state.servers[0].upload_max_bytes = 4;
        state.attachment_error = None;
        state.ingest_attachment_paths(vec![text_path.clone()], cx);
    });
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 2);
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("too large"))
        );
    });

    state.update(cx, |state, cx| {
        state.servers[0].upload_max_bytes = 1024 * 1024;
        state.attachment_error = None;
        state.attachment_drop_hovered = true;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &["attachment-drop-target"], &[]);
    state.update(cx, |state, cx| {
        state.attachment_drop_hovered = false;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &[], &["attachment-drop-target"]);

    let extra: Vec<PathBuf> = (0..5)
        .map(|index| {
            let path = files.path().join(format!("extra-{index}.txt"));
            std::fs::write(&path, b"extra").unwrap();
            path
        })
        .collect();
    state.update(cx, |state, cx| {
        state.ingest_attachment_paths(extra, cx);
    });
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 4);
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("four"))
        );
    });
}

#[gpui::test]
fn pending_attachments_show_state_cancel_and_retry_without_duplicates(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let png = tiny_attachment_png();
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        assert!(state.stage_attachment("one.png".into(), png.clone()));
        assert!(state.stage_attachment("two.png".into(), png.clone()));
        state.composer.update(cx, |input, cx| {
            input.set_content("with files".into(), "Message #General".into(), cx)
        });
        while receiver.try_recv().is_ok() {}
        state.submit_composer(cx);
    });
    let mut uploads = Vec::new();
    for _ in 0..2 {
        match receiver.try_recv() {
            Ok(Command::UploadAttachment { client_id, .. }) => uploads.push(client_id),
            _ => panic!("expected two uploads"),
        }
    }
    let send_id = state.read_with(cx, |state, _| state.servers[0].chat.pending[0].id.clone());
    let first = uploads[0].clone();
    let second = uploads[1].clone();
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: first.clone(),
                result: Ok(test_draft(&first, AttachmentKind::Image)),
            },
            cx,
        );
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: second.clone(),
                result: Err(AttachmentError::Rejected("second failed".into())),
            },
            cx,
        );
        assert!(matches!(
            &state.servers[0].chat.pending[0].status,
            SendStatus::Failed(message) if message == "second failed"
        ));
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let item = &state.servers[0].chat.pending[0];
        assert_eq!(item.attachments.len(), 2);
        assert!(item.attachments[0].uploaded.is_some());
        assert!(item.attachments[1].failed.is_some());
        assert!(
            state
                .composer
                .read(app)
                .content
                .is_empty()
        );
    });
    state.update(cx, |state, _cx| {
        state.retry_pending_attachment(0, &send_id, &second, _cx);
    });
    match receiver.try_recv() {
        Ok(Command::UploadAttachment { client_id, .. }) => assert_eq!(client_id, second),
        _ => panic!("expected retry of only failed upload"),
    }
    assert!(receiver.try_recv().is_err(), "must not duplicate uploaded files");
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: second.clone(),
                result: Ok(test_draft(&second, AttachmentKind::Image)),
            },
            cx,
        );
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Send {
                    body,
                    attachments,
                    ..
                },
                ..
            }
        )) if body == "with files"
            && attachments == vec![format!("uploaded-{first}"), format!("uploaded-{second}")]
    ));

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("cancel me".into(), "Message #General".into(), cx)
        });
        assert!(state.stage_attachment("cancel.png".into(), png.clone()));
        while receiver.try_recv().is_ok() {}
        state.submit_composer(cx);
    });
    let mut cancel_upload = None;
    let cancel_send_id = state.read_with(cx, |state, _| {
        state.servers[0].chat.pending.last().unwrap().id.clone()
    });
    if let Ok(Command::UploadAttachment { client_id, .. }) = receiver.try_recv() {
        cancel_upload = Some(client_id);
    }
    let cancel_client = cancel_upload.expect("cancel upload command");
    state.update(cx, |state, cx| {
        state.cancel_pending_attachment(0, &cancel_send_id, &cancel_client, cx);
    });
    state.read_with(cx, |state, _| {
        let item = state.servers[0]
            .chat
            .pending
            .iter()
            .find(|item| item.id == cancel_send_id)
            .expect("pending message remains until text send confirms");
        assert!(item.attachments.is_empty());
        assert!(matches!(item.status, SendStatus::Pending(_)));
    });
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: cancel_client,
                result: Ok(test_draft("canceled", AttachmentKind::Image)),
            },
            cx,
        );
    });
    let mut sent_without_attachments = 0;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Send { body, attachments, .. },
                ..
            },
        ) = command
        {
            assert_eq!(body, "cancel me");
            assert!(attachments.is_empty());
            sent_without_attachments += 1;
        }
    }
    assert_eq!(
        sent_without_attachments, 1,
        "late upload must not send again"
    );
}

#[gpui::test]
fn archived_channel_blocks_pending_attachment_send(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        assert!(state.stage_attachment("late.png".into(), tiny_attachment_png()));
        state.composer.update(cx, |input, cx| {
            input.set_content("blocked body".into(), "Message #General".into(), cx)
        });
        while receiver.try_recv().is_ok() {}
        state.submit_composer(cx);
    });
    let upload_id = match receiver.try_recv() {
        Ok(Command::UploadAttachment { client_id, .. }) => client_id,
        _ => panic!("expected upload command"),
    };
    while receiver.try_recv().is_ok() {}
    state.update(cx, |state, cx| {
        state.servers[0].channels[0].archived = true;
        state.apply(
            Reply::AttachmentUploaded {
                origin,
                client_id: upload_id,
                result: Ok(test_draft("late", AttachmentKind::Image)),
            },
            cx,
        );
    });
    state.read_with(cx, |state, _| {
        assert!(matches!(
            &state.servers[0].chat.pending[0].status,
            SendStatus::Failed(message) if message.contains("archived")
        ));
    });
    assert!(
        receiver.try_recv().is_err(),
        "must not send after the channel is archived"
    );
}

#[gpui::test]
fn quick_switcher_filters_selects_and_esc_preserves_draft(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        state.servers[0].channels.push(text_channel("random", "Random", false));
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
        assert!(state.quick_switcher_open);
        assert_eq!(state.quick_switcher_selected, 1);
    });
    view.simulate_keystrokes("r a n");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.quick_switcher_input.read(app).value(), "ran");
        let entries = state.quick_switcher_filtered("ran");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "Random");
    });
    view.simulate_keystrokes("down up enter");
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(!state.quick_switcher_open);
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
    click(&mut view, "composer-input");
    view.simulate_keystrokes(open_switcher);
    view.run_until_parked();
    expect_controls(&mut view, &["quick-switcher"], &[]);
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &[], &["quick-switcher"]);
    state.read_with(cx, |state, app| {
        assert!(!state.quick_switcher_open);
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
        assert!(state.quick_switcher_open);
        assert!(!state.show_settings);
    });
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert!(!state.quick_switcher_open);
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
        state.servers[0].channels.push(text_channel("random", "Random", false));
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
        state.servers[0].chat.direct.conversations = vec![conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            None,
        )];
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
        assert_eq!(state.channel_marker(0, "general"), Some(ChannelMarker::Unread));
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(_, _, text::Command::Request {
            request: TextRequest::MarkUnread { .. },
            ..
        }))
    ));
    right_click(&mut view, "channel-general");
    click(&mut view, "conversation-mark-read");
    state.read_with(cx, |state, _| {
        assert_eq!(state.channel_marker(0, "general"), None);
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(_, _, text::Command::Request {
            request: TextRequest::MarkRead { .. },
            ..
        }))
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
        Ok(Command::Text(_, _, text::Command::Request {
            request: TextRequest::DirectMarkUnread { .. },
            ..
        }))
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
        Ok(Command::Text(_, _, text::Command::Request {
            request: TextRequest::DirectMarkRead { .. },
            ..
        }))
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
        assert_eq!(state.channel_marker(0, "general"), Some(ChannelMarker::Unread));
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
        assert!(state.servers[0].chat.notice.as_deref().is_some_and(|notice| notice.contains("Cannot")));
        state.servers[0].chat.connection = Conn::Offline("offline".into());
        assert!(!state.conversation_menu_can_toggle(&menu));
    });
}

#[gpui::test]
fn notification_settings_update_preferences_and_persist(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.show_settings = true;
        state.settings_section = SettingsSection::Notifications;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    settings_click(&mut view, &state, "notifications-server-0-muted");
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.notifications.preferences().server_level(&origin),
            crate::notifications::NotificationLevel::Muted
        );
    });
    let saved = Profile::new(dir.path().to_path_buf())
        .load_notification_preferences()
        .ok()
        .expect("saved notification preferences should load");
    assert_eq!(
        saved.server_level(&origin),
        crate::notifications::NotificationLevel::Muted
    );

    settings_click(&mut view, &state, "notifications-channel-general-muted");
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.notifications.preferences().conversation_override(
                &origin,
                &crate::notifications::ConversationTarget::Channel("general".into()),
            ),
            Some(crate::notifications::NotificationLevel::Muted)
        );
    });
    settings_click(&mut view, &state, "notifications-channel-general-default");
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.notifications.preferences().conversation_override(
                &origin,
                &crate::notifications::ConversationTarget::Channel("general".into()),
            ),
            None
        );
    });
}

#[gpui::test]
fn notification_badge_tracks_server_unread_and_mentions(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let cleared = state.read_with(cx, |state, _| state.notification_badge_state());
    assert_eq!(cleared.title, "Voice");
    assert_eq!(cleared.dock_badge, None);

    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![
            text_channel("general", "General", false),
            text_channel("archive", "Archive", true),
        ];
        state.servers[0].chat.channel_summaries.insert(
            "general".into(),
            ChannelSummary {
                channel_id: "general".into(),
                latest_message_id: Some(12),
                latest_mention_id: Some(12),
                last_read_message_id: None,
                unread_count: 3,
                mention_count: 1,
            },
        );
        state.servers[0].chat.channel_summaries.insert(
            "archive".into(),
            ChannelSummary {
                channel_id: "archive".into(),
                latest_message_id: Some(5),
                latest_mention_id: None,
                last_read_message_id: None,
                unread_count: 4,
                mention_count: 0,
            },
        );
        cx.notify();
    });
    let unread = state.read_with(cx, |state, _| state.notification_badge_state());
    assert_eq!(unread.title, "Voice (3 unread, 1 mention)");
    assert_eq!(unread.dock_badge.as_deref(), Some("3"));

    state.update(cx, |state, cx| {
        state.servers[0].chat.channel_summaries.clear();
        cx.notify();
    });
    let cleared = state.read_with(cx, |state, _| state.notification_badge_state());
    assert_eq!(cleared.title, "Voice");
    assert_eq!(cleared.dock_badge, None);
}

#[gpui::test]
fn rendered_admin_channel_management_actions_and_errors(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.admin_origin = Some(origin.clone());
        state.admin_channels_loaded = true;
        state.admin_channels = vec![
            text_channel("general", "General", false),
            Channel {
                id: "voice".into(),
                name: "Lounge".into(),
                kind: ChannelKind::Voice,
                archived: true,
            },
        ];
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(900.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-server",
            "admin-channel-create",
            "admin-channel-kind-text",
            "admin-channel-kind-voice",
            "admin-channel-row-general",
            "admin-channel-row-voice",
            "admin-channel-rename-general",
            "admin-channel-archive-general",
            "admin-channel-restore-voice",
        ],
        &[],
    );
    while commands.try_recv().is_ok() {}

    // Validation rejects an empty name inline without sending a request.
    settings_click(&mut view, &state, "admin-channel-kind-voice");
    state.update(cx, |state, cx| {
        state.admin_channel_create_name.update(cx, |input, cx| {
            input.set_content("   ".into(), "New channel name".into(), cx)
        });
    });
    view.run_until_parked();
    settings_click(&mut view, &state, "admin-channel-create");
    assert!(commands.try_recv().is_err());
    state.read_with(cx, |state, _| {
        assert_eq!(state.admin_channel_create_kind, ChannelKind::Voice);
        assert!(state.admin_channel_error.is_some());
        assert!(state.admin_channel_busy.is_none());
    });
    view.run_until_parked();
    assert!(view.debug_bounds("admin-channel-error").is_some());

    // Creating disables duplicate requests until the reply lands, then clears input.
    state.update(cx, |state, cx| {
        state.admin_channel_create_name.update(cx, |input, cx| {
            input.set_content("  New Voice  ".into(), "New channel name".into(), cx)
        });
    });
    view.run_until_parked();
    settings_click(&mut view, &state, "admin-channel-create");
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::CreateChannel { name, kind })) => {
            assert_eq!(name, "New Voice");
            assert_eq!(kind, ChannelKind::Voice);
        }
        _ => panic!("expected create channel command"),
    }
    state.read_with(cx, |state, _| assert!(state.admin_channel_busy.is_some()));
    settings_click(&mut view, &state, "admin-channel-create");
    assert!(commands.try_recv().is_err());
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::Channel(Channel {
                    id: "new".into(),
                    name: "New Voice".into(),
                    kind: ChannelKind::Voice,
                    archived: false,
                }),
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.admin_channel_busy.is_none());
        assert!(state.admin_channels.iter().any(|channel| channel.id == "new"));
    });
    let create_cleared = state.read_with(cx, |state, app| {
        state.admin_channel_create_name.read(app).value().is_empty()
    });
    assert!(create_cleared);

    // Archive requires confirmation before sending.
    settings_click(&mut view, &state, "admin-channel-archive-general");
    assert!(commands.try_recv().is_err());
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["admin-channel-archive-confirm-general", "admin-channel-archive-cancel-general"],
        &["admin-channel-archive-general"],
    );
    settings_click(&mut view, &state, "admin-channel-archive-confirm-general");
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::ArchiveChannel(id))) => assert_eq!(id, "general"),
        _ => panic!("expected archive channel command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::Channel(Channel {
                    id: "general".into(),
                    name: "General".into(),
                    kind: ChannelKind::Text,
                    archived: true,
                }),
            },
            cx,
        );
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["admin-channel-restore-general"],
        &[
            "admin-channel-archive-general",
            "admin-channel-archive-confirm-general",
        ],
    );

    // Rename edits inline and sends the trimmed name.
    settings_click(&mut view, &state, "admin-channel-rename-general");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["admin-channel-rename-input", "admin-channel-rename-save", "admin-channel-rename-cancel"],
        &["admin-channel-rename-general"],
    );
    state.update(cx, |state, cx| {
        state.admin_channel_rename_input.update(cx, |input, cx| {
            input.set_content("  Lobby  ".into(), "Channel name".into(), cx)
        });
    });
    view.run_until_parked();
    settings_click(&mut view, &state, "admin-channel-rename-save");
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::RenameChannel { id, name })) => {
            assert_eq!(id, "general");
            assert_eq!(name, "Lobby");
        }
        _ => panic!("expected rename channel command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::Channel(Channel {
                    id: "general".into(),
                    name: "Lobby".into(),
                    kind: ChannelKind::Text,
                    archived: true,
                }),
            },
            cx,
        );
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["admin-channel-restore-general", "admin-channel-rename-general"],
        &["admin-channel-rename-input"],
    );

    // Restore sends the archived channel id.
    settings_click(&mut view, &state, "admin-channel-restore-voice");
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::RestoreChannel(id))) => assert_eq!(id, "voice"),
        _ => panic!("expected restore channel command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminChannelFailed {
                origin: origin.clone(),
                error: crate::api::ChannelError::Rejected("No channel has that ID.".into()),
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(state.admin_channel_busy.is_none());
        assert_eq!(
            state.admin_channel_error.as_deref(),
            Some("No channel has that ID.")
        );
    });
    state.update(&mut view.cx, |state, cx| {
        state.settings_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("admin-channel-error").is_some());

    // The admin section disappears when membership loses admin.
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        state.admin_origin = None;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["settings-tab-Account"],
        &["settings-server", "admin-channel-create", "admin-channel-row-general"],
    );
}

#[gpui::test]
fn notification_activation_navigates_to_channel_and_direct_conversation(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let second_origin = Origin::parse("https://second.example").unwrap();
    let mut second = server(&Options {
        origin: second_origin.clone(),
    });
    second.channels = vec![text_channel("lobby", "Lobby", false)];
    second.chat.direct.conversations = vec![conversation(
        "dm-1",
        member("bob", "Bob"),
        true,
        None,
    )];
    state.update(cx, |state, _cx| {
        state.servers.push(second);
    });

    state.update(cx, |state, cx| {
        state.show_settings = true;
        state.quick_switcher_open = true;
        state.show_join = true;
        state.navigate_to_notification(
            crate::notifications::FocusRequest {
                origin: second_origin.as_str().to_owned(),
                target: crate::notifications::ConversationTarget::Channel("lobby".into()),
            },
            cx,
        );
    });
    state.read_with(cx, |state, _| {
        assert_eq!(state.selected, Some(1));
        assert!(!state.dm_view);
        assert!(!state.show_settings);
        assert!(!state.quick_switcher_open);
        assert!(!state.show_join);
        assert_eq!(
            state.servers[1]
                .chat
                .conversation
                .as_ref()
                .map(|conversation| conversation.channel_id.as_str()),
            Some("lobby")
        );
        assert!(state.focus_composer);
    });

    state.update(cx, |state, _cx| {
        state.selected = Some(0);
        state.dm_view = false;
        state.focus_composer = false;
    });
    let response = crate::notifications::FocusRequest {
        origin: second_origin.as_str().to_owned(),
        target: crate::notifications::ConversationTarget::Direct("dm-1".into()),
    }
    .tag();
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
        tag: response.into(),
        action_id: None,
    });
    state.read_with(cx, |state, _| {
        assert_eq!(state.selected, Some(1));
        assert!(state.dm_view);
        assert_eq!(
            state.servers[1]
                .chat
                .direct
                .open
                .as_ref()
                .map(|open| open.conversation_id.as_str()),
            Some("dm-1")
        );
        assert!(state.focus_composer);
    });
}

#[gpui::test]
fn channel_activity_notifies_for_unselected_mentions_and_suppresses_duplicates(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    cx.update(|app| app.set_app_identity("local.voice.desktop", "Voice"));
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.notifications.set_permission_for_test(
            crate::notifications::NotificationPermission::Authorized,
        );
        state.apply_text_event(
            0,
            TextEvent::ChannelActivity {
                channel_id: "general".into(),
                message_id: 70,
                mentions_caller: true,
                unread_count: 1,
                mention_count: 1,
                author_id: "bob".into(),
                author_name: "Bob".into(),
                body: "hey @me".into(),
            },
            cx,
        );
    });
    let delivered = cx.delivered_system_notifications();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].title.to_string(), "Bob in #General · Server");
    assert_eq!(delivered[0].body.to_string(), "hey @me");

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::ChannelActivity {
                channel_id: "general".into(),
                message_id: 70,
                mentions_caller: true,
                unread_count: 1,
                mention_count: 1,
                author_id: "bob".into(),
                author_name: "Bob".into(),
                body: "hey @me".into(),
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::ChannelActivity {
                channel_id: "general".into(),
                message_id: 71,
                mentions_caller: false,
                unread_count: 2,
                mention_count: 1,
                author_id: "bob".into(),
                author_name: "Bob".into(),
                body: "unmentioned chatter".into(),
            },
            cx,
        );
    });
    assert_eq!(cx.delivered_system_notifications().len(), 1);
}

#[gpui::test]
fn direct_list_and_updates_notify_only_when_last_message_advances(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    cx.update(|app| app.set_app_identity("local.voice.desktop", "Voice"));
    let bob = member("bob", "Bob");
    state.update(cx, |state, cx| {
        state.notifications.set_permission_for_test(
            crate::notifications::NotificationPermission::Authorized,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation(
                    "c-bob",
                    bob.clone(),
                    true,
                    Some(message(1, "c-bob", "bob", "Bob", "old dm", 1)),
                )],
            },
            cx,
        );
    });
    assert!(cx.delivered_system_notifications().is_empty());

    let arriving = conversation(
        "c-bob",
        bob.clone(),
        true,
        Some(message(2, "c-bob", "bob", "Bob", "new dm", 2)),
    );
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![arriving.clone()],
            },
            cx,
        );
    });
    let delivered = cx.delivered_system_notifications();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].title.to_string(), "Bob · Server");
    assert_eq!(delivered[0].body.to_string(), "new dm");

    // Read-marker updates reuse last_message and must not notify again.
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversationUpdated {
                conversation: arriving,
            },
            cx,
        );
    });
    assert_eq!(cx.delivered_system_notifications().len(), 1);

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversationUpdated {
                conversation: conversation(
                    "c-bob",
                    bob,
                    true,
                    Some(message(3, "c-bob", "bob", "Bob", "newer dm", 3)),
                ),
            },
            cx,
        );
    });
    let shown = cx.shown_system_notifications();
    assert_eq!(shown.len(), 2);
    assert_eq!(shown[1].body.to_string(), "newer dm");
}

#[gpui::test]
fn admin_channel_actions_wait_for_initial_load_and_apply_live_updates(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.admin_origin = Some(origin.clone());
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        state.admin_channel_create_name.update(cx, |input, cx| {
            input.set_content("lobby".into(), "New channel name".into(), cx)
        });
        state.submit_admin_channel_create(cx);
    });
    while commands.try_recv().is_ok() {}
    state.update(cx, |state, cx| {
        state.submit_admin_channel_create(cx);
        assert!(state.admin_channel_locked());
        assert!(state.admin_channel_busy.is_none());
        assert!(state.admin_channel_error.is_none());
    });
    assert!(commands.try_recv().is_err());

    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminChannelFailed {
                origin: origin.clone(),
                error: crate::api::ChannelError::Rejected("Could not load channels.".into()),
            },
            cx,
        );
        assert!(!state.admin_channels_loaded);
        assert!(state.admin_channel_error.is_some());
        state.retry_admin_channels(cx);
        assert!(state.admin_channel_error.is_none());
    });
    match commands.try_recv() {
        Ok(Command::Admin(_, AdminAction::Channels)) => {}
        _ => panic!("expected retry channels request"),
    }

    state.update(cx, |state, cx| {
        state.apply(
            Reply::AdminUpdated {
                origin: origin.clone(),
                data: AdminData::Channels(vec![
                    text_channel("voice", "Voice", false),
                    text_channel("general", "General", false),
                ]),
            },
            cx,
        );
    });
    assert!(!state.read_with(cx, |state, _| state.admin_channel_locked()));
    let ordered: Vec<String> = state.read_with(cx, |state, _| {
        state
            .admin_channels
            .iter()
            .map(|channel| channel.id.clone())
            .collect()
    });
    assert_eq!(ordered, vec!["general", "voice"]);

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Channels {
                channels: vec![
                    text_channel("general", "General", false),
                    text_channel("voice", "Voice", true),
                    text_channel("remote", "Remote", false),
                ],
            },
            cx,
        );
    });
    let live: Vec<(String, bool)> = state.read_with(cx, |state, _| {
        state
            .admin_channels
            .iter()
            .map(|channel| (channel.id.clone(), channel.archived))
            .collect()
    });
    assert_eq!(
        live,
        vec![
            ("general".to_owned(), false),
            ("remote".to_owned(), false),
            ("voice".to_owned(), true),
        ]
    );
}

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
        Ok(Command::Voice(_, _, voice::Command::SetDeafened { deafened: false, .. })) => {}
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
        &["voice-mute-btn", "voice-deafen-btn", "voice-input-device-btn"],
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
        state.audio_settings.push_to_talk_key = "v".into();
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
        assert!(state.handle_push_to_talk_key_down(&down, cx));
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
        assert!(state.handle_push_to_talk_key_up(&up, cx));
        assert_eq!(state.voice.microphone(), Microphone::PushToTalkIdle);
    });
    match commands.try_recv() {
        Ok(Command::Voice(_, _, voice::Command::SetMuted { muted: true, .. })) => {}
        _ => panic!("expected PTT release-to-mute command"),
    }

    state.update(cx, |state, cx| {
        assert!(state.handle_push_to_talk_key_down(&down, cx));
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::Voice(_, _, voice::Command::SetMuted { muted: false, .. }))
        ));
        state.periodic_tick(cx);
        assert_eq!(state.voice.microphone(), Microphone::PushToTalkIdle);
        assert!(matches!(
            commands.try_recv(),
            Ok(Command::Voice(_, _, voice::Command::SetMuted { muted: true, .. }))
        ));
        assert!(!state.handle_push_to_talk_key_up(&up, cx));

        // Losing focus must also clear a press blocked by manual mute.
        state.toggle_mute_voice(cx);
        while commands.try_recv().is_ok() {}
        assert!(state.handle_push_to_talk_key_down(&down, cx));
        assert_eq!(state.voice.microphone(), Microphone::Muted);
        assert!(commands.try_recv().is_err());
        state.periodic_tick(cx);
        assert!(state.handle_push_to_talk_key_down(&down, cx));
        assert!(commands.try_recv().is_err());
    });
    while commands.try_recv().is_ok() {}

    // Capturing a new key updates the persisted setting.
    state.update(cx, |state, cx| {
        state.capture_push_to_talk_key = true;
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
            assert_eq!(settings.push_to_talk_key, "b");
            assert!(settings.push_to_talk);
            saved = true;
        }
    }
    assert!(saved);
    state.update(cx, |state, _cx| {
        state.capture_push_to_talk_key = true;
        state.dismiss_settings();
        assert!(!state.capture_push_to_talk_key);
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
        &["ptt-toggle", "ptt-key-capture", "noise-toggle"],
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
        assert_eq!(
            state.call_devices,
            Some(("Mic A".into(), "Out A".into()))
        );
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

fn long_name_state(state: &mut ShellState, cx: &mut Context<ShellState>) {
    let long_name = "Very long display name that should truncate cleanly ".repeat(4);
    state.servers[0].name = Some("Extremely long server name ".repeat(6));
    state.servers[0].channels = vec![
        text_channel("general", &"Long text channel name ".repeat(6), false),
        Channel {
            id: "voice-long".into(),
            name: "Long voice channel name ".repeat(6),
            kind: ChannelKind::Voice,
            archived: false,
        },
    ];
    state.servers[0].members = vec![member("me", &long_name), member("bob", &long_name)];
    state.servers[0].membership = Some(member("me", &long_name));
    state.select_channel("general".into(), cx);
    state.servers[0].chat.conversation = Some(Conversation {
        channel_id: "general".into(),
        messages: BTreeMap::from([(
            1,
            channel_message(
                1,
                "general",
                "bob",
                "Bob",
                &format!("Long message body {}", "word ".repeat(180)),
                None,
            ),
        )]),
        loaded: true,
        ..Conversation::default()
    });
    state.servers[0].chat.connection = Conn::Online(1);
}

#[gpui::test]
fn rendered_long_names_stay_inside_compact_window(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        long_name_state(state, cx);
        cx.notify();
    });
    let window = cx.open_window(size(px(700.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "settings-open-narrow",
            "chip-general",
            "voice-chip-voice-long",
            "composer-frame",
            "attach-btn",
            "mention-btn",
            "emote-btn",
            "send-btn",
            "message-0-1",
            "voice-bar",
        ],
        &[],
    );
    for id in [
        "settings-open-narrow",
        "chip-general",
        "voice-chip-voice-long",
        "composer-frame",
        "attach-btn",
        "mention-btn",
        "emote-btn",
        "send-btn",
        "voice-bar",
    ] {
        let bounds = view.debug_bounds(id).unwrap();
        assert!(
            bounds.left() >= px(0.0)
                && bounds.top() >= px(0.0)
                && bounds.right() <= px(700.0)
                && bounds.bottom() <= px(750.0),
            "{id} escaped compact window: {bounds:?}"
        );
    }
    let frame = view.debug_bounds("composer-frame").unwrap();
    for id in ["attach-btn", "mention-btn", "emote-btn", "send-btn"] {
        let control = view.debug_bounds(id).unwrap();
        assert!(control.right() <= 700.0.into());
        assert!(
            control.bottom() >= frame.top() && control.top() <= frame.bottom(),
            "{id} outside composer frame"
        );
    }
}

#[gpui::test]
fn rendered_long_names_stay_inside_wide_window(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        long_name_state(state, cx);
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "sidebar-scroll",
            "channel-general",
            "members-sidebar",
            "message-0-1",
            "composer-frame",
            "send-btn",
        ],
        &[],
    );
    let sidebar = view.debug_bounds("sidebar-scroll").unwrap();
    let members = view.debug_bounds("members-sidebar").unwrap();
    let channel = view.debug_bounds("channel-general").unwrap();
    assert!(channel.left() >= sidebar.left() && channel.right() <= sidebar.right());
    let message = view.debug_bounds("message-0-1").unwrap();
    assert!(message.left() >= sidebar.right() && message.right() <= members.left());
    for id in ["sidebar-scroll", "members-sidebar", "composer-frame", "send-btn"] {
        let bounds = view.debug_bounds(id).unwrap();
        assert!(
            bounds.left() >= px(0.0)
                && bounds.top() >= px(0.0)
                && bounds.right() <= px(1100.0)
                && bounds.bottom() <= px(750.0),
            "{id} escaped wide window: {bounds:?}"
        );
    }
}

#[gpui::test]
fn rendered_empty_states_are_explicit_in_channel_dm_and_member_surfaces(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels.clear();
        state.servers[0].members.clear();
        state.servers[0].chat.voice_presence = Some(HashMap::new());
        state.servers[0].chat.direct.list_loaded = true;
        state.servers[0].chat.direct.conversations.clear();
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "sidebar-empty-text",
            "sidebar-empty-voice",
            "members-empty-state",
        ],
        &["dm-empty-state"],
    );
    state.update(cx, |state, cx| {
        state.open_dm_view(cx);
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["dm-empty-state"],
        &["members-empty-state"],
    );
}

#[test]
fn focus_ring_tokens_contrast_across_default_light_and_saturated_themes() {
    let light = resolve_palette(Some(&ServerTheme {
        accent: "#3b5bdb".into(),
        background: "#f5f5f5".into(),
        surface: "#ffffff".into(),
        text: "#1f2328".into(),
    }));
    let saturated = resolve_palette(Some(&ServerTheme {
        accent: "#ff4d00".into(),
        background: "#120a1a".into(),
        surface: "#21102e".into(),
        text: "#fff4e6".into(),
    }));
    for palette in [Palette::DEFAULT, light, saturated] {
        assert!(
            contrast_ratio(palette.text, palette.selection_fill()) >= 3.0,
            "focus ring contrast on selection in {palette:?}"
        );
        assert!(
            contrast_ratio(palette.text, palette.call_fill()) >= 3.0,
            "focus ring/status contrast on call bar in {palette:?}"
        );
        assert_ne!(
            palette.success(),
            palette.danger(),
            "success and error states stay visually distinct in {palette:?}"
        );
    }
}


#[gpui::test]
fn rendered_compact_empty_channel_and_voice_states_are_explicit(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels.clear();
        state.servers[0].members.clear();
        state.servers[0].chat.voice_presence = Some(HashMap::new());
        cx.notify();
    });
    let window = cx.open_window(size(px(700.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["compact-empty-text", "compact-empty-voice"],
        &["compact-state-text", "compact-state-voice"],
    );
}

#[gpui::test]
fn rendered_dm_failure_state_is_not_shown_as_loading(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].chat.direct.list_loaded = false;
        state.servers[0].chat.direct.list_error = Some("Direct messages failed.".into());
        state.dm_view = true;
        cx.notify();
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["dm-list-error", "dm-error-state", "dm-retry"],
        &["dm-empty-state"],
    );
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
        if let Command::Text(_, _, text::Command::Request {
            request: TextRequest::MarkRead { channel_id, .. },
            ..
        }) = command
            && channel_id == "general"
        {
            marked = true;
        }
    }
    assert!(marked, "Alt+Shift+M should mark the selected channel read");
}
