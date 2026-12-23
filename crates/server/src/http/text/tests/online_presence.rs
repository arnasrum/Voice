use super::*;

#[test]
fn online_members_reference_count_sessions() {
    let state = TextState::new(None, broadcast::channel(8).0);
    let a = Uuid::new_v4();
    let b = Uuid::new_v4();
    let mut changes = state.online.subscribe();
    assert!(state.online_members().is_empty());

    state.connect_member(a);
    assert_eq!(state.online_members(), vec![a.to_string()]);
    assert!(changes.try_recv().is_ok());
    while changes.try_recv().is_ok() {}

    state.connect_member(a);
    assert_eq!(state.online_members(), vec![a.to_string()]);
    state.disconnect_member(a);
    assert_eq!(state.online_members(), vec![a.to_string()]);
    state.disconnect_member(a);
    assert!(state.online_members().is_empty());

    state.connect_member(b);
    assert_eq!(state.online_members(), vec![b.to_string()]);
    state.disconnect_member(b);
    assert!(state.online_members().is_empty());
}

#[tokio::test]
async fn live_online_presence_snapshots_and_broadcasts_sessions() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let Ok(store) = crate::store::Store::connect(&url).await else {
        return;
    };
    let state = Arc::new(crate::http::AppState {
        store,
        server_name: "test".to_owned(),
        text: TextState::new(None, broadcast::channel(64).0),
        voice: None,
        attachments: std::sync::RwLock::new(crate::http::AttachmentLimits::default()),
        previews: PreviewConfig::network(false),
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
    let (a, a_token) = member_with_token(&state, "ona").await;
    let (b, b_token) = member_with_token(&state, "onb").await;

    let mut a_socket = ws_connect(addr, &a_token).await;
    wait_ws_event(&mut a_socket, |event| {
        matches!(
            event,
            TextEvent::OnlinePresence { members }
                if members.iter().any(|member| member == &a.to_string())
        )
    })
    .await;

    let mut b_socket = ws_connect(addr, &b_token).await;
    wait_ws_event(&mut b_socket, |event| {
        matches!(
            event,
            TextEvent::OnlinePresence { members }
                if members.iter().any(|member| member == &a.to_string())
                    && members.iter().any(|member| member == &b.to_string())
        )
    })
    .await;
    wait_ws_event(&mut a_socket, |event| {
        matches!(
            event,
            TextEvent::OnlinePresence { members }
                if members.iter().any(|member| member == &b.to_string())
        )
    })
    .await;

    drop(b_socket);
    wait_ws_event(&mut a_socket, |event| {
        matches!(
            event,
            TextEvent::OnlinePresence { members }
                if members.iter().any(|member| member == &a.to_string())
                    && !members.iter().any(|member| member == &b.to_string())
        )
    })
    .await;

    let mut b_socket = ws_connect(addr, &b_token).await;
    wait_ws_event(&mut a_socket, |event| {
        matches!(
            event,
            TextEvent::OnlinePresence { members }
                if members.iter().any(|member| member == &b.to_string())
        )
    })
    .await;
    wait_ws_event(&mut b_socket, |event| {
        matches!(
            event,
            TextEvent::OnlinePresence { members }
                if members.iter().any(|member| member == &a.to_string())
                    && members.iter().any(|member| member == &b.to_string())
        )
    })
    .await;

    drop(a_socket);
    drop(b_socket);
    server.abort();
}
