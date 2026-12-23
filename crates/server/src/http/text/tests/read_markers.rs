use super::*;

#[tokio::test]
async fn read_markers_sync_same_membership_sessions_and_isolate_other_members() {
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
    let app = axum::Router::new()
        .route("/v1/text", axum::routing::get(upgrade))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let (a, a_token) = member_with_token(&state, "marka").await;
    let (b, b_token) = member_with_token(&state, "markb").await;
    let channel = state
        .store
        .create_channel(&tag("mark"), ChannelKind::Text)
        .await
        .unwrap();
    let message = state
        .store
        .send_text(
            b,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "hello a".into(),
            None,
            &[a.to_string()],
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("message");

    let mut a_one = ws_connect(addr, &a_token).await;
    let mut a_two = ws_connect(addr, &a_token).await;
    let mut b_socket = ws_connect(addr, &b_token).await;
    wait_ws_event(&mut a_one, |event| {
        matches!(event, TextEvent::ChannelSummaries { .. })
    })
    .await;
    wait_ws_event(&mut a_two, |event| {
        matches!(event, TextEvent::ChannelSummaries { .. })
    })
    .await;
    wait_ws_event(&mut b_socket, |event| {
        matches!(event, TextEvent::ChannelSummaries { .. })
    })
    .await;

    send_ws(
        &mut a_one,
        &TextRequest::MarkRead {
            channel_id: channel.id.clone(),
            message_id: Some(message.id),
        },
    )
    .await;
    let expected = |event: &TextEvent| {
        matches!(
            event,
            TextEvent::ChannelSummaryUpdated { summary }
                if summary.channel_id == channel.id
                    && summary.last_read_message_id == Some(message.id)
                    && summary.unread_count == 0
                    && summary.mention_count == 0
        )
    };
    wait_ws_event(&mut a_one, expected).await;
    wait_ws_event(&mut a_two, expected).await;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    loop {
        match tokio::time::timeout_at(deadline, next_ws_event(&mut b_socket)).await {
            Ok(event) => assert!(
                !matches!(
                    event,
                    TextEvent::ChannelSummaryUpdated { .. }
                        | TextEvent::DirectConversationUpdated { .. }
                ),
                "other members must not receive private read markers"
            ),
            Err(_) => break,
        }
    }
    let b_summary = state
        .store
        .channel_summaries(b, None)
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .find(|summary| summary.channel_id == channel.id)
        .unwrap();
    assert_eq!(b_summary.last_read_message_id, None);

    send_ws(
        &mut a_one,
        &TextRequest::MarkUnread {
            channel_id: channel.id.clone(),
            message_id: message.id,
        },
    )
    .await;
    let expected_unread = |event: &TextEvent| {
        matches!(
            event,
            TextEvent::ChannelSummaryUpdated { summary }
                if summary.channel_id == channel.id
                    && summary.last_read_message_id == None
                    && summary.unread_count == 1
                    && summary.mention_count == 1
        )
    };
    wait_ws_event(&mut a_one, expected_unread).await;
    wait_ws_event(&mut a_two, expected_unread).await;

    let conversation = state
        .store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let direct = state
        .store
        .send_direct(
            b,
            &conversation.id,
            &Uuid::new_v4().to_string(),
            "hello dm".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("direct message");
    send_ws(
        &mut a_one,
        &TextRequest::DirectMarkRead {
            conversation_id: conversation.id.clone(),
            message_id: Some(direct.id),
        },
    )
    .await;
    let expected_direct = |event: &TextEvent| {
        matches!(
            event,
            TextEvent::DirectConversationUpdated { conversation: updated }
                if updated.id == conversation.id
                    && updated.last_read_message_id == Some(direct.id)
                    && updated.unread_count == 0
        )
    };
    wait_ws_event(&mut a_one, expected_direct).await;
    wait_ws_event(&mut a_two, expected_direct).await;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    loop {
        match tokio::time::timeout_at(deadline, next_ws_event(&mut b_socket)).await {
            Ok(event) => assert!(
                !matches!(event, TextEvent::DirectConversationUpdated { .. }),
                "the other direct participant must not receive this marker"
            ),
            Err(_) => break,
        }
    }
    let b_conversation = state
        .store
        .direct_conversation(b, &conversation.id, None)
        .await
        .unwrap();
    assert_eq!(b_conversation.last_read_message_id, None);

    send_ws(
        &mut a_one,
        &TextRequest::DirectMarkUnread {
            conversation_id: conversation.id.clone(),
            message_id: direct.id,
        },
    )
    .await;
    let expected_direct_unread = |event: &TextEvent| {
        matches!(
            event,
            TextEvent::DirectConversationUpdated { conversation: updated }
                if updated.id == conversation.id
                    && updated.last_read_message_id == None
                    && updated.unread_count == 1
        )
    };
    wait_ws_event(&mut a_one, expected_direct_unread).await;
    wait_ws_event(&mut a_two, expected_direct_unread).await;

    drop(a_one);
    drop(a_two);
    drop(b_socket);
    server.abort();
}
