use super::*;

#[tokio::test]
async fn channel_read_markers_validate_counts_rewind_and_isolation() {
    use voice_protocol::ChannelKind;

    let Some(store) = test_store().await else {
        return;
    };
    let author = direct_member(&store, "rda").await;
    let reader = direct_member(&store, "rdb").await;
    let other = direct_member(&store, "rdc").await;
    let removed = direct_member(&store, "rdr").await;
    let channel = store
        .create_channel(&unique_name("reads"), ChannelKind::Text)
        .await
        .unwrap();
    let other_channel = store
        .create_channel(&unique_name("reads"), ChannelKind::Text)
        .await
        .unwrap();
    let channel_uuid = uuid::Uuid::parse_str(&channel.id).unwrap();
    let send = |body: &'static str, mentions: Vec<String>| {
        let store = store.clone();
        let channel_id = channel.id.clone();
        async move {
            store
                .send_text(
                    author,
                    &channel_id,
                    &uuid::Uuid::new_v4().to_string(),
                    body.into(),
                    None,
                    &mentions,
                    &[],
                    None,
                )
                .await
                .unwrap()
                .expect("sent")
        }
    };
    let mentioned = send("one", vec![reader.to_string()]).await;
    let unread = send("two", Vec::new()).await;
    let own = store
        .send_text(
            reader,
            &channel.id,
            &uuid::Uuid::new_v4().to_string(),
            "mine".into(),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("own");
    let summary = |member| {
        let store = store.clone();
        let channel_id = channel.id.clone();
        async move {
            store
                .channel_summaries(member, None)
                .await
                .unwrap()
                .expect("active member")
                .into_iter()
                .find(|summary| summary.channel_id == channel_id)
                .unwrap()
        }
    };
    let before = summary(reader).await;
    assert_eq!(before.latest_message_id, Some(unread.id));
    assert_eq!(before.latest_mention_id, Some(mentioned.id));
    assert_eq!(before.last_read_message_id, None);
    assert_eq!(before.unread_count, 2);
    assert_eq!(before.mention_count, 1);

    let after_mention = store
        .mark_channel_read(reader, &channel.id, Some(mentioned.id), None)
        .await
        .unwrap();
    assert_eq!(after_mention.last_read_message_id, Some(mentioned.id));
    assert_eq!(after_mention.unread_count, 1);
    assert_eq!(after_mention.mention_count, 0);
    let author_summary = summary(author).await;
    assert_eq!(author_summary.last_read_message_id, None);
    assert_eq!(author_summary.unread_count, 1, "own messages are excluded");
    assert_eq!(summary(other).await.last_read_message_id, None);

    let rewound = store
        .mark_channel_unread(reader, &channel.id, mentioned.id, None)
        .await
        .unwrap();
    assert_eq!(rewound.last_read_message_id, None);
    assert_eq!(rewound.unread_count, 2);
    assert_eq!(rewound.mention_count, 1);
    store
        .mark_channel_read(reader, &channel.id, Some(unread.id), None)
        .await
        .unwrap();
    let partial = store
        .mark_channel_unread(reader, &channel.id, unread.id, None)
        .await
        .unwrap();
    assert_eq!(partial.last_read_message_id, Some(mentioned.id));
    assert_eq!(partial.unread_count, 1);
    assert_eq!(partial.mention_count, 0);
    assert!(partial.last_read_message_id.is_none_or(|id| id != own.id));

    assert!(matches!(
        store
            .mark_channel_read(reader, &other_channel.id, Some(mentioned.id), None)
            .await,
        Err(TextError::Rejected(_))
    ));
    assert!(matches!(
        store
            .mark_channel_read(reader, &channel.id, Some(own.id + 1_000_000), None)
            .await,
        Err(TextError::Rejected(_))
    ));
    assert!(matches!(
        store
            .mark_channel_unread(reader, &channel.id, own.id + 1_000_000, None)
            .await,
        Err(TextError::Rejected(_))
    ));

    store
        .delete_text(author, &channel.id, unread.id, None)
        .await
        .unwrap();
    let after_delete = summary(reader).await;
    assert_eq!(after_delete.last_read_message_id, Some(mentioned.id));
    assert_eq!(after_delete.unread_count, 0);
    assert!(matches!(
        store
            .mark_channel_read(reader, &channel.id, Some(unread.id), None)
            .await,
        Err(TextError::Rejected(_))
    ));
    let newest = send("newest", Vec::new()).await;
    let after_new = summary(reader).await;
    assert_eq!(after_new.unread_count, 1);
    store
        .mark_channel_read(reader, &channel.id, Some(newest.id), None)
        .await
        .unwrap();
    assert_eq!(summary(reader).await.unread_count, 0);

    sqlx::query(
        "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(mentioned.id)
    .execute(&store.0)
    .await
    .unwrap();
    let limited = store
        .channel_summaries(reader, Some(7))
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .find(|summary| summary.channel_id == channel.id)
        .unwrap();
    assert_eq!(
        limited.unread_count, 0,
        "deleted and expired messages are excluded"
    );
    assert_eq!(limited.mention_count, 0);
    assert!(matches!(
        store
            .mark_channel_read(reader, &channel.id, Some(mentioned.id), Some(7))
            .await,
        Err(TextError::Rejected(_))
    ));
    assert!(matches!(
        store
            .mark_channel_unread(reader, &channel.id, mentioned.id, Some(7))
            .await,
        Err(TextError::Rejected(_))
    ));

    store.remove_member(removed).await.unwrap();
    assert!(matches!(
        store
            .mark_channel_read(removed, &channel.id, Some(newest.id), None)
            .await,
        Err(TextError::MembershipRemoved)
    ));
    assert!(
        store
            .channel_summaries(removed, None)
            .await
            .unwrap()
            .is_none(),
        "removed membership markers are not readable"
    );
    let _ = channel_uuid;
}

#[tokio::test]
async fn direct_read_markers_validate_counts_rewind_and_isolation() {
    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "read_a").await;
    let b = direct_member(&store, "read_b").await;
    let c = direct_member(&store, "read_c").await;
    let removed = direct_member(&store, "read_r").await;
    let conversation = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let conversation_id = conversation.id.clone();
    let send = |author: uuid::Uuid, body: &'static str| {
        let store = store.clone();
        let conversation_id = conversation_id.clone();
        async move {
            store
                .send_direct(
                    author,
                    &conversation_id,
                    &uuid::Uuid::new_v4().to_string(),
                    body.into(),
                    None,
                    &[],
                    None,
                )
                .await
                .unwrap()
                .expect("sent")
        }
    };
    let mentioned = send(a, "one").await;
    let unread = send(a, "two").await;
    let own = send(b, "mine").await;
    let before = store
        .direct_conversation(b, &conversation_id, None)
        .await
        .unwrap();
    assert_eq!(before.last_read_message_id, None);
    assert_eq!(before.unread_count, 2);
    assert_eq!(before.mention_count, 0);
    assert_eq!(
        before.last_message.as_ref().map(|message| message.id),
        Some(own.id)
    );
    let author_view = store
        .direct_conversation(a, &conversation_id, None)
        .await
        .unwrap();
    assert_eq!(author_view.last_read_message_id, None);
    assert_eq!(author_view.unread_count, 1);

    let after = store
        .mark_direct_read(b, &conversation_id, Some(unread.id), None)
        .await
        .unwrap();
    assert_eq!(after.last_read_message_id, Some(unread.id));
    assert_eq!(after.unread_count, 0);
    assert_eq!(
        store
            .direct_conversation(a, &conversation_id, None)
            .await
            .unwrap()
            .last_read_message_id,
        None
    );
    let rewound = store
        .mark_direct_unread(b, &conversation_id, unread.id, None)
        .await
        .unwrap();
    assert_eq!(rewound.last_read_message_id, Some(mentioned.id));
    assert_eq!(rewound.unread_count, 1);

    let ac = store
        .open_direct_conversation(a, &c.to_string(), None)
        .await
        .unwrap();
    let other_message = store
        .send_direct(
            a,
            &ac.id,
            &uuid::Uuid::new_v4().to_string(),
            "other".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        store
            .mark_direct_read(b, &conversation_id, Some(other_message.id), None)
            .await,
        Err(TextError::Rejected(_))
    ));
    assert!(matches!(
        store.direct_conversation(c, &conversation_id, None).await,
        Err(TextError::Rejected(_))
    ));
    assert!(matches!(
        store
            .mark_direct_read(c, &conversation_id, Some(unread.id), None)
            .await,
        Err(TextError::Rejected(_))
    ));

    store
        .delete_direct(a, &conversation_id, unread.id, None)
        .await
        .unwrap();
    let after_delete = store
        .direct_conversation(b, &conversation_id, None)
        .await
        .unwrap();
    assert_eq!(after_delete.last_read_message_id, Some(mentioned.id));
    assert_eq!(after_delete.unread_count, 0);
    assert!(matches!(
        store
            .mark_direct_read(b, &conversation_id, Some(unread.id), None)
            .await,
        Err(TextError::Rejected(_))
    ));
    let newest = send(a, "newest").await;
    assert_eq!(
        store
            .direct_conversation(b, &conversation_id, None)
            .await
            .unwrap()
            .unread_count,
        1
    );
    store
        .mark_direct_read(b, &conversation_id, Some(newest.id), None)
        .await
        .unwrap();

    sqlx::query(
        "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(mentioned.id)
    .execute(&store.0)
    .await
    .unwrap();
    assert!(matches!(
        store
            .mark_direct_read(b, &conversation_id, Some(mentioned.id), Some(7))
            .await,
        Err(TextError::Rejected(_))
    ));

    store.remove_member(removed).await.unwrap();
    assert!(matches!(
        store
            .mark_direct_read(removed, &conversation_id, None, None)
            .await,
        Err(TextError::MembershipRemoved)
    ));
    assert!(matches!(
        store
            .direct_conversation(removed, &conversation_id, None)
            .await,
        Err(TextError::MembershipRemoved)
    ));
}

#[tokio::test]
async fn pruning_retargets_read_markers_to_retained_messages() {
    use uuid::Uuid;
    use voice_protocol::ChannelKind;

    let Some(store) = test_store().await else {
        return;
    };
    let author = direct_member(&store, "pra").await;
    let reader = direct_member(&store, "prb").await;
    let channel = store
        .create_channel(&unique_name("prune"), ChannelKind::Text)
        .await
        .unwrap();
    let send_channel = |body: &'static str| {
        let store = store.clone();
        let channel_id = channel.id.clone();
        async move {
            store
                .send_text(
                    author,
                    &channel_id,
                    &Uuid::new_v4().to_string(),
                    body.into(),
                    None,
                    &[],
                    &[],
                    None,
                )
                .await
                .unwrap()
                .unwrap()
        }
    };
    let first = send_channel("first").await;
    let second = send_channel("second").await;
    store
        .mark_channel_read(reader, &channel.id, Some(second.id), None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(second.id)
    .execute(&store.0)
    .await
    .unwrap();
    assert!(store.prune_text(7).await.unwrap());
    let summary = store
        .channel_summaries(reader, Some(7))
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .find(|summary| summary.channel_id == channel.id)
        .unwrap();
    assert_eq!(summary.last_read_message_id, Some(first.id));
    assert_eq!(summary.unread_count, 0);
    sqlx::query(
        "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(first.id)
    .execute(&store.0)
    .await
    .unwrap();
    store.prune_text(7).await.unwrap();
    let summary = store
        .channel_summaries(reader, None)
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .find(|summary| summary.channel_id == channel.id)
        .unwrap();
    assert_eq!(summary.last_read_message_id, None);
    assert_eq!(summary.unread_count, 0);

    let conversation = store
        .open_direct_conversation(author, &reader.to_string(), None)
        .await
        .unwrap();
    let send_direct = |body: &'static str| {
        let store = store.clone();
        let conversation_id = conversation.id.clone();
        async move {
            store
                .send_direct(
                    author,
                    &conversation_id,
                    &Uuid::new_v4().to_string(),
                    body.into(),
                    None,
                    &[],
                    None,
                )
                .await
                .unwrap()
                .unwrap()
        }
    };
    let dm_first = send_direct("one").await;
    let dm_second = send_direct("two").await;
    store
        .mark_direct_read(reader, &conversation.id, Some(dm_second.id), None)
        .await
        .unwrap();
    sqlx::query(
        "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(dm_second.id)
    .execute(&store.0)
    .await
    .unwrap();
    store.prune_text(7).await.unwrap();
    let direct = store
        .direct_conversation(reader, &conversation.id, Some(7))
        .await
        .unwrap();
    assert_eq!(direct.last_read_message_id, Some(dm_first.id));
    assert_eq!(direct.unread_count, 0);
    sqlx::query(
        "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(dm_first.id)
    .execute(&store.0)
    .await
    .unwrap();
    store.prune_text(7).await.unwrap();
    let direct = store
        .direct_conversation(reader, &conversation.id, None)
        .await
        .unwrap();
    assert_eq!(direct.last_read_message_id, None);
    assert_eq!(direct.unread_count, 0);
}
