use super::*;

#[tokio::test]
async fn link_previews_persist_authorize_and_follow_retention() {
    use voice_protocol::{ChannelKind, LinkPreview};

    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "lpva").await;
    let b = direct_member(&store, "lpvb").await;
    let c = direct_member(&store, "lpvc").await;
    let channel = store
        .create_channel(&unique_name("lprev"), ChannelKind::Text)
        .await
        .unwrap();
    let other_channel = store
        .create_channel(&unique_name("lprev"), ChannelKind::Text)
        .await
        .unwrap();
    let channel_uuid = Uuid::parse_str(&channel.id).unwrap();
    let other_channel_uuid = Uuid::parse_str(&other_channel.id).unwrap();

    let message = store
        .send_text(
            a,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "Read https://example.com/page.".into(),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("text message");
    assert!(message.preview.is_none());
    assert!(
        store
            .claim_text_preview_attempt(message.id, None, None)
            .await
            .unwrap()
    );
    assert!(
        !store
            .claim_text_preview_attempt(message.id, None, None)
            .await
            .unwrap()
    );
    let preview = LinkPreview {
        url: "https://example.com/page".into(),
        domain: "example.com".into(),
        title: "Example".into(),
    };
    assert!(
        !store
            .save_text_preview(message.id, other_channel_uuid, &preview, None, None)
            .await
            .unwrap()
    );
    assert!(
        store
            .save_text_preview(message.id, channel_uuid, &preview, None, None)
            .await
            .unwrap()
    );
    assert!(
        !store
            .save_text_preview(message.id, channel_uuid, &preview, None, None)
            .await
            .unwrap()
    );
    // An edit can preserve the body and URL but still invalidate an in-flight preview.
    let edited = store
        .edit_text(a, &channel.id, message.id, message.body, &[], None)
        .await
        .unwrap();
    assert!(edited.preview.is_none());
    let revision = edited.edited_at_unix_ms.expect("text edit revision");
    assert!(
        !store
            .claim_text_preview_attempt(message.id, None, None)
            .await
            .unwrap()
    );
    assert!(
        !store
            .save_text_preview(message.id, channel_uuid, &preview, None, None)
            .await
            .unwrap()
    );
    assert!(
        store
            .claim_text_preview_attempt(message.id, Some(revision), None)
            .await
            .unwrap()
    );
    assert!(
        store
            .save_text_preview(message.id, channel_uuid, &preview, Some(revision), None)
            .await
            .unwrap()
    );
    let history = store
        .text_history(b, &channel.id, None, None)
        .await
        .unwrap();
    assert_eq!(
        history
            .messages
            .iter()
            .find(|m| m.id == message.id)
            .unwrap()
            .preview,
        Some(preview.clone())
    );
    assert_eq!(
        store
            .live_text_preview(b, message.id, channel_uuid, None)
            .await
            .unwrap(),
        Some(preview.clone())
    );
    assert_eq!(
        store
            .live_text_preview(b, message.id, other_channel_uuid, None)
            .await
            .unwrap(),
        None
    );

    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let ac = store
        .open_direct_conversation(a, &c.to_string(), None)
        .await
        .unwrap();
    let ab_uuid = Uuid::parse_str(&ab.id).unwrap();
    let ac_uuid = Uuid::parse_str(&ac.id).unwrap();
    let direct = store
        .send_direct(
            a,
            &ab.id,
            &Uuid::new_v4().to_string(),
            "Direct https://direct.example/path".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("direct message");
    assert!(direct.preview.is_none());
    assert!(
        store
            .claim_direct_preview_attempt(direct.id, None, None)
            .await
            .unwrap()
    );
    assert!(
        !store
            .claim_direct_preview_attempt(direct.id, None, None)
            .await
            .unwrap()
    );
    let direct_preview = LinkPreview {
        url: "https://direct.example/path".into(),
        domain: "direct.example".into(),
        title: "Direct preview".into(),
    };
    assert!(
        !store
            .save_direct_preview(direct.id, ac_uuid, &direct_preview, None, None)
            .await
            .unwrap()
    );
    assert!(
        store
            .save_direct_preview(direct.id, ab_uuid, &direct_preview, None, None)
            .await
            .unwrap()
    );
    let edited = store
        .edit_direct(a, &ab.id, direct.id, direct.body, None)
        .await
        .unwrap();
    assert!(edited.preview.is_none());
    let revision = edited.edited_at_unix_ms.expect("direct edit revision");
    assert!(
        !store
            .claim_direct_preview_attempt(direct.id, None, None)
            .await
            .unwrap()
    );
    assert!(
        !store
            .save_direct_preview(direct.id, ab_uuid, &direct_preview, None, None)
            .await
            .unwrap()
    );
    assert!(
        store
            .claim_direct_preview_attempt(direct.id, Some(revision), None)
            .await
            .unwrap()
    );
    assert!(
        store
            .save_direct_preview(direct.id, ab_uuid, &direct_preview, Some(revision), None)
            .await
            .unwrap()
    );
    let direct_history = store.direct_history(b, &ab.id, None, None).await.unwrap();
    assert_eq!(
        direct_history
            .messages
            .iter()
            .find(|m| m.id == direct.id)
            .unwrap()
            .preview,
        Some(direct_preview.clone())
    );
    let other_history = store.direct_history(a, &ac.id, None, None).await.unwrap();
    assert!(other_history.messages.is_empty());
    let list = store.direct_conversations(b, None).await.unwrap();
    assert_eq!(
        list.iter()
            .find(|conversation| conversation.id == ab.id)
            .unwrap()
            .last_message
            .as_ref()
            .unwrap()
            .preview,
        Some(direct_preview.clone())
    );
    assert!(matches!(
        store.direct_history(c, &ab.id, None, None).await,
        Err(TextError::Rejected(_))
    ));

    assert!(store.remove_member(b).await.unwrap());
    assert!(matches!(
        store
            .live_text_preview(b, message.id, channel_uuid, None)
            .await,
        Err(TextError::MembershipRemoved)
    ));
    let retained_direct = store.direct_history(a, &ab.id, None, None).await.unwrap();
    assert_eq!(
        retained_direct.messages[0].preview.as_ref(),
        Some(&direct_preview)
    );

    // A preview that completes after retention expiry or deletion is discarded.
    let expired_text = store
        .send_text(
            a,
            &other_channel.id,
            &Uuid::new_v4().to_string(),
            "expired https://expired.example".into(),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    sqlx::query(
        "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(expired_text.id)
    .execute(&store.0)
    .await
    .unwrap();
    let expired_preview = LinkPreview {
        url: "https://expired.example".into(),
        domain: "expired.example".into(),
        title: "Expired".into(),
    };
    assert!(
        !store
            .claim_text_preview_attempt(expired_text.id, None, Some(7))
            .await
            .unwrap()
    );
    assert!(
        !store
            .save_text_preview(
                expired_text.id,
                other_channel_uuid,
                &expired_preview,
                None,
                Some(7),
            )
            .await
            .unwrap()
    );
    assert!(
        store
            .save_text_preview(
                expired_text.id,
                other_channel_uuid,
                &expired_preview,
                None,
                None
            )
            .await
            .unwrap()
    );

    let expired_direct = store
        .send_direct(
            a,
            &ac.id,
            &Uuid::new_v4().to_string(),
            "expired https://expired.example/dm".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    sqlx::query(
        "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(expired_direct.id)
    .execute(&store.0)
    .await
    .unwrap();
    let expired_direct_preview = LinkPreview {
        url: "https://expired.example/dm".into(),
        domain: "expired.example".into(),
        title: "Expired direct".into(),
    };
    assert!(
        !store
            .claim_direct_preview_attempt(expired_direct.id, None, Some(7))
            .await
            .unwrap()
    );
    assert!(
        !store
            .save_direct_preview(
                expired_direct.id,
                ac_uuid,
                &expired_direct_preview,
                None,
                Some(7),
            )
            .await
            .unwrap()
    );
    assert!(
        store
            .save_direct_preview(
                expired_direct.id,
                ac_uuid,
                &expired_direct_preview,
                None,
                None
            )
            .await
            .unwrap()
    );

    store.prune_text(7).await.unwrap();
    let expired_previews: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM link_previews
             WHERE text_message_id = $1 OR direct_message_id = $2",
    )
    .bind(expired_text.id)
    .bind(expired_direct.id)
    .fetch_one(&store.0)
    .await
    .unwrap();
    assert_eq!(expired_previews, 0);
    assert!(
        !store
            .save_text_preview(
                expired_text.id,
                other_channel_uuid,
                &expired_preview,
                None,
                None
            )
            .await
            .unwrap()
    );
    assert!(
        !store
            .save_direct_preview(
                expired_direct.id,
                ac_uuid,
                &expired_direct_preview,
                None,
                None
            )
            .await
            .unwrap()
    );
}
