use super::*;
use gpui::ClipboardItem;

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
fn rendered_compact_shell_chips_and_composer_controls_share_height(cx: &mut gpui::TestAppContext) {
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
    view.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-end"
    } else {
        "ctrl-end"
    });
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
            input.set_content(
                "offline one\noffline two".into(),
                "Message #General".into(),
                cx,
            );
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
        assert_eq!(state.composer.read(app).content, "offline one\noffline two");
        assert!(state.servers[0].chat.pending.is_empty());
    });
}

#[gpui::test]
fn rendered_multiline_composer_edits_across_lines_and_limits_chars(cx: &mut gpui::TestAppContext) {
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
    assert!(
        cx.read_from_clipboard()
            .and_then(|item| item.text())
            .is_some_and(|text| !text.is_empty() && text.starts_with("word"))
    );

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("x".repeat(8191), "Message #General".into(), cx);
        });
        cx.notify();
    });
    view.run_until_parked();
    click(&mut view, "composer-input");
    view.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-end"
    } else {
        "ctrl-end"
    });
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
        assert_eq!(state.composer.read(app).vscroll.offset().y, px(-40.0));
    });
    click(&mut view, "composer-input");
    view.simulate_keystrokes(if cfg!(target_os = "macos") {
        "cmd-end"
    } else {
        "ctrl-end"
    });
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
            BTreeMap::from([(
                1,
                channel_message(1, "general", "me", "Me", "Original", None),
            )]),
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
fn up_in_empty_composer_edits_latest_own_message(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([
                (
                    1,
                    channel_message(1, "general", "me", "Me", "First mine", None),
                ),
                (2, channel_message(2, "general", "bob", "Bob", "His", None)),
                (
                    3,
                    channel_message(3, "general", "me", "Me", "Latest mine", None),
                ),
                (
                    4,
                    channel_message(4, "general", "bob", "Bob", "Latest his", None),
                ),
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
        open.messages
            .insert(5, message(5, "c-bob", "me", "Me", "Latest DM", 50).into());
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

fn type_composer_text(state: &Entity<ShellState>, cx: &mut gpui::TestAppContext, text: &str) {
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
        &["inline-mention-option-bob", "inline-mention-option-dave"],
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
    assert_eq!(
        stored.get(&key).map(String::as_str),
        Some("persisted draft")
    );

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
    )) = commands.try_recv()
    else {
        panic!("expected a text channel send");
    };
    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("new draft".into(), String::new(), cx)
        });
        state.submit_composer(cx);
        state.flush_drafts(cx);
        state.apply_text_event(
            0,
            TextEvent::Accepted {
                send_id,
                message: None,
            },
            cx,
        );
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
    let Ok(Command::UploadAttachment {
        client_id: older_file,
        ..
    }) = commands.try_recv()
    else {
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
            TextEvent::Accepted {
                send_id: older_send,
                message: None,
            },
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
        state
            .drafts
            .insert(stale_channel.clone(), "gone channel".into());
        state.drafts.insert(stale_dm.clone(), "gone dm".into());
        state
            .drafts
            .insert(stale_server.clone(), "gone server".into());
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
                conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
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
        state
            .drafts
            .insert(second_key.clone(), "second draft".into());
        let mut second = server(&Options {
            origin: second_origin.clone(),
        });
        second.chat.connection = Conn::Online(8);
        state.servers.push(second);
        state.set_channels(1, vec![text_channel("general", "General", false)], cx);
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
            state
                .drafts
                .get(&ShellState::draft_key(&origin, "general"))
                .map(String::as_str),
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
    assert_eq!(
        stored.get(&second_key).map(String::as_str),
        Some("second draft")
    );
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
