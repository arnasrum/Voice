use super::*;

#[test]
fn display_name_rules_match_server_messages() {
    assert!(validate_display_name("Aria").is_ok());
    assert!(validate_display_name("  Aria  ").is_ok());
    assert!(validate_display_name(&"x".repeat(64)).is_ok());
    assert_eq!(
        validate_display_name("   ").unwrap_err(),
        "Enter a display name between 1 and 64 characters."
    );
    assert_eq!(
        validate_display_name(&"x".repeat(65)).unwrap_err(),
        "Enter a display name between 1 and 64 characters."
    );
    assert_eq!(
        validate_display_name("bad\u{7}name").unwrap_err(),
        "Display names cannot contain control characters."
    );
}

#[test]
fn renaming_rewrites_cached_authors_only_for_that_member() {
    let origin = Origin::parse("https://voice.example").unwrap();
    let mut shell = server(&Options {
        origin: origin.clone(),
    });
    let text = |id: i64, author: &str, name: &str| {
        VisibleMessage::from(TextMessage {
            id,
            channel_id: "general".into(),
            author_id: author.into(),
            author_name: name.into(),
            body: "hi".into(),
            sent_at_unix_ms: Some(1_700_000_000_000),
            edited_at_unix_ms: None,
            expires_in_ms: None,
            reply_to: None,
            mentions: Vec::new(),
            attachments: Vec::new(),
            preview: None,
        })
    };
    shell.chat.conversation = Some(Conversation {
        channel_id: "general".into(),
        messages: BTreeMap::from([(1, text(1, "me", "Me")), (2, text(2, "bob", "Bob"))]),
        oldest: Some(1),
        has_more: false,
        awaiting: None,
        loaded: true,
        timeline: 1,
        ..Conversation::default()
    });
    let mut direct_chat = DirectChat::new("c-bob".into());
    direct_chat.messages.insert(
        1,
        DirectVisible::from(message(1, "c-bob", "me", "Me", "dm", 1_700_000_000_000)),
    );
    direct_chat.messages.insert(
        2,
        DirectVisible::from(message(
            2,
            "c-bob",
            "bob",
            "Bob",
            "reply",
            1_700_000_001_000,
        )),
    );
    shell.chat.direct.open = Some(direct_chat);
    shell.chat.direct.conversations = vec![conversation(
        "c-bob",
        member("bob", "Bob"),
        true,
        Some(message(2, "c-bob", "me", "Me", "last", 1_700_000_002_000)),
    )];
    shell.chat.voice_presence = Some(HashMap::from([(
        "voice".to_owned(),
        vec![
            VoiceParticipant {
                member_id: "me".into(),
                display_name: "Me".into(),
                muted: false,
                speaking: false,
                sharing_screen: false,
                camera: false,
            },
            VoiceParticipant {
                member_id: "bob".into(),
                display_name: "Bob".into(),
                muted: false,
                speaking: false,
                sharing_screen: false,
                camera: false,
            },
        ],
    )]));

    rename_member_in_server(&mut shell, "me", "New Me");

    let conversation = shell.chat.conversation.as_ref().unwrap();
    assert_eq!(conversation.messages[&1].message.author_name, "New Me");
    assert_eq!(conversation.messages[&2].message.author_name, "Bob");
    let open = shell.chat.direct.open.as_ref().unwrap();
    assert_eq!(open.messages[&1].message.author_name, "New Me");
    assert_eq!(open.messages[&2].message.author_name, "Bob");
    let last = shell.chat.direct.conversations[0]
        .last_message
        .as_ref()
        .unwrap();
    assert_eq!(last.author_name, "New Me");
    let participants = shell
        .chat
        .voice_presence
        .as_ref()
        .unwrap()
        .get("voice")
        .unwrap();
    assert_eq!(participants[0].display_name, "New Me");
    assert_eq!(participants[1].display_name, "Bob");
}

#[gpui::test]
fn display_name_reply_updates_state_and_errors_keep_input(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.display_name_origin = Some(origin.clone());
        state.display_name_input.update(cx, |input, cx| {
            input.set_content("My New Name".into(), "Display name".into(), cx)
        });
        state.submit_display_name(cx);
        assert_eq!(state.display_name_error, None);
    });
    match receiver.try_recv() {
        Ok(Command::ChangeDisplayName(command_origin, name)) => {
            assert!(command_origin == origin);
            assert_eq!(name, "My New Name");
        }
        _ => panic!("expected change display name command"),
    }

    // A conflict arrives: error is inline and the entered text stays.
    state.update(cx, |state, cx| {
        state.apply(
            Reply::DisplayNameChangeFailed {
                origin: origin.clone(),
                error: ApiError::NameTaken,
            },
            cx,
        );
        assert_eq!(
            state.display_name_error.as_deref(),
            Some(ApiError::NameTaken.message())
        );
        assert_eq!(state.display_name_input.read(cx).value(), "My New Name");
    });

    // Invalid local input never sends a command.
    state.update(cx, |state, cx| {
        state.display_name_input.update(cx, |input, cx| {
            input.set_content("  ".into(), "Display name".into(), cx)
        });
        state.submit_display_name(cx);
        assert_eq!(
            state.display_name_error.as_deref(),
            Some("Enter a display name between 1 and 64 characters.")
        );
    });
    assert!(receiver.try_recv().is_err());

    // Success updates membership, roster, cached authors, and the field.
    let updated = member("me", "My New Name");
    state.update(cx, |state, cx| {
        state.display_name_input.update(cx, |input, cx| {
            input.set_content("My New Name".into(), "Display name".into(), cx)
        });
        let shell = &mut state.servers[0];
        shell.chat.voice_presence = Some(HashMap::from([(
            "voice".to_owned(),
            vec![VoiceParticipant {
                member_id: "me".into(),
                display_name: "Me".into(),
                muted: false,
                speaking: false,
                sharing_screen: false,
                camera: false,
            }],
        )]));
        let home = Home {
            server_name: "Server".into(),
            membership: updated.clone(),
            members: vec![updated.clone(), member("bob", "Bob")],
            channels: Vec::new(),
            server_icon: None,
            theme: None,
            upload_max_bytes: 100 * 1024 * 1024,
            message_max_bytes: 4096,
            emotes: Vec::new(),
            channel_summaries: Vec::new(),
        };
        state.apply(
            Reply::DisplayNameChanged {
                origin: origin.clone(),
                server: ReadyServer {
                    home,
                    version: None,
                    generation: 7,
                },
            },
            cx,
        );
        assert_eq!(state.display_name_error, None);
        assert_eq!(state.display_name_input.read(cx).value(), "My New Name");
        assert_eq!(
            state.servers[0].membership.as_ref().unwrap().display_name,
            "My New Name"
        );
        assert_eq!(state.servers[0].members[0].display_name, "My New Name");
        let participant = &state.servers[0]
            .chat
            .voice_presence
            .as_ref()
            .unwrap()
            .get("voice")
            .unwrap()[0];
        assert_eq!(participant.display_name, "My New Name");
    });
}

#[gpui::test]
fn display_name_change_is_scoped_to_its_server(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        let origin0 = state.servers[0].origin.clone();
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                VisibleMessage::from(TextMessage {
                    id: 1,
                    channel_id: "general".into(),
                    author_id: "me".into(),
                    author_name: "Me".into(),
                    body: "target server".into(),
                    sent_at_unix_ms: Some(1_700_000_000_000),
                    edited_at_unix_ms: None,
                    expires_in_ms: None,
                    reply_to: None,
                    mentions: Vec::new(),
                    attachments: Vec::new(),
                    preview: None,
                }),
            )]),
            oldest: Some(1),
            has_more: false,
            awaiting: None,
            loaded: true,
            timeline: 1,
            ..Conversation::default()
        });
        let mut other = server(&Options {
            origin: Origin::parse("https://other.example").unwrap(),
        });
        other.chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(
                1,
                VisibleMessage::from(TextMessage {
                    id: 1,
                    channel_id: "general".into(),
                    author_id: "me".into(),
                    author_name: "Me".into(),
                    body: "other server".into(),
                    sent_at_unix_ms: Some(1_700_000_000_000),
                    edited_at_unix_ms: None,
                    expires_in_ms: None,
                    reply_to: None,
                    mentions: Vec::new(),
                    attachments: Vec::new(),
                    preview: None,
                }),
            )]),
            oldest: Some(1),
            has_more: false,
            awaiting: None,
            loaded: true,
            timeline: 1,
            ..Conversation::default()
        });
        state.servers.push(other);
        state.selected = Some(0);
        state.display_name_origin = Some(origin0.clone());
        state.display_name_input.update(cx, |input, cx| {
            input.set_content("Me".into(), "Display name".into(), cx)
        });
        let new_name = member("me", "New Me");
        let home = Home {
            server_name: "Server".into(),
            membership: new_name.clone(),
            members: vec![new_name.clone(), member("bob", "Bob")],
            channels: Vec::new(),
            server_icon: None,
            theme: None,
            upload_max_bytes: 100 * 1024 * 1024,
            message_max_bytes: 4096,
            emotes: Vec::new(),
            channel_summaries: Vec::new(),
        };
        state.apply(
            Reply::DisplayNameChanged {
                origin: origin0.clone(),
                server: ReadyServer {
                    home,
                    version: None,
                    generation: 8,
                },
            },
            cx,
        );
        assert_eq!(state.servers[0].members[0].display_name, "New Me");
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .messages[&1]
                .message
                .author_name,
            "New Me"
        );
        assert_eq!(state.display_name_input.read(cx).value(), "New Me");
        assert_eq!(
            state.servers[1]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .messages[&1]
                .message
                .author_name,
            "Me"
        );
        assert_eq!(
            state.servers[1].membership.as_ref().unwrap().display_name,
            "Me"
        );
        assert!(state.display_name_error.is_none());
        state.apply(
            Reply::DisplayNameChangeFailed {
                origin: state.servers[1].origin.clone(),
                error: ApiError::NameTaken,
            },
            cx,
        );
        assert!(state.display_name_error.is_none());
    });
}

#[gpui::test]
fn online_presence_updates_and_clears_on_disconnect(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::OnlinePresence {
                members: vec!["bob".into(), "carol".into()],
            },
            cx,
        );
        let online = state.servers[0].chat.online_members.as_ref().unwrap();
        assert!(online.contains("bob"));
        assert!(online.contains("carol"));
        assert!(!online.contains("me"));

        state.apply_text_update(0, text::Update::Disconnected("Offline".into()), cx);
        assert!(state.servers[0].chat.online_members.is_none());

        state.apply_text_event(
            0,
            TextEvent::OnlinePresence {
                members: vec!["me".into()],
            },
            cx,
        );
        let online = state.servers[0].chat.online_members.as_ref().unwrap();
        assert!(online.contains("me"));
        assert!(!online.contains("bob"));

        state.apply_text_update(
            0,
            text::Update::Connected {
                epoch: 9,
                channels: Vec::new(),
            },
            cx,
        );
        assert!(state.servers[0].chat.online_members.is_none());
    });
}
