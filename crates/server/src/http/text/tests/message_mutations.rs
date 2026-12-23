use super::*;

async fn next_mutation(socket: &mut TestSocket, channel: &str, direct: &str) -> TextEvent {
    wait_ws_event(socket, |event| match event {
        TextEvent::Message { message } | TextEvent::MessageEdited { message } => {
            message.channel_id == channel
        }
        TextEvent::MessageDeleted { channel_id, .. } => channel_id == channel,
        TextEvent::ChannelSummaryUpdated { summary } => summary.channel_id == channel,
        TextEvent::DirectMessageEdited { message } => message.conversation_id == direct,
        TextEvent::DirectMessageDeleted {
            conversation_id, ..
        } => conversation_id == direct,
        TextEvent::EditAccepted { .. }
        | TextEvent::DeleteAccepted { .. }
        | TextEvent::DirectEditAccepted { .. }
        | TextEvent::DirectDeleteAccepted { .. }
        | TextEvent::MutationRejected { .. }
        | TextEvent::MembershipRemoved => true,
        _ => false,
    })
    .await
}

#[tokio::test]
async fn message_mutations_route_to_selected_channels_and_direct_participants() {
    use crate::store::Store;
    use voice_protocol::ChannelKind;

    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let store = Store::connect(&url).await.expect("test database");
    let state = preview_state(store, PreviewConfig::network(false));
    let (a, a_token) = member_with_token(&state, "mutationa").await;
    let (b, b_token) = member_with_token(&state, "mutationb").await;
    let (c, c_token) = member_with_token(&state, "mutationc").await;
    let channel = state
        .store
        .create_channel(&tag("mutation"), ChannelKind::Text)
        .await
        .unwrap()
        .id;
    let direct = state
        .store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap()
        .id;
    let initial = state
        .store
        .send_text(
            a,
            &channel,
            &Uuid::new_v4().to_string(),
            "Initial".into(),
            None,
            &[b.to_string()],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let first_dm = state
        .store
        .send_direct(
            a,
            &direct,
            &Uuid::new_v4().to_string(),
            "First DM".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let dm = state
        .store
        .send_direct(
            a,
            &direct,
            &Uuid::new_v4().to_string(),
            "Original DM".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();

    let listener = state.store.listen_text().await.unwrap();
    let forwarding = tokio::spawn(forward_live(Arc::clone(&state), listener));
    let app = axum::Router::new()
        .route("/v1/text", axum::routing::get(upgrade))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut author = ws_connect(addr, &a_token).await;
    let mut notified = ws_connect(addr, &b_token).await;
    let mut selected = ws_connect(addr, &c_token).await;
    let mut outsider = ws_connect(addr, &c_token).await;
    for socket in [&mut author, &mut notified, &mut selected, &mut outsider] {
        wait_ws_event(socket, |event| {
            matches!(event, TextEvent::VoicePresence { .. })
        })
        .await;
    }
    send_ws(
        &mut selected,
        &TextRequest::Read {
            channel_id: channel.clone(),
            before: None,
        },
    )
    .await;
    wait_ws_event(&mut selected, |event| {
        matches!(event, TextEvent::History { .. })
    })
    .await;

    send_ws(
        &mut author,
        &TextRequest::Edit {
            channel_id: channel.clone(),
            message_id: initial.id,
            request_id: "same-mentions".into(),
            body: "Body only".into(),
            mentions: vec![b.to_string()],
        },
    )
    .await;
    assert!(
        matches!(next_mutation(&mut author, &channel, &direct).await,
        TextEvent::EditAccepted { request_id, message } if request_id == "same-mentions" && message.edited_at_unix_ms.is_some())
    );
    assert!(
        matches!(next_mutation(&mut selected, &channel, &direct).await,
        TextEvent::MessageEdited { message } if message.body == "Body only")
    );
    assert!(
        tokio::time::timeout(
            Duration::from_millis(100),
            next_mutation(&mut notified, &channel, &direct)
        )
        .await
        .is_err()
    );

    send_ws(
        &mut author,
        &TextRequest::Edit {
            channel_id: channel.clone(),
            message_id: initial.id,
            request_id: "remove-mention".into(),
            body: "Removed mention".into(),
            mentions: vec![],
        },
    )
    .await;
    assert!(
        matches!(next_mutation(&mut author, &channel, &direct).await,
        TextEvent::EditAccepted { request_id, .. } if request_id == "remove-mention")
    );
    assert!(
        matches!(next_mutation(&mut selected, &channel, &direct).await,
        TextEvent::MessageEdited { message } if message.id == initial.id && message.mentions.is_empty())
    );
    assert!(
        matches!(next_mutation(&mut notified, &channel, &direct).await,
        TextEvent::ChannelSummaryUpdated { summary } if summary.channel_id == channel
            && summary.latest_message_id == Some(initial.id) && summary.latest_mention_id.is_none())
    );
    assert!(
        tokio::time::timeout(
            Duration::from_millis(100),
            next_mutation(&mut outsider, &channel, &direct)
        )
        .await
        .is_err()
    );

    send_ws(
        &mut author,
        &TextRequest::Edit {
            channel_id: channel.clone(),
            message_id: initial.id,
            request_id: "add-mention".into(),
            body: "Added mention".into(),
            mentions: vec![b.to_string()],
        },
    )
    .await;
    assert!(
        matches!(next_mutation(&mut author, &channel, &direct).await,
        TextEvent::EditAccepted { request_id, .. } if request_id == "add-mention")
    );
    assert!(
        matches!(next_mutation(&mut selected, &channel, &direct).await,
        TextEvent::MessageEdited { message } if message.id == initial.id && message.mentions == [b.to_string()])
    );
    assert!(
        matches!(next_mutation(&mut notified, &channel, &direct).await,
        TextEvent::ChannelSummaryUpdated { summary } if summary.channel_id == channel
            && summary.latest_mention_id == Some(initial.id))
    );

    send_ws(
        &mut author,
        &TextRequest::Delete {
            channel_id: channel.clone(),
            message_id: initial.id,
            request_id: "delete-channel".into(),
        },
    )
    .await;
    assert!(
        matches!(next_mutation(&mut author, &channel, &direct).await,
        TextEvent::DeleteAccepted { request_id, .. } if request_id == "delete-channel")
    );
    assert!(
        matches!(next_mutation(&mut selected, &channel, &direct).await,
        TextEvent::MessageDeleted { message_id, .. } if message_id == initial.id)
    );
    for socket in [&mut notified, &mut outsider] {
        assert!(matches!(next_mutation(socket, &channel, &direct).await,
            TextEvent::ChannelSummaryUpdated { summary } if summary.channel_id == channel
                && summary.latest_message_id.is_none() && summary.latest_mention_id.is_none()));
    }

    send_ws(
        &mut outsider,
        &TextRequest::DirectEdit {
            conversation_id: direct.clone(),
            message_id: dm.id,
            request_id: "outside".into(),
            body: "Unauthorized".into(),
        },
    )
    .await;
    assert!(
        matches!(next_mutation(&mut outsider, &channel, &direct).await,
        TextEvent::MutationRejected { request_id, .. } if request_id == "outside")
    );
    send_ws(
        &mut author,
        &TextRequest::DirectEdit {
            conversation_id: direct.clone(),
            message_id: dm.id,
            request_id: "edit-dm".into(),
            body: "Edited DM".into(),
        },
    )
    .await;
    assert!(
        matches!(next_mutation(&mut author, &channel, &direct).await,
        TextEvent::DirectEditAccepted { request_id, message } if request_id == "edit-dm" && message.body == "Edited DM")
    );
    for socket in [&mut author, &mut notified] {
        assert!(matches!(next_mutation(socket, &channel, &direct).await,
            TextEvent::DirectMessageEdited { message } if message.id == dm.id && message.body == "Edited DM"));
    }
    send_ws(
        &mut author,
        &TextRequest::DirectDelete {
            conversation_id: direct.clone(),
            message_id: dm.id,
            request_id: "delete-dm".into(),
        },
    )
    .await;
    assert!(
        matches!(next_mutation(&mut author, &channel, &direct).await,
        TextEvent::DirectDeleteAccepted { request_id, .. } if request_id == "delete-dm")
    );
    for socket in [&mut author, &mut notified] {
        assert!(matches!(next_mutation(socket, &channel, &direct).await,
            TextEvent::DirectMessageDeleted { message_id, last_message: Some(message), .. }
                if message_id == dm.id && message.id == first_dm.id));
    }
    assert!(
        tokio::time::timeout(
            Duration::from_millis(100),
            next_mutation(&mut outsider, &channel, &direct)
        )
        .await
        .is_err()
    );

    let next = state
        .store
        .send_text(
            a,
            &channel,
            &Uuid::new_v4().to_string(),
            "Before removal".into(),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    wait_ws_event(&mut selected, |event| {
        matches!(event,
        TextEvent::Message { message } if message.id == next.id)
    })
    .await;
    state.store.remove_member(c).await.unwrap();
    state
        .store
        .edit_text(a, &channel, next.id, "After removal".into(), &[], None)
        .await
        .unwrap();
    assert!(matches!(
        next_mutation(&mut selected, &channel, &direct).await,
        TextEvent::MembershipRemoved
    ));
    forwarding.abort();
    server.abort();
}

#[tokio::test]
async fn mutation_event_refreshes_unselected_summary_counts_for_older_changes() {
    use voice_protocol::ChannelKind;
    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let Ok(store) = crate::store::Store::connect(&url).await else {
        return;
    };
    let state = Arc::new(AppState {
        store,
        server_name: "test".to_owned(),
        text: TextState::new(None, broadcast::channel(64).0),
        voice: None,
        attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
        previews: crate::previews::PreviewConfig::network(false),
        hash_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        dummy_hash: crate::http::hash_password("voice-dummy-password-for-timing")
            .map(|_| String::new())
            .unwrap_or_default(),
    });
    let author = member(&state, "muta").await;
    let reader = member(&state, "mutb").await;
    let channel = state
        .store
        .create_channel(&tag("mut"), ChannelKind::Text)
        .await
        .unwrap();
    let channel_id = Uuid::parse_str(&channel.id).unwrap();
    let first = state
        .store
        .send_text(
            author,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "older".into(),
            None,
            &[reader.to_string()],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    state
        .store
        .send_text(
            author,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "newer".into(),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    state
        .store
        .delete_text(author, &channel.id, first.id, None)
        .await
        .unwrap();
    let event = mutation_event(
        &state,
        reader,
        None,
        LiveEvent::ChannelMutation {
            channel_id,
            message_id: first.id,
            deleted_author: Some(author),
            mentions_changed: Arc::from([]),
        },
    )
    .await
    .ok()
    .expect("mutation event")
    .expect("summary update");
    match event {
        TextEvent::ChannelSummaryUpdated { summary } => {
            assert_eq!(summary.channel_id, channel.id);
            assert_eq!(summary.unread_count, 1);
            assert_eq!(summary.mention_count, 0);
        }
        other => panic!("expected summary update, got {other:?}"),
    }
    let renamed = mutation_event(
        &state,
        reader,
        None,
        LiveEvent::ChannelMutation {
            channel_id,
            message_id: first.id,
            deleted_author: None,
            mentions_changed: Arc::from([reader]),
        },
    )
    .await
    .ok()
    .expect("mention mutation event");
    assert!(matches!(
        renamed,
        Some(TextEvent::ChannelSummaryUpdated { .. })
    ));
}
