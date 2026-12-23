use super::*;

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
        state.quick_switcher.open = true;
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
        assert!(!state.quick_switcher.open);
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
