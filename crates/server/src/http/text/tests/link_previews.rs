use super::*;
use crate::previews::{PreviewError, PreviewFetcher, PreviewResponse};
use reqwest::Url;
use std::{future::Future, pin::Pin, sync::Mutex};
use voice_protocol::LinkPreview;

struct ImmediateFetcher {
    calls: Arc<Mutex<Vec<String>>>,
    title: String,
}

impl PreviewFetcher for ImmediateFetcher {
    fn fetch_once<'a>(
        &'a self,
        url: Url,
    ) -> Pin<Box<dyn Future<Output = Result<PreviewResponse, PreviewError>> + Send + 'a>>
    {
        let calls = Arc::clone(&self.calls);
        let title = self.title.clone();
        Box::pin(async move {
            calls.lock().unwrap().push(url.to_string());
            Ok(PreviewResponse {
                status: 200,
                content_type: Some("text/html; charset=utf-8".into()),
                location: None,
                body: format!("<html><title>{title}</title></html>").into_bytes(),
            })
        })
    }
}

struct GateFetcher {
    calls: Arc<Mutex<Vec<String>>>,
    gate: tokio::sync::watch::Receiver<bool>,
}

impl PreviewFetcher for GateFetcher {
    fn fetch_once<'a>(
        &'a self,
        url: Url,
    ) -> Pin<Box<dyn Future<Output = Result<PreviewResponse, PreviewError>> + Send + 'a>>
    {
        let calls = Arc::clone(&self.calls);
        let mut gate = self.gate.clone();
        Box::pin(async move {
            calls.lock().unwrap().push(url.to_string());
            let _ = gate.wait_for(|ready| *ready).await;
            Ok(PreviewResponse {
                status: 200,
                content_type: Some("text/html".into()),
                location: None,
                body: b"<title>Live Preview</title>".to_vec(),
            })
        })
    }
}

async fn wait_text_preview(
    store: &crate::store::Store,
    member_id: Uuid,
    channel_id: &str,
    message_id: i64,
) -> LinkPreview {
    for _ in 0..200 {
        if let Ok(page) = store.text_history(member_id, channel_id, None, None).await
            && let Some(preview) = page
                .messages
                .iter()
                .find(|message| message.id == message_id)
                .and_then(|message| message.preview.clone())
        {
            return preview;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("text preview was not stored");
}

async fn wait_direct_preview(
    store: &crate::store::Store,
    member_id: Uuid,
    conversation_id: &str,
    message_id: i64,
) -> LinkPreview {
    for _ in 0..200 {
        if let Ok(page) = store
            .direct_history(member_id, conversation_id, None, None)
            .await
            && let Some(preview) = page
                .messages
                .iter()
                .find(|message| message.id == message_id)
                .and_then(|message| message.preview.clone())
        {
            return preview;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("direct preview was not stored");
}

async fn send_request(state: &AppState, member_id: Uuid, request: TextRequest) -> TextEvent {
    let mut selection = None;
    handle_request(state, member_id, &mut selection, request)
        .await
        .ok()
        .expect("request event")
}

#[tokio::test]
async fn previews_fetch_once_async_persist_and_respect_mode_and_attachments() {
    use crate::store::Store;
    use voice_protocol::{Attachment, AttachmentKind, ChannelKind};

    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let Ok(store) = Store::connect(&url).await else {
        return;
    };
    let calls = Arc::new(Mutex::new(Vec::new()));
    let enabled = preview_state(
        store.clone(),
        PreviewConfig::with_fetcher(
            true,
            Arc::new(ImmediateFetcher {
                calls: Arc::clone(&calls),
                title: "Preview Title".into(),
            }),
        ),
    );
    let disabled = preview_state(
        store.clone(),
        PreviewConfig::with_fetcher(
            false,
            Arc::new(ImmediateFetcher {
                calls: Arc::clone(&calls),
                title: "Disabled Title".into(),
            }),
        ),
    );
    let a = member(&enabled, "preva").await;
    let b = member(&enabled, "prevb").await;
    let c = member(&enabled, "prevc").await;
    let channel = enabled
        .store
        .create_channel(&tag("prev"), ChannelKind::Text)
        .await
        .unwrap();
    let send_id = Uuid::new_v4().to_string();
    let accepted = send_request(
        &enabled,
        a,
        TextRequest::Send {
            channel_id: channel.id.clone(),
            send_id: send_id.clone(),
            body: "Read https://example.com/page, then https://second.example/".into(),
            reply_to_id: None,
            mentions: Vec::new(),
            attachments: Vec::new(),
        },
    )
    .await;
    let message = match accepted {
        TextEvent::Accepted {
            message: Some(message),
            ..
        } => {
            assert!(message.preview.is_none());
            message
        }
        other => panic!("expected accepted message, got {other:?}"),
    };
    let preview = wait_text_preview(&enabled.store, b, &channel.id, message.id).await;
    assert_eq!(preview.url, "https://example.com/page");
    assert_eq!(preview.domain, "example.com");
    assert_eq!(preview.title, "Preview Title");
    assert_eq!(calls.lock().unwrap().len(), 1);

    let resent = send_request(
        &enabled,
        a,
        TextRequest::Send {
            channel_id: channel.id.clone(),
            send_id,
            body: "Read https://example.com/page".into(),
            reply_to_id: None,
            mentions: Vec::new(),
            attachments: Vec::new(),
        },
    )
    .await;
    assert!(matches!(
        resent,
        TextEvent::Accepted { message: Some(message), .. }
            if message.preview.as_ref() == Some(&preview)
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(calls.lock().unwrap().len(), 1);

    let disabled_accepted = send_request(
        &disabled,
        a,
        TextRequest::Send {
            channel_id: channel.id.clone(),
            send_id: Uuid::new_v4().to_string(),
            body: "Disabled https://disabled.example/x".into(),
            reply_to_id: None,
            mentions: Vec::new(),
            attachments: Vec::new(),
        },
    )
    .await;
    let disabled_id = match disabled_accepted {
        TextEvent::Accepted {
            message: Some(message),
            ..
        } => {
            assert!(message.preview.is_none());
            message.id
        }
        other => panic!("expected disabled accepted, got {other:?}"),
    };
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(calls.lock().unwrap().len(), 1);
    let disabled_history = enabled
        .store
        .text_history(b, &channel.id, None, None)
        .await
        .unwrap();
    let disabled_message = disabled_history
        .messages
        .iter()
        .find(|message| message.id == disabled_id)
        .expect("disabled message is stored");
    assert!(disabled_message.preview.is_none());

    let attachment = Attachment {
        id: Uuid::new_v4().to_string(),
        kind: AttachmentKind::Image,
        name: "file.png".into(),
        media_type: "image/png".into(),
        size_bytes: 3,
        url: "/v1/attachments/example".into(),
        width: Some(1),
        height: Some(1),
    };
    spawn_text_preview(
        &enabled,
        &TextMessage {
            id: 1,
            channel_id: channel.id.clone(),
            author_id: a.to_string(),
            author_name: "A".into(),
            body: String::new(),
            sent_at_unix_ms: Some(1),
            edited_at_unix_ms: None,
            expires_in_ms: None,
            reply_to: None,
            mentions: Vec::new(),
            attachments: vec![attachment.clone()],
            preview: None,
        },
    );
    spawn_direct_preview(
        &enabled,
        &DirectMessage {
            id: 2,
            conversation_id: Uuid::new_v4().to_string(),
            author_id: a.to_string(),
            author_name: "A".into(),
            body: String::new(),
            sent_at_unix_ms: Some(1),
            edited_at_unix_ms: None,
            expires_in_ms: None,
            reply_to: None,
            attachments: vec![attachment],
            preview: None,
        },
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(calls.lock().unwrap().len(), 1);

    let conversation = enabled
        .store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let ac = enabled
        .store
        .open_direct_conversation(a, &c.to_string(), None)
        .await
        .unwrap();
    let direct = send_request(
        &enabled,
        a,
        TextRequest::DirectSend {
            conversation_id: conversation.id.clone(),
            send_id: Uuid::new_v4().to_string(),
            body: "DM https://dm.example/path.".into(),
            reply_to_id: None,
            attachments: Vec::new(),
        },
    )
    .await;
    let direct_id = match direct {
        TextEvent::DirectAccepted {
            message: Some(message),
            ..
        } => {
            assert!(message.preview.is_none());
            message.id
        }
        other => panic!("expected direct accepted, got {other:?}"),
    };
    let direct_preview =
        wait_direct_preview(&enabled.store, b, &conversation.id, direct_id).await;
    assert_eq!(direct_preview.url, "https://dm.example/path");
    assert_eq!(direct_preview.domain, "dm.example");
    assert_eq!(calls.lock().unwrap().len(), 2);
    let listed = enabled.store.direct_conversations(b, None).await.unwrap();
    assert_eq!(
        listed
            .iter()
            .find(|item| item.id == conversation.id)
            .unwrap()
            .last_message
            .as_ref()
            .unwrap()
            .preview,
        Some(direct_preview.clone())
    );
    assert!(matches!(
        enabled
            .store
            .direct_history(c, &conversation.id, None, None)
            .await,
        Err(TextError::Rejected(_))
    ));
    assert!(
        enabled
            .store
            .direct_history(a, &ac.id, None, None)
            .await
            .unwrap()
            .messages
            .is_empty()
    );

    let disabled_direct = send_request(
        &disabled,
        a,
        TextRequest::DirectSend {
            conversation_id: conversation.id.clone(),
            send_id: Uuid::new_v4().to_string(),
            body: "Disabled https://disabled.example/dm".into(),
            reply_to_id: None,
            attachments: Vec::new(),
        },
    )
    .await;
    store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let disabled_direct_id = match disabled_direct {
        TextEvent::DirectAccepted {
            message: Some(message),
            ..
        } => message.id,
        other => panic!("expected disabled direct accepted, got {other:?}"),
    };
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(calls.lock().unwrap().len(), 2);
    let direct_history = enabled
        .store
        .direct_history(b, &conversation.id, None, None)
        .await
        .unwrap();
    assert!(
        direct_history
            .messages
            .iter()
            .find(|message| message.id == disabled_direct_id)
            .is_some_and(|message| message.preview.is_none())
    );
}

#[tokio::test]
async fn completed_preview_pushes_only_to_selected_active_readers() {
    use crate::store::Store;
    use tokio::sync::watch;
    use voice_protocol::ChannelKind;

    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let Ok(store) = Store::connect(&url).await else {
        return;
    };
    let calls = Arc::new(Mutex::new(Vec::new()));
    let (gate_tx, gate_rx) = watch::channel(false);
    let state = preview_state(
        store,
        PreviewConfig::with_fetcher(
            true,
            Arc::new(GateFetcher {
                calls: Arc::clone(&calls),
                gate: gate_rx,
            }),
        ),
    );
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

    let (_, a_token) = member_with_token(&state, "preva").await;
    let (_, b_token) = member_with_token(&state, "prevb").await;
    let (c, c_token) = member_with_token(&state, "prevc").await;
    let selected = state
        .store
        .create_channel(&tag("prevsel"), ChannelKind::Text)
        .await
        .unwrap();
    let other = state
        .store
        .create_channel(&tag("prevoth"), ChannelKind::Text)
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
    }
    send_ws(
        &mut a_socket,
        &TextRequest::Read {
            channel_id: selected.id.clone(),
            before: None,
        },
    )
    .await;
    send_ws(
        &mut c_socket,
        &TextRequest::Read {
            channel_id: selected.id.clone(),
            before: None,
        },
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
    for socket in [&mut a_socket, &mut b_socket, &mut c_socket] {
        wait_ws_event(socket, |event| matches!(event, TextEvent::History { .. })).await;
    }

    let send_id = Uuid::new_v4().to_string();
    send_ws(
        &mut a_socket,
        &TextRequest::Send {
            channel_id: selected.id.clone(),
            send_id: send_id.clone(),
            body: "Live https://live.example/page.".into(),
            reply_to_id: None,
            mentions: Vec::new(),
            attachments: Vec::new(),
        },
    )
    .await;
    let accepted = wait_ws_event(
        &mut a_socket,
        |event| matches!(event, TextEvent::Accepted { send_id: id, .. } if id == &send_id),
    )
    .await;
    let message_id = match accepted {
        TextEvent::Accepted {
            message: Some(message),
            ..
        } => {
            assert!(message.preview.is_none());
            message.id
        }
        other => panic!("expected accepted message, got {other:?}"),
    };
    let live = wait_ws_event(
        &mut a_socket,
        |event| matches!(event, TextEvent::Message { message } if message.id == message_id),
    )
    .await;
    assert!(matches!(
        live,
        TextEvent::Message { message } if message.preview.is_none()
    ));
    wait_ws_event(&mut b_socket, |event| {
        matches!(
            event,
            TextEvent::ChannelActivity { channel_id, message_id: id, .. }
                if channel_id == &selected.id && *id == message_id
        )
    })
    .await;

    assert!(state.store.remove_member(c).await.unwrap());
    assert!(!*gate_tx.borrow());
    gate_tx.send(true).unwrap();
    let preview_event = wait_ws_event(&mut a_socket, |event| {
        matches!(
            event,
            TextEvent::PreviewUpdated { message_id: id, .. } if *id == message_id
        )
    })
    .await;
    match preview_event {
        TextEvent::PreviewUpdated {
            channel_id,
            message_id: id,
            preview,
        } => {
            assert_eq!(channel_id, selected.id);
            assert_eq!(id, message_id);
            assert_eq!(preview.url, "https://live.example/page");
            assert_eq!(preview.domain, "live.example");
            assert_eq!(preview.title, "Live Preview");
        }
        other => panic!("expected preview update, got {other:?}"),
    }

    loop {
        let event = next_ws_event(&mut c_socket).await;
        if let TextEvent::PreviewUpdated { message_id: id, .. } = event
            && id == message_id
        {
            panic!("removed member received preview update");
        }
        if matches!(event, TextEvent::MembershipRemoved) {
            break;
        }
    }

    let deadline = tokio::time::Instant::now() + Duration::from_millis(250);
    loop {
        match tokio::time::timeout_at(deadline, next_ws_event(&mut b_socket)).await {
            Ok(TextEvent::PreviewUpdated { message_id: id, .. }) if id == message_id => {
                panic!("unselected channel received preview update");
            }
            Ok(_) => continue,
            Err(_) => break,
        }
    }

    drop(a_socket);
    drop(b_socket);
    drop(c_socket);
    server.abort();
    forwarding.abort();
}
