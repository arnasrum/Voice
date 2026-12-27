use super::*;

#[tokio::test]
async fn direct_requests_route_through_text_session_with_privacy() {
    use crate::{
        http::{AppState, hash_password, text::TextState},
        store::Store,
    };
    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let Ok(store) = Store::connect(&url).await else {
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
        dummy_hash: hash_password("voice-dummy-password-for-timing")
            .map(|_| String::new())
            .unwrap_or_default(),
    };
    let a = member(&state, "dma").await;
    let b = member(&state, "dmb").await;
    let c = member(&state, "dmc").await;
    let d = member(&state, "dmd").await;
    state.store.set_admin_by_id(a, true).await.unwrap();
    let mut selection: Option<Selection> = None;

    let opened = handle_request(
        &state,
        a,
        &mut selection,
        TextRequest::DirectOpen {
            member_id: b.to_string(),
        },
    )
    .await
    .ok()
    .expect("open dm");
    let conversation = match opened {
        TextEvent::DirectConversation { conversation } => conversation,
        _ => panic!("expected direct conversation"),
    };
    assert_eq!(conversation.member.id, b.to_string());
    let again = handle_request(
        &state,
        b,
        &mut selection,
        TextRequest::DirectOpen {
            member_id: a.to_string(),
        },
    )
    .await
    .ok()
    .expect("reopen dm");
    assert!(matches!(
        again,
        TextEvent::DirectConversation { conversation: again } if again.id == conversation.id
    ));

    let listed = handle_request(&state, a, &mut selection, TextRequest::DirectList)
        .await
        .ok()
        .expect("list");
    assert!(matches!(
        listed,
        TextEvent::DirectConversations { conversations }
            if conversations.len() == 1 && conversations[0].id == conversation.id
    ));
    let listed_c = handle_request(&state, c, &mut selection, TextRequest::DirectList)
        .await
        .ok()
        .expect("list c");
    assert!(matches!(
        listed_c,
        TextEvent::DirectConversations { conversations } if conversations.is_empty()
    ));

    let sent = handle_request(
        &state,
        a,
        &mut selection,
        TextRequest::DirectSend {
            conversation_id: conversation.id.clone(),
            send_id: Uuid::new_v4().to_string(),
            body: "hello".into(),
            reply_to_id: None,
            attachments: Vec::new(),
        },
    )
    .await
    .ok()
    .expect("send");
    assert!(matches!(
        sent,
        TextEvent::DirectAccepted { message: Some(message), .. } if message.body == "hello"
    ));
    let history = handle_request(
        &state,
        b,
        &mut selection,
        TextRequest::DirectRead {
            conversation_id: conversation.id.clone(),
            before: None,
        },
    )
    .await
    .ok()
    .expect("read");
    assert!(matches!(
        history,
        TextEvent::DirectHistory { messages, has_more: false, .. }
            if messages.len() == 1 && messages[0].body == "hello"
    ));

    // Admin A is not in B-C's conversation and gets the outsider rejection.
    let bc = match handle_request(
        &state,
        b,
        &mut selection,
        TextRequest::DirectOpen {
            member_id: c.to_string(),
        },
    )
    .await
    .ok()
    .expect("open bc")
    {
        TextEvent::DirectConversation { conversation } => conversation,
        _ => panic!("expected direct conversation"),
    };
    let read_admin = rejected(
        handle_request(
            &state,
            a,
            &mut selection,
            TextRequest::DirectRead {
                conversation_id: bc.id.clone(),
                before: None,
            },
        )
        .await
        .ok()
        .expect("rejected event"),
    );
    let read_outsider = rejected(
        handle_request(
            &state,
            d,
            &mut selection,
            TextRequest::DirectRead {
                conversation_id: bc.id.clone(),
                before: None,
            },
        )
        .await
        .ok()
        .expect("rejected event"),
    );
    assert_eq!(read_admin.1, read_outsider.1);
    let send_admin = rejected(
        handle_request(
            &state,
            a,
            &mut selection,
            TextRequest::DirectSend {
                conversation_id: bc.id.clone(),
                send_id: Uuid::new_v4().to_string(),
                body: "peek".into(),
                reply_to_id: None,
                attachments: Vec::new(),
            },
        )
        .await
        .ok()
        .expect("rejected event"),
    );
    let send_outsider = rejected(
        handle_request(
            &state,
            d,
            &mut selection,
            TextRequest::DirectSend {
                conversation_id: bc.id,
                send_id: Uuid::new_v4().to_string(),
                body: "peek".into(),
                reply_to_id: None,
                attachments: Vec::new(),
            },
        )
        .await
        .ok()
        .expect("rejected event"),
    );
    assert_eq!(send_admin.1, send_outsider.1);
    assert!(send_admin.0.is_some());

    // Removed participant: caller loses access; remaining can read but not send.
    assert!(state.store.remove_member(b).await.unwrap());
    let list_a = handle_request(&state, a, &mut selection, TextRequest::DirectList)
        .await
        .ok()
        .expect("list a");
    assert!(matches!(
        list_a,
        TextEvent::DirectConversations { conversations }
            if conversations.iter().any(|c| c.id == conversation.id && !c.available)
    ));
    let blocked = rejected(
        handle_request(
            &state,
            a,
            &mut selection,
            TextRequest::DirectSend {
                conversation_id: conversation.id.clone(),
                send_id: Uuid::new_v4().to_string(),
                body: "blocked".into(),
                reply_to_id: None,
                attachments: Vec::new(),
            },
        )
        .await
        .ok()
        .expect("rejected event"),
    );
    assert!(blocked.1.contains("no longer available"));
    let removed = handle_request(&state, b, &mut selection, TextRequest::DirectList).await;
    assert!(matches!(removed, Err(SessionEnd::MembershipRemoved)));
}

#[tokio::test]
async fn live_direct_send_event_carries_the_specific_message() {
    use crate::{
        http::{AppState, hash_password, text::TextState},
        store::Store,
    };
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
        dummy_hash: hash_password("voice-dummy-password-for-timing")
            .map(|_| String::new())
            .unwrap_or_default(),
    });
    let a = member(&state, "dsa").await;
    let b = member(&state, "dsb").await;
    let conversation = state
        .store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let first = state
        .store
        .send_direct(
            a,
            &conversation.id,
            &Uuid::new_v4().to_string(),
            "first".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    state
        .store
        .send_direct(
            a,
            &conversation.id,
            &Uuid::new_v4().to_string(),
            "second".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let conversation_id = Uuid::parse_str(&conversation.id).unwrap();
    let event = direct_send_event(&state, b, conversation_id, first.id, [a, b])
        .await
        .ok()
        .expect("event")
        .expect("some");
    match event {
        TextEvent::DirectConversationUpdated { conversation } => {
            let last = conversation.last_message.expect("last message");
            assert_eq!(last.id, first.id);
            assert_eq!(last.body, "first");
        }
        other => panic!("unexpected {other:?}"),
    }
    let parsed = parse_mutation(&format!(
        "direct_send:{}:{}:{}:{}",
        conversation.id, first.id, a, b
    ))
    .expect("mutation");
    assert!(matches!(
        parsed,
        LiveEvent::DirectSend {
            conversation_id: id,
            message_id,
            participants,
        } if id == conversation_id && message_id == first.id && participants == [a, b]
    ));
}
