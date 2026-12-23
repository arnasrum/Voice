use super::*;

#[test]
fn typing_state_coalesces_expires_clears_and_switches() {
    let state = TextState::new(None, broadcast::channel(8).0);
    let member = Uuid::new_v4();
    let channel = Uuid::new_v4();
    let other = Uuid::new_v4();
    let start = Instant::now();
    let target = TypingTarget::Channel(channel);

    let first = state.typing_update_at(start, member, "Bob", target, true);
    assert!(matches!(
        first.as_slice(),
        [LiveEvent::Typing { typing: true, .. }]
    ));
    let repeat = state.typing_update_at(
        start + Duration::from_millis(100),
        member,
        "Bob",
        target,
        true,
    );
    assert!(repeat.is_empty());
    let refreshed = state.typing_update_at(
        start + Duration::from_millis(800),
        member,
        "Bob",
        target,
        true,
    );
    assert!(matches!(
        refreshed.as_slice(),
        [LiveEvent::Typing { typing: true, .. }]
    ));
    let switched = state.typing_update_at(
        start + Duration::from_millis(900),
        member,
        "Bob",
        TypingTarget::Direct(other),
        true,
    );
    assert_eq!(switched.len(), 2);
    assert!(matches!(
        switched[0],
        LiveEvent::Typing { typing: false, .. }
    ));
    assert!(matches!(
        switched[1],
        LiveEvent::Typing { typing: true, .. }
    ));

    let expired = state.typing_update_at(
        start + Duration::from_millis(900) + TYPING_TTL,
        member,
        "Bob",
        TypingTarget::Direct(other),
        false,
    );
    assert!(matches!(
        expired.as_slice(),
        [LiveEvent::Typing { typing: false, .. }]
    ));

    let mut live = state.live.subscribe();
    state.set_typing(member, "Bob", target, true);
    assert!(matches!(
        live.try_recv(),
        Ok(LiveEvent::Typing { typing: true, .. })
    ));
    state.clear_typing(member, Some(target));
    assert!(matches!(
        live.try_recv(),
        Ok(LiveEvent::Typing { typing: false, .. })
    ));
    assert!(live.try_recv().is_err());
}

#[tokio::test]
async fn typing_requests_validate_access_coalesce_and_do_not_persist() {
    use voice_protocol::ChannelKind;

    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let Ok(store) = crate::store::Store::connect(&url).await else {
        return;
    };
    let state = AppState {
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
    };
    let a = member(&state, "typa").await;
    let b = member(&state, "typb").await;
    let c = member(&state, "typc").await;
    let channel = state
        .store
        .create_channel(&tag("typing"), ChannelKind::Text)
        .await
        .unwrap();
    let channel2 = state
        .store
        .create_channel(&tag("typing2"), ChannelKind::Text)
        .await
        .unwrap();
    let mut selection = None;
    let mut live = state.text.live.subscribe();

    let ack = handle_request(
        &state,
        b,
        &mut selection,
        TextRequest::Typing {
            channel_id: channel.id.clone(),
            typing: true,
        },
    )
    .await
    .ok()
    .expect("typing ack");
    assert!(matches!(ack, TextEvent::TypingAccepted));
    assert!(matches!(
        live.try_recv(),
        Ok(LiveEvent::Typing {
            target: TypingTarget::Channel(id),
            member_id,
            typing: true,
            ..
        }) if id == Uuid::parse_str(&channel.id).unwrap() && member_id == b
    ));
    handle_request(
        &state,
        b,
        &mut selection,
        TextRequest::Typing {
            channel_id: channel.id.clone(),
            typing: true,
        },
    )
    .await
    .ok()
    .expect("repeat typing ack");
    assert!(live.try_recv().is_err());

    assert!(
        state
            .store
            .text_history(a, &channel.id, None, None)
            .await
            .unwrap()
            .messages
            .is_empty()
    );

    let conversation = state
        .store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let ack = handle_request(
        &state,
        a,
        &mut selection,
        TextRequest::DirectTyping {
            conversation_id: conversation.id.clone(),
            typing: true,
        },
    )
    .await
    .ok()
    .expect("typing ack");
    assert!(matches!(ack, TextEvent::TypingAccepted));
    assert!(matches!(
        live.try_recv(),
        Ok(LiveEvent::Typing {
            target: TypingTarget::Direct(_),
            member_id,
            typing: true,
            ..
        }) if member_id == a
    ));
    let rejected = handle_request(
        &state,
        c,
        &mut selection,
        TextRequest::DirectTyping {
            conversation_id: conversation.id.clone(),
            typing: true,
        },
    )
    .await
    .ok()
    .expect("ignored typing");
    assert!(matches!(rejected, TextEvent::TypingAccepted));
    assert!(live.try_recv().is_err());
    assert!(
        state
            .store
            .direct_history(a, &conversation.id, None, None)
            .await
            .unwrap()
            .messages
            .is_empty()
    );

    handle_request(&state, a, &mut selection, TextRequest::ClearSelection)
        .await
        .ok()
        .expect("clear selection");
    assert!(matches!(
        live.try_recv(),
        Ok(LiveEvent::Typing { typing: false, .. })
    ));

    state
        .store
        .set_channel_archived(Uuid::parse_str(&channel.id).unwrap(), true)
        .await
        .unwrap();
    let rejected = handle_request(
        &state,
        b,
        &mut selection,
        TextRequest::Typing {
            channel_id: channel.id.clone(),
            typing: true,
        },
    )
    .await
    .ok()
    .expect("ignored typing");
    assert!(matches!(rejected, TextEvent::TypingAccepted));
    assert!(live.try_recv().is_err());

    state.store.remove_member(b).await.unwrap();
    let removed = handle_request(
        &state,
        b,
        &mut selection,
        TextRequest::Typing {
            channel_id: channel2.id,
            typing: true,
        },
    )
    .await;
    assert!(matches!(removed, Err(SessionEnd::MembershipRemoved)));
}

#[tokio::test]
async fn typing_websocket_broadcast_filters_participants_and_clears() {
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
    let (a, a_token) = member_with_token(&state, "wa").await;
    let (b, b_token) = member_with_token(&state, "wb").await;
    let (_, c_token) = member_with_token(&state, "wc").await;
    let channel = state
        .store
        .create_channel(&tag("websocket-typing"), ChannelKind::Text)
        .await
        .unwrap();
    let conversation = state
        .store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let mut a_socket = ws_connect(addr, &a_token).await;
    let mut b_socket = ws_connect(addr, &b_token).await;
    let mut c_socket = ws_connect(addr, &c_token).await;
    for socket in [&mut a_socket, &mut b_socket, &mut c_socket] {
        wait_ws_event(socket, |event| {
            matches!(event, TextEvent::ChannelSummaries { .. })
        })
        .await;
        wait_ws_event(socket, |event| {
            matches!(event, TextEvent::OnlinePresence { .. })
        })
        .await;
    }

    send_ws(
        &mut a_socket,
        &TextRequest::Typing {
            channel_id: channel.id.clone(),
            typing: true,
        },
    )
    .await;
    wait_ws_event(&mut a_socket, |event| {
        matches!(event, TextEvent::TypingAccepted)
    })
    .await;
    for socket in [&mut b_socket, &mut c_socket] {
        wait_ws_event(socket, |event| {
            matches!(
                event,
                TextEvent::Typing { channel_id, member_id, typing: true, .. }
                    if channel_id == &channel.id && member_id == &a.to_string()
            )
        })
        .await;
    }

    send_ws(
        &mut a_socket,
        &TextRequest::DirectTyping {
            conversation_id: conversation.id.clone(),
            typing: true,
        },
    )
    .await;
    wait_ws_event(&mut a_socket, |event| {
        matches!(event, TextEvent::TypingAccepted)
    })
    .await;
    wait_ws_event(&mut c_socket, |event| {
        matches!(event, TextEvent::Typing { typing: false, .. })
    })
    .await;
    wait_ws_event(&mut b_socket, |event| {
        matches!(
            event,
            TextEvent::DirectTyping { conversation_id, member_id, typing: true, .. }
                if conversation_id == &conversation.id && member_id == &a.to_string()
        )
    })
    .await;
    assert!(
        tokio::time::timeout(Duration::from_millis(200), c_socket.next())
            .await
            .is_err(),
        "nonparticipant received direct typing"
    );

    send_ws(&mut a_socket, &TextRequest::ClearSelection).await;
    wait_ws_event(&mut a_socket, |event| {
        matches!(event, TextEvent::SelectionCleared)
    })
    .await;
    wait_ws_event(&mut b_socket, |event| {
        matches!(event, TextEvent::DirectTyping { typing: false, .. })
    })
    .await;

    send_ws(
        &mut a_socket,
        &TextRequest::Typing {
            channel_id: channel.id.clone(),
            typing: true,
        },
    )
    .await;
    wait_ws_event(&mut a_socket, |event| {
        matches!(event, TextEvent::TypingAccepted)
    })
    .await;
    wait_ws_event(&mut b_socket, |event| {
        matches!(event, TextEvent::Typing { typing: true, .. })
    })
    .await;
    send_ws(
        &mut a_socket,
        &TextRequest::Send {
            channel_id: channel.id,
            send_id: Uuid::new_v4().to_string(),
            body: "done".into(),
            reply_to_id: None,
            mentions: Vec::new(),
            attachments: Vec::new(),
        },
    )
    .await;
    wait_ws_event(&mut b_socket, |event| {
        matches!(event, TextEvent::Typing { typing: false, .. })
    })
    .await;

    drop(a_socket);
    drop(b_socket);
    drop(c_socket);
    server.abort();
}
