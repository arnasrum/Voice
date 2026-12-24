use super::*;

#[gpui::test]
fn channel_markers_track_selected_reads_activity_persistence_and_origins(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![
            text_channel("general", "General", false),
            text_channel("random", "Random", false),
            text_channel("old", "Old", true),
        ];
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaries {
                channels: vec![
                    ChannelSummary {
                        channel_id: "general".into(),
                        latest_message_id: Some(10),
                        latest_mention_id: Some(10),
                        last_read_message_id: None,
                        unread_count: 2,
                        mention_count: 1,
                    },
                    ChannelSummary {
                        channel_id: "random".into(),
                        latest_message_id: Some(4),
                        latest_mention_id: None,
                        last_read_message_id: None,
                        unread_count: 1,
                        mention_count: 0,
                    },
                    ChannelSummary {
                        channel_id: "old".into(),
                        latest_message_id: Some(7),
                        latest_mention_id: Some(7),
                        last_read_message_id: None,
                        unread_count: 1,
                        mention_count: 1,
                    },
                ],
            },
            cx,
        );
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Mention)
        );
        assert_eq!(
            state.channel_marker(0, "random"),
            Some(ChannelMarker::Unread)
        );
        assert_eq!(state.channel_marker(0, "old"), Some(ChannelMarker::Mention));
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaryUpdated {
                summary: ChannelSummary {
                    channel_id: "old".into(),
                    latest_message_id: Some(6),
                    latest_mention_id: None,
                    last_read_message_id: None,
                    unread_count: 1,
                    mention_count: 0,
                },
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "old"), Some(ChannelMarker::Unread));
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaryUpdated {
                summary: ChannelSummary {
                    channel_id: "old".into(),
                    latest_message_id: None,
                    latest_mention_id: None,
                    last_read_message_id: None,
                    unread_count: 0,
                    mention_count: 0,
                },
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "old"), None);
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Mention)
        );

        state.select_channel("general".into(), cx);
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "general".into(),
                before: None,
                messages: vec![
                    channel_message(10, "general", "bob", "Bob", "latest", None).message,
                ],
                has_more: false,
            },
            cx,
        );
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Mention)
        );
        assert_eq!(
            state.channel_marker(0, "random"),
            Some(ChannelMarker::Unread)
        );
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaryUpdated {
                summary: ChannelSummary {
                    channel_id: "general".into(),
                    latest_message_id: Some(10),
                    latest_mention_id: Some(10),
                    last_read_message_id: Some(10),
                    unread_count: 0,
                    mention_count: 0,
                },
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "general"), None);

        state.apply_text_event(
            0,
            TextEvent::Accepted {
                send_id: "own".into(),
                message: Some(TextMessage {
                    id: 11,
                    channel_id: "general".into(),
                    author_id: "me".into(),
                    author_name: "Me".into(),
                    body: "mine".into(),
                    sent_at_unix_ms: Some(1_700_000_000_011),
                    edited_at_unix_ms: None,
                    expires_in_ms: None,
                    reply_to: None,
                    mentions: Vec::new(),
                    attachments: Vec::new(),
                    preview: None,
                }),
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "general"), None);

        state.select_channel("random".into(), cx);
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "random".into(),
                before: None,
                messages: vec![
                    channel_message(4, "random", "bob", "Bob", "earlier", None).message,
                ],
                has_more: false,
            },
            cx,
        );
        assert_eq!(
            state.channel_marker(0, "random"),
            Some(ChannelMarker::Unread)
        );
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaryUpdated {
                summary: ChannelSummary {
                    channel_id: "random".into(),
                    latest_message_id: Some(4),
                    latest_mention_id: None,
                    last_read_message_id: Some(4),
                    unread_count: 0,
                    mention_count: 0,
                },
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "random"), None);
        state.apply_text_event(
            0,
            TextEvent::Message {
                message: TextMessage {
                    id: 5,
                    channel_id: "random".into(),
                    author_id: "bob".into(),
                    author_name: "Bob".into(),
                    body: "live".into(),
                    sent_at_unix_ms: Some(1_700_000_000_005),
                    edited_at_unix_ms: None,
                    expires_in_ms: None,
                    reply_to: None,
                    mentions: Vec::new(),
                    attachments: Vec::new(),
                    preview: None,
                },
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "random"), None);

        state.apply_text_event(
            0,
            TextEvent::ChannelActivity {
                channel_id: "general".into(),
                message_id: 12,
                mentions_caller: false,
                unread_count: 1,
                mention_count: 0,
                author_id: "bob".into(),
                author_name: "Bob".into(),
                body: "hello".into(),
            },
            cx,
        );
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Unread)
        );
        state.apply_text_event(
            0,
            TextEvent::ChannelActivity {
                channel_id: "general".into(),
                message_id: 13,
                mentions_caller: true,
                unread_count: 2,
                mention_count: 1,
                author_id: "bob".into(),
                author_name: "Bob".into(),
                body: "hey me".into(),
            },
            cx,
        );
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Mention)
        );
        state.apply_text_event(
            0,
            TextEvent::ChannelActivity {
                channel_id: "general".into(),
                message_id: 14,
                mentions_caller: false,
                unread_count: 3,
                mention_count: 1,
                author_id: "bob".into(),
                author_name: "Bob".into(),
                body: "more".into(),
            },
            cx,
        );
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Mention)
        );

        state.select_channel("general".into(), cx);
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "general".into(),
                before: None,
                messages: vec![
                    channel_message(14, "general", "bob", "Bob", "newer", None).message,
                ],
                has_more: false,
            },
            cx,
        );
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Mention)
        );
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaryUpdated {
                summary: ChannelSummary {
                    channel_id: "general".into(),
                    latest_message_id: Some(14),
                    latest_mention_id: Some(14),
                    last_read_message_id: Some(14),
                    unread_count: 0,
                    mention_count: 0,
                },
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "general"), None);

        state.select_channel("old".into(), cx);
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "old".into(),
                before: None,
                messages: vec![
                    channel_message(7, "old", "bob", "Bob", "archived", None).message,
                ],
                has_more: false,
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "old"), None);
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaryUpdated {
                summary: ChannelSummary {
                    channel_id: "old".into(),
                    latest_message_id: Some(7),
                    latest_mention_id: None,
                    last_read_message_id: Some(7),
                    unread_count: 0,
                    mention_count: 0,
                },
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "old"), None);

        let origin_b = Origin::parse("https://other.example").unwrap();
        let mut second = server(&Options { origin: origin_b });
        second.channels = vec![text_channel("general", "General", false)];
        second.chat.connection = Conn::Online(8);
        second.chat.channel_summaries = HashMap::from([(
            "general".into(),
            ChannelSummary {
                channel_id: "general".into(),
                latest_message_id: Some(3),
                latest_mention_id: Some(3),
                last_read_message_id: None,
                unread_count: 1,
                mention_count: 1,
            },
        )]);
        state.servers.push(second);
        assert_eq!(
            state.channel_marker(1, "general"),
            Some(ChannelMarker::Mention)
        );
    });

    assert!(
        load_channel_reads(dir.path()).is_empty(),
        "server markers are not persisted back to legacy local files"
    );

    let (reloaded, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    reloaded.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaries {
                channels: vec![
                    ChannelSummary {
                        channel_id: "general".into(),
                        latest_message_id: Some(14),
                        latest_mention_id: Some(13),
                        last_read_message_id: Some(14),
                        unread_count: 0,
                        mention_count: 0,
                    },
                    ChannelSummary {
                        channel_id: "random".into(),
                        latest_message_id: Some(5),
                        latest_mention_id: None,
                        last_read_message_id: Some(5),
                        unread_count: 0,
                        mention_count: 0,
                    },
                ],
            },
            cx,
        );
        assert_eq!(state.channel_marker(0, "general"), None);
        assert_eq!(state.channel_marker(0, "random"), None);
    });
}

#[gpui::test]
fn legacy_read_files_migrate_once_without_becoming_source_of_truth(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let origin = Origin::parse("https://dm.example").unwrap();
    let channel_legacy = HashMap::from([
        (ShellState::channel_read_key(&origin, "general"), 10),
        (ShellState::channel_read_key(&origin, "random"), 5),
    ]);
    std::fs::write(
        dir.path().join("channel-reads.json"),
        serde_json::to_vec(&channel_legacy).unwrap(),
    )
    .unwrap();
    let dm_legacy = HashMap::from([
        (ShellState::dm_read_key(&origin, "c-bob"), 1_700_000_009_000),
        (
            ShellState::dm_read_key(&origin, "c-carol"),
            1_700_000_008_000,
        ),
        (
            ShellState::dm_read_key(&origin, "c-dave"),
            1_700_000_005_000,
        ),
    ]);
    std::fs::write(
        dir.path().join("dm-reads.json"),
        serde_json::to_vec(&dm_legacy).unwrap(),
    )
    .unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), dm_legacy.clone());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![
            text_channel("general", "General", false),
            text_channel("random", "Random", false),
        ];
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaries {
                channels: vec![
                    ChannelSummary {
                        channel_id: "general".into(),
                        latest_message_id: Some(12),
                        latest_mention_id: None,
                        last_read_message_id: None,
                        unread_count: 2,
                        mention_count: 0,
                    },
                    ChannelSummary {
                        channel_id: "random".into(),
                        latest_message_id: Some(5),
                        latest_mention_id: None,
                        last_read_message_id: Some(5),
                        unread_count: 0,
                        mention_count: 0,
                    },
                ],
            },
            cx,
        );
        let mut bob = conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            Some(message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000)),
        );
        bob.unread_count = 1;
        let mut carol = conversation(
            "c-carol",
            member("carol", "Carol"),
            true,
            Some(message(
                7,
                "c-carol",
                "carol",
                "Carol",
                "old",
                1_700_000_007_000,
            )),
        );
        carol.last_read_message_id = Some(3);
        carol.unread_count = 1;
        let mut dave = conversation(
            "c-dave",
            member("dave", "Dave"),
            true,
            Some(message(
                20,
                "c-dave",
                "dave",
                "Dave",
                "new",
                1_700_000_009_000,
            )),
        );
        dave.unread_count = 1;
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![bob, carol, dave],
            },
            cx,
        );
    });

    let mut channel_general = false;
    let mut channel_random = false;
    let mut dm_bob = false;
    let mut dm_carol = false;
    let mut dm_dave_read = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(_, _, text::Command::Request { request, .. }) = command {
            match request {
                TextRequest::MarkRead {
                    channel_id,
                    message_id: Some(10),
                } if channel_id == "general" => channel_general = true,
                TextRequest::MarkRead { channel_id, .. } if channel_id == "random" => {
                    channel_random = true
                }
                TextRequest::DirectMarkRead {
                    conversation_id,
                    message_id: Some(9),
                } if conversation_id == "c-bob" => dm_bob = true,
                TextRequest::DirectMarkRead {
                    conversation_id, ..
                } if conversation_id == "c-carol" => dm_carol = true,
                TextRequest::DirectRead {
                    conversation_id,
                    before: None,
                } if conversation_id == "c-dave" => dm_dave_read = true,
                _ => {}
            }
        }
    }
    assert!(
        channel_general,
        "legacy channel marker advances missing server marker"
    );
    assert!(
        !channel_random,
        "existing server marker wins over legacy file"
    );
    assert!(
        dm_bob,
        "legacy DM timestamp migrates to latest retained message"
    );
    assert!(!dm_carol, "existing server marker wins over legacy DM file");
    assert!(
        dm_dave_read,
        "older legacy DM timestamp locates its message in history"
    );

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-dave".into(),
                before: None,
                messages: vec![
                    message(14, "c-dave", "dave", "Dave", "before", 1_700_000_004_000),
                    message(15, "c-dave", "dave", "Dave", "read", 1_700_000_005_000),
                    message(20, "c-dave", "dave", "Dave", "unread", 1_700_000_009_000),
                ],
                has_more: false,
            },
            cx,
        );
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(_, _, text::Command::Request {
            request: TextRequest::DirectMarkRead {
                conversation_id,
                message_id: Some(15),
            },
            ..
        })) if conversation_id == "c-dave"
    ));

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaryUpdated {
                summary: ChannelSummary {
                    channel_id: "general".into(),
                    latest_message_id: Some(12),
                    latest_mention_id: None,
                    last_read_message_id: Some(10),
                    unread_count: 2,
                    mention_count: 0,
                },
            },
            cx,
        );
        let mut bob = conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            Some(message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000)),
        );
        bob.last_read_message_id = Some(9);
        let mut carol = conversation(
            "c-carol",
            member("carol", "Carol"),
            true,
            Some(message(
                7,
                "c-carol",
                "carol",
                "Carol",
                "old",
                1_700_000_007_000,
            )),
        );
        carol.last_read_message_id = Some(3);
        let mut dave = conversation(
            "c-dave",
            member("dave", "Dave"),
            true,
            Some(message(
                20,
                "c-dave",
                "dave",
                "Dave",
                "new",
                1_700_000_009_000,
            )),
        );
        dave.last_read_message_id = Some(15);
        dave.unread_count = 2;
        state.apply_text_event(
            0,
            TextEvent::DirectConversationUpdated { conversation: bob },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectConversationUpdated { conversation: dave },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![
                    conversation(
                        "c-bob",
                        member("bob", "Bob"),
                        true,
                        Some(message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000)),
                    ),
                    carol,
                    conversation(
                        "c-dave",
                        member("dave", "Dave"),
                        true,
                        Some(message(
                            20,
                            "c-dave",
                            "dave",
                            "Dave",
                            "new",
                            1_700_000_009_000,
                        )),
                    ),
                ],
            },
            cx,
        );
        assert!(state.legacy_channel_reads.is_empty());
        assert!(state.legacy_dm_reads.is_empty());
        assert!(state.read_migrations_sent.is_empty());
    });
    while let Ok(command) = receiver.try_recv() {
        assert!(
            !matches!(
                command,
                Command::Text(
                    _,
                    _,
                    text::Command::Request {
                        request: TextRequest::MarkRead { .. }
                            | TextRequest::DirectMarkRead { .. }
                            | TextRequest::DirectRead { .. },
                        ..
                    }
                )
            ),
            "settled legacy markers must not be migrated twice"
        );
    }
    assert!(
        load_channel_reads(dir.path()).is_empty(),
        "migrated channel markers must not remain in legacy files"
    );
    assert!(
        load_dm_reads(dir.path()).is_empty(),
        "migrated DM markers must not remain in legacy files"
    );
    assert!(!dir.path().join("channel-reads.json").exists());
    assert!(!dir.path().join("dm-reads.json").exists());
}

#[gpui::test]
fn selected_channel_views_send_read_markers_but_offline_views_do_not(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.select_channel("general".into(), cx);
    });
    while let Ok(command) = receiver.try_recv() {
        assert!(!matches!(
            command,
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request: TextRequest::MarkRead { .. },
                    ..
                }
            )
        ));
    }
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "general".into(),
                before: None,
                messages: vec![
                    channel_message(10, "general", "bob", "Bob", "seen", None).message,
                ],
                has_more: false,
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::Message {
                message: channel_message(11, "general", "bob", "Bob", "live", None).message,
            },
            cx,
        );
        state.servers[0].chat.connection = Conn::Offline("offline".into());
        state.advance_visit_read(0, VisitTarget::Channel("general"), Some(12));
        state.servers[0].chat.direct.open = Some(DirectChat::new("c-bob".into()));
        state.advance_visit_read(0, VisitTarget::Direct("c-bob"), Some(3));
    });
    let mut read_ids = Vec::new();
    let mut direct_read = false;
    while let Ok(command) = receiver.try_recv() {
        match command {
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request:
                        TextRequest::MarkRead {
                            channel_id,
                            message_id,
                        },
                    ..
                },
            ) if channel_id == "general" => read_ids.push(message_id),
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request: TextRequest::DirectMarkRead { .. },
                    ..
                },
            ) => direct_read = true,
            _ => {}
        }
    }
    assert_eq!(read_ids, vec![Some(10), Some(11)]);
    assert!(!direct_read, "offline DM views must not send markers");
}

#[gpui::test]
fn home_refresh_preserves_live_channel_summaries_while_online(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.apply_text_event(
            0,
            TextEvent::ChannelSummaryUpdated {
                summary: ChannelSummary {
                    channel_id: "general".into(),
                    latest_message_id: Some(12),
                    latest_mention_id: Some(12),
                    last_read_message_id: Some(10),
                    unread_count: 2,
                    mention_count: 1,
                },
            },
            cx,
        );
        let stale = Home {
            server_name: "Server".into(),
            membership: member("me", "Me"),
            members: vec![member("me", "Me")],
            channels: vec![text_channel("general", "General", false)],
            server_icon: None,
            theme: None,
            upload_max_bytes: 100 * 1024 * 1024,
            emotes: Vec::new(),
            channel_summaries: vec![ChannelSummary {
                channel_id: "general".into(),
                latest_message_id: Some(12),
                latest_mention_id: Some(12),
                last_read_message_id: Some(10),
                unread_count: 0,
                mention_count: 0,
            }],
        };
        state.apply(
            Reply::HomeLoaded {
                origin,
                result: Ok(ReadyServer {
                    home: stale,
                    version: None,
                    generation: 8,
                }),
            },
            cx,
        );
        let summary = state.servers[0]
            .chat
            .channel_summaries
            .get("general")
            .unwrap();
        assert_eq!(summary.unread_count, 2);
        assert_eq!(summary.mention_count, 1);
    });
}

#[gpui::test]
fn view_switches_clear_selection_reload_and_background_history_does_not_mark(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let origin_b = Origin::parse("https://other.example").unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin_a = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
    state.update(cx, |state, _cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            loaded: true,
            ..Conversation::default()
        });
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        let mut second = server(&Options {
            origin: origin_b.clone(),
        });
        second.chat.connection = Conn::Online(8);
        second.channels = vec![text_channel("general", "General", false)];
        second.chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            awaiting: Some(1),
            ..Conversation::default()
        });
        second.chat.expected.push_back(Expected::History(1));
        second.chat.channel_summaries = HashMap::from([(
            "general".into(),
            ChannelSummary {
                channel_id: "general".into(),
                latest_message_id: Some(10),
                latest_mention_id: Some(10),
                last_read_message_id: None,
                unread_count: 1,
                mention_count: 1,
            },
        )]);
        second.chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        state.servers.push(second);
    });
    state.update(cx, |state, cx| {
        state.apply_text_event(
            1,
            TextEvent::History {
                channel_id: "general".into(),
                before: None,
                messages: vec![
                    channel_message(10, "general", "bob", "Bob", "background", None).message,
                ],
                has_more: false,
            },
            cx,
        );
        assert_eq!(
            state.channel_marker(1, "general"),
            Some(ChannelMarker::Mention)
        );
    });
    let mut background_marked = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(origin, _, text::Command::Request { request, .. }) = command
            && origin == origin_b
            && matches!(request, TextRequest::MarkRead { .. })
        {
            background_marked = true;
        }
    }
    assert!(
        !background_marked,
        "background history must not advance a read marker"
    );

    state.update(cx, |state, cx| state.switch_server(1, cx));
    let mut cleared_a = false;
    let mut read_b = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(origin, _, text::Command::Request { request, .. }) = command {
            if origin == origin_a && matches!(request, TextRequest::ClearSelection) {
                cleared_a = true;
            }
            if origin == origin_b
                && matches!(request, TextRequest::Read { channel_id, .. } if channel_id == "general")
            {
                read_b = true;
            }
        }
    }
    assert!(cleared_a, "leaving server A should clear its selection");
    assert!(read_b, "returning to server B should load its channel");

    while receiver.try_recv().is_ok() {}
    state.update(cx, |state, cx| state.select_channel("general".into(), cx));
    let mut reread_b = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(origin, _, text::Command::Request { request, .. }) = command
            && origin == origin_b
            && matches!(request, TextRequest::Read { channel_id, .. } if channel_id == "general")
        {
            reread_b = true;
        }
    }
    assert!(
        reread_b,
        "re-clicking selected channel should reload history"
    );

    while receiver.try_recv().is_ok() {}
    state.update(cx, |state, cx| state.open_dm_view(cx));
    let mut cleared_for_dm_view = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(origin, _, text::Command::Request { request, .. }) = command
            && origin == origin_b
            && matches!(request, TextRequest::ClearSelection)
        {
            cleared_for_dm_view = true;
        }
    }
    assert!(cleared_for_dm_view);
    while receiver.try_recv().is_ok() {}
    state.update(cx, |state, cx| state.leave_dm_view(cx));
    let mut read_after_dm = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(origin, _, text::Command::Request { request, .. }) = command
            && origin == origin_b
            && matches!(request, TextRequest::Read { channel_id, .. } if channel_id == "general")
        {
            read_after_dm = true;
        }
    }
    assert!(read_after_dm, "leaving DM view should reload channel");

    while receiver.try_recv().is_ok() {}
    state.update(cx, |state, cx| {
        state.open_member_dm(1, "bob".into(), cx);
    });
    let mut cleared_for_dm = false;
    let mut read_dm = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(origin, _, text::Command::Request { request, .. }) = command {
            if origin == origin_b && matches!(request, TextRequest::ClearSelection) {
                cleared_for_dm = true;
            }
            if origin == origin_b
                && matches!(request, TextRequest::DirectRead { conversation_id, .. } if conversation_id == "c-bob")
            {
                read_dm = true;
            }
        }
    }
    assert!(cleared_for_dm);
    assert!(read_dm);
}

#[gpui::test]
fn in_flight_channel_history_does_not_mark_read_while_dm_open(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        state.select_channel("general".into(), cx);
        assert!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .is_some_and(|conversation| conversation.awaiting.is_some())
        );
        state.select_dm(0, "c-bob".into(), cx);
        assert!(state.servers[0].chat.direct.open.is_some());
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "general".into(),
                before: None,
                messages: vec![
                    channel_message(10, "general", "bob", "Bob", "late", None).message,
                ],
                has_more: false,
            },
            cx,
        );
    });
    let mut marked = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(changed, _, text::Command::Request { request, .. }) = command
            && changed == origin
            && matches!(request, TextRequest::MarkRead { .. })
        {
            marked = true;
        }
    }
    assert!(
        !marked,
        "late channel history must not mark read while a DM is open"
    );
}

#[gpui::test]
fn dm_list_view_without_open_dm_does_not_mark_channel_read(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            awaiting: Some(1),
            ..Conversation::default()
        });
        state.servers[0]
            .chat
            .expected
            .push_back(Expected::History(1));
        state.servers[0].chat.channel_summaries = HashMap::from([(
            "general".into(),
            ChannelSummary {
                channel_id: "general".into(),
                latest_message_id: Some(10),
                latest_mention_id: Some(10),
                last_read_message_id: None,
                unread_count: 1,
                mention_count: 1,
            },
        )]);
        state.open_dm_view(cx);
        assert!(state.dm_view);
        assert!(state.servers[0].chat.direct.open.is_none());
        state.apply_text_event(
            0,
            TextEvent::History {
                channel_id: "general".into(),
                before: None,
                messages: vec![
                    channel_message(10, "general", "bob", "Bob", "late", None).message,
                ],
                has_more: false,
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::ChannelActivity {
                channel_id: "general".into(),
                message_id: 11,
                mentions_caller: false,
                unread_count: 1,
                mention_count: 1,
                author_id: "bob".into(),
                author_name: "Bob".into(),
                body: "hello".into(),
            },
            cx,
        );
        assert_eq!(
            state.channel_marker(0, "general"),
            Some(ChannelMarker::Mention)
        );
    });
    let mut marked = false;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(changed, _, text::Command::Request { request, .. }) = command
            && changed == origin
            && matches!(request, TextRequest::MarkRead { .. })
        {
            marked = true;
        }
    }
    assert!(
        !marked,
        "a channel outside the active DM view must not mark read"
    );
}
