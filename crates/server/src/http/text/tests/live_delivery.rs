use super::*;

#[tokio::test]
async fn live_text_delivery_sends_selected_message_and_unselected_activity() {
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
    let updates = state.store.listen_text().await.expect("listen");
    let forwarding = tokio::spawn(forward_live(Arc::clone(&state), updates));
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

    let (a, a_token) = member_with_token(&state, "liva").await;
    let (b, b_token) = member_with_token(&state, "livb").await;
    let channel = state
        .store
        .create_channel(&tag("livea"), ChannelKind::Text)
        .await
        .unwrap();
    let other = state
        .store
        .create_channel(&tag("liveb"), ChannelKind::Text)
        .await
        .unwrap();
    let mut a_socket = ws_connect(addr, &a_token).await;
    let mut b_socket = ws_connect(addr, &b_token).await;

    let snapshot = wait_ws_event(&mut a_socket, |event| {
        matches!(event, TextEvent::ChannelSummaries { .. })
    })
    .await;
    match snapshot {
        TextEvent::ChannelSummaries { channels } => {
            let summary = channels
                .iter()
                .find(|summary| summary.channel_id == channel.id)
                .expect("channel summary");
            assert!(summary.latest_message_id.is_none());
            assert!(summary.latest_mention_id.is_none());
        }
        _ => unreachable!(),
    }
    wait_ws_event(&mut b_socket, |event| {
        matches!(event, TextEvent::ChannelSummaries { .. })
    })
    .await;

    let refreshed = state
        .store
        .create_channel(&tag("livec"), ChannelKind::Text)
        .await
        .unwrap();
    wait_ws_event(&mut a_socket, |event| {
        matches!(event, TextEvent::ChannelSummaries { channels }
            if channels.iter().any(|summary| summary.channel_id == refreshed.id))
    })
    .await;
    wait_ws_event(&mut b_socket, |event| {
        matches!(event, TextEvent::ChannelSummaries { channels }
            if channels.iter().any(|summary| summary.channel_id == refreshed.id))
    })
    .await;

    send_ws(
        &mut a_socket,
        &TextRequest::Read {
            channel_id: channel.id.clone(),
            before: None,
        },
    )
    .await;
    wait_ws_event(
        &mut a_socket,
        |event| matches!(event, TextEvent::History { channel_id, .. } if channel_id == &channel.id),
    )
    .await;
    send_ws(
        &mut b_socket,
        &TextRequest::Read {
            channel_id: other.id.clone(),
            before: None,
        },
    )
    .await;
    wait_ws_event(
        &mut b_socket,
        |event| matches!(event, TextEvent::History { channel_id, .. } if channel_id == &other.id),
    )
    .await;

    let send_id = Uuid::new_v4().to_string();
    send_ws(
        &mut a_socket,
        &TextRequest::Send {
            channel_id: channel.id.clone(),
            send_id: send_id.clone(),
            body: "hello".into(),
            reply_to_id: None,
            mentions: vec![b.to_string()],
            attachments: Vec::new(),
        },
    )
    .await;
    let accepted = wait_ws_event(
        &mut a_socket,
        |event| matches!(event, TextEvent::Accepted { send_id: id, .. } if id == &send_id),
    )
    .await;
    let original = match accepted {
        TextEvent::Accepted {
            message: Some(message),
            ..
        } => message,
        _ => panic!("expected accepted message"),
    };
    assert_eq!(original.mentions, vec![b.to_string()]);

    let live = wait_ws_event(
        &mut a_socket,
        |event| matches!(event, TextEvent::Message { message } if message.id == original.id),
    )
    .await;
    match live {
        TextEvent::Message { message } => {
            assert_eq!(message.id, original.id);
            assert_eq!(message.mentions, vec![b.to_string()]);
        }
        other => panic!("selected channel expected full message, got {other:?}"),
    }
    let activity = wait_ws_event(&mut b_socket, |event| {
        matches!(event, TextEvent::ChannelActivity { channel_id, message_id, .. }
            if channel_id == &channel.id && *message_id == original.id)
    })
    .await;
    let activity_json = serde_json::to_string(&activity).unwrap();
    assert!(activity_json.contains("\"body\":\"hello\""));
    match activity {
        TextEvent::ChannelActivity {
            channel_id,
            message_id,
            mentions_caller,
            author_id,
            author_name,
            body,
            ..
        } => {
            assert_eq!(channel_id, channel.id);
            assert_eq!(message_id, original.id);
            assert!(mentions_caller);
            assert_eq!(author_id, a.to_string());
            assert!(!author_name.is_empty());
            assert_eq!(body, "hello");
        }
        other => panic!("unselected channel expected activity, got {other:?}"),
    }

    let reply_send_id = Uuid::new_v4().to_string();
    send_ws(
        &mut b_socket,
        &TextRequest::Send {
            channel_id: channel.id.clone(),
            send_id: reply_send_id.clone(),
            body: "reply".into(),
            reply_to_id: Some(original.id),
            mentions: Vec::new(),
            attachments: Vec::new(),
        },
    )
    .await;
    let accepted = wait_ws_event(
        &mut b_socket,
        |event| matches!(event, TextEvent::Accepted { send_id: id, .. } if id == &reply_send_id),
    )
    .await;
    let reply_message = match accepted {
        TextEvent::Accepted {
            message: Some(message),
            ..
        } => message,
        _ => panic!("expected accepted reply"),
    };
    assert_eq!(
        reply_message.reply_to.as_ref().map(|preview| preview.id),
        Some(original.id)
    );

    let live = wait_ws_event(
        &mut a_socket,
        |event| matches!(event, TextEvent::Message { message } if message.id == reply_message.id),
    )
    .await;
    match live {
        TextEvent::Message { message } => {
            assert_eq!(message.id, reply_message.id);
            let preview = message.reply_to.expect("reply preview");
            assert_eq!(preview.id, original.id);
            assert_eq!(preview.excerpt, "hello");
        }
        other => panic!("selected channel expected reply message, got {other:?}"),
    }

    let follow_send_id = Uuid::new_v4().to_string();
    send_ws(
        &mut a_socket,
        &TextRequest::Send {
            channel_id: channel.id.clone(),
            send_id: follow_send_id.clone(),
            body: "followup".into(),
            reply_to_id: None,
            mentions: Vec::new(),
            attachments: Vec::new(),
        },
    )
    .await;
    let _ = wait_ws_event(
        &mut a_socket,
        |event| matches!(event, TextEvent::Accepted { send_id: id, .. } if id == &follow_send_id),
    )
    .await;
    // B's own reply must not produce activity; the next activity in this
    // channel is A's follow-up (not mentioning B). Ignore unrelated channel
    // events caused by other tests sharing the Postgres NOTIFY channel.
    let activity = wait_ws_event(&mut b_socket, |event| {
        matches!(event, TextEvent::ChannelActivity { channel_id, .. } if channel_id == &channel.id)
    })
    .await;
    match activity {
        TextEvent::ChannelActivity {
            channel_id,
            message_id,
            mentions_caller,
            ..
        } => {
            assert_eq!(channel_id, channel.id);
            assert_ne!(message_id, reply_message.id);
            assert!(!mentions_caller);
        }
        other => panic!("expected follow-up activity, got {other:?}"),
    }

    drop(a_socket);
    drop(b_socket);
    server.abort();
    forwarding.abort();
}

#[tokio::test]
async fn credential_rotation_closes_live_text_socket() {
    use crate::secret::provided_digest;
    use crate::store::{ResetOutcome, Store};

    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let Ok(store) = Store::connect(&url).await else {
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
    let updates = state.store.listen_text().await.expect("listen");
    let forwarding = tokio::spawn(forward_live(Arc::clone(&state), updates));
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

    let invite = code();
    let token = code();
    let username = tag("rot");
    let display = tag("Rot");
    let username_key = username.to_lowercase();
    state
        .store
        .create_invite(&provided_digest(&invite).unwrap(), 24)
        .await
        .unwrap();
    let home = state
        .store
        .signup(
            &provided_digest(&invite).unwrap(),
            &provided_digest(&token).unwrap(),
            display.clone(),
            &display.to_lowercase(),
            username,
            &username_key,
            "$argon2id$test-hash".to_owned(),
        )
        .await
        .ok()
        .expect("signup");
    let member_id: Uuid = home.membership.id.parse().unwrap();

    let mut socket = ws_connect(addr, &token).await;
    wait_ws_event(&mut socket, |event| {
        matches!(event, TextEvent::VoicePresence { .. })
    })
    .await;

    let reset_token = code();
    state
        .store
        .issue_password_reset(member_id, &provided_digest(&reset_token).unwrap(), 1)
        .await
        .unwrap();
    let reset = state
        .store
        .reset_password(
            &username_key,
            &provided_digest(&reset_token).unwrap(),
            "$argon2id$new-hash".to_owned(),
            &provided_digest(&code()).unwrap(),
        )
        .await
        .unwrap();
    assert!(matches!(reset, ResetOutcome::Reset(_)));

    let closed = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            match socket.next().await {
                None | Some(Ok(WsMessage::Close(_))) | Some(Err(_)) => break true,
                Some(Ok(WsMessage::Text(_) | WsMessage::Ping(_) | WsMessage::Pong(_))) => {}
                Some(Ok(_)) => break false,
            }
        }
    })
    .await
    .unwrap_or(false);
    assert!(
        closed,
        "live text socket stayed open after credential rotation"
    );

    server.abort();
    forwarding.abort();
}
