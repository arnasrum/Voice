use super::*;

#[tokio::test]
async fn search_route_returns_hits_and_rejections_without_changing_selection() {
    use crate::http::hash_password;
    use crate::store::Store;
    use voice_protocol::ChannelKind;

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
    let a = member(&state, "searcha").await;
    let channel = state
        .store
        .create_channel(&tag("search"), ChannelKind::Text)
        .await
        .unwrap();
    let token = Uuid::new_v4().simple().to_string();
    let message = state
        .store
        .send_text(
            a,
            &channel.id,
            &Uuid::new_v4().to_string(),
            format!("{token} route hit"),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let mut selection = Some(Selection {
        channel_id: channel.id.parse().unwrap(),
        history_through: 42,
    });

    let query = format!("  {token}  ");
    let event = handle_request(
        &state,
        a,
        &mut selection,
        TextRequest::Search {
            request_id: "search-1".into(),
            query: query.clone(),
        },
    )
    .await
    .ok()
    .expect("search");
    match event {
        TextEvent::SearchResults {
            request_id,
            query: echoed,
            results,
        } => {
            assert_eq!(request_id, "search-1");
            assert_eq!(echoed, query);
            assert_eq!(results.len(), 1);
            assert_eq!(results[0].channel_id.as_deref(), Some(channel.id.as_str()));
            assert_eq!(results[0].message_id, message.id);
        }
        _ => panic!("expected search results"),
    }
    assert_eq!(
        selection
            .as_ref()
            .map(|selection| selection.history_through),
        Some(42)
    );

    let event = handle_request(
        &state,
        a,
        &mut selection,
        TextRequest::Search {
            request_id: "search-2".into(),
            query: "   ".into(),
        },
    )
    .await
    .ok()
    .expect("empty search");
    match event {
        TextEvent::SearchRejected {
            request_id,
            message,
        } => {
            assert_eq!(request_id, "search-2");
            assert!(!message.is_empty());
        }
        _ => panic!("expected search rejection"),
    }
    assert_eq!(
        selection
            .as_ref()
            .map(|selection| selection.history_through),
        Some(42)
    );
}
