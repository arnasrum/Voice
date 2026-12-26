use super::*;

#[tokio::test]
async fn text_history_paginates_only_retained_messages() {
    let Ok(url) = std::env::var("DATABASE_URL") else {
        return;
    };
    let store = Store::connect(&url).await.expect("connect test database");
    let author = direct_member(&store, "history-pages").await;
    let channel = store
        .create_channel(
            &unique_name("history-pages"),
            voice_protocol::ChannelKind::Text,
        )
        .await
        .unwrap();
    let mut ids = Vec::new();
    for page in 0..52 {
        let message = store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                format!("page {page}"),
                None,
                &[],
                &[],
                None,
            )
            .await
            .unwrap()
            .unwrap();
        ids.push(message.id);
    }
    let expired = ids.pop().unwrap();
    sqlx::query(
        "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(expired)
    .execute(&store.0)
    .await
    .unwrap();

    let latest = store
        .text_history(author, &channel.id, None, Some(7))
        .await
        .unwrap();
    assert!(latest.has_more);
    assert_eq!(
        latest
            .messages
            .iter()
            .map(|message| message.id)
            .collect::<Vec<_>>(),
        ids[1..]
    );
    assert!(
        latest
            .messages
            .iter()
            .all(|m| m.expires_in_ms.is_some_and(|ms| ms > 0))
    );
    let older = store
        .text_history(author, &channel.id, Some(latest.messages[0].id), Some(7))
        .await
        .unwrap();
    assert!(!older.has_more);
    assert_eq!(
        older
            .messages
            .iter()
            .map(|message| message.id)
            .collect::<Vec<_>>(),
        ids[..1]
    );
}

#[tokio::test]
async fn text_replies_mentions_summaries_and_activity() {
    use uuid::Uuid;
    use voice_protocol::ChannelKind;

    let Some(store) = test_store().await else {
        return;
    };
    let author = direct_member(&store, "ctxa").await;
    let mentioned = direct_member(&store, "ctxm").await;
    let other = direct_member(&store, "ctxo").await;
    let removed = direct_member(&store, "ctxr").await;
    assert!(store.remove_member(removed).await.unwrap());
    let channel = store
        .create_channel(&unique_name("context"), ChannelKind::Text)
        .await
        .unwrap();

    let long_body = format!("  {}\n\tbody   text  ", "word ".repeat(40));
    let collapsed = long_body.split_whitespace().collect::<Vec<_>>().join(" ");
    let expected_excerpt: String = collapsed.chars().take(160).collect();
    assert_eq!(expected_excerpt.chars().count(), 160);
    let original = store
        .send_text(
            author,
            &channel.id,
            &Uuid::new_v4().to_string(),
            long_body,
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("original");
    assert_eq!(original.mentions, Vec::<String>::new());
    assert!(original.reply_to.is_none());

    let reply = store
        .send_text(
            author,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "reply".into(),
            Some(original.id),
            &[
                author.to_string(),
                mentioned.to_string(),
                mentioned.to_string(),
                removed.to_string(),
                "not-a-uuid".into(),
                Uuid::new_v4().to_string(),
            ],
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("reply");
    assert_eq!(reply.mentions, vec![mentioned.to_string()]);
    let preview = reply.reply_to.as_ref().expect("reply preview");
    assert_eq!(preview.id, original.id);
    assert_eq!(preview.author_id, author.to_string());
    assert_eq!(preview.excerpt, expected_excerpt);
    assert!(preview.sent_at_unix_ms.is_some());

    let page = store
        .text_history(mentioned, &channel.id, None, None)
        .await
        .unwrap();
    let stored_reply = page
        .messages
        .iter()
        .find(|message| message.id == reply.id)
        .expect("reply in history");
    assert_eq!(
        stored_reply.reply_to.as_ref().map(|preview| preview.id),
        Some(original.id)
    );
    assert_eq!(stored_reply.mentions, vec![mentioned.to_string()]);

    let other_channel = store
        .create_channel(&unique_name("context"), ChannelKind::Text)
        .await
        .unwrap();
    let cross = rejected_message(
        store
            .send_text(
                author,
                &other_channel.id,
                &Uuid::new_v4().to_string(),
                "bad reply".into(),
                Some(original.id),
                &[],
                &[],
                None,
            )
            .await,
    );
    assert!(cross.contains("reply target"));
    let missing = rejected_message(
        store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "missing target".into(),
                Some(original.id + 1_000_000_000),
                &[],
                &[],
                None,
            )
            .await,
    );
    assert!(missing.contains("reply target"));

    let latest = store
        .send_text(
            other,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "latest".into(),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("latest");
    let summaries = store
        .channel_summaries(mentioned, None)
        .await
        .unwrap()
        .expect("active member");
    let mention_summary = summaries
        .iter()
        .find(|summary| summary.channel_id == channel.id)
        .expect("channel summary");
    assert_eq!(mention_summary.latest_message_id, Some(latest.id));
    assert_eq!(mention_summary.latest_mention_id, Some(reply.id));
    let author_summary = store
        .channel_summaries(author, None)
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .find(|summary| summary.channel_id == channel.id)
        .unwrap();
    assert_eq!(author_summary.latest_message_id, Some(latest.id));
    assert_eq!(author_summary.latest_mention_id, None);
    let other_summary = store
        .channel_summaries(other, None)
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .find(|summary| summary.channel_id == channel.id)
        .unwrap();
    assert_eq!(other_summary.latest_mention_id, None);

    let own_latest = store
        .send_text(
            author,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "own latest".into(),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("own latest");
    let author_after_own = store
        .channel_summaries(author, None)
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .find(|summary| summary.channel_id == channel.id)
        .unwrap();
    assert_eq!(author_after_own.latest_message_id, Some(latest.id));
    assert_ne!(author_after_own.latest_message_id, Some(own_latest.id));

    let activity = store
        .live_text_activity(mentioned, reply.id, None)
        .await
        .unwrap()
        .expect("mentioned member gets activity");
    assert!(activity.mentions_caller);
    assert_eq!(
        store
            .live_text_activity(author, reply.id, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .live_text_activity(author, own_latest.id, None)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        store
            .live_text_activity(mentioned, reply.id + 1_000_000_000, None)
            .await
            .unwrap(),
        None
    );
    assert!(matches!(
        store.live_text_activity(removed, reply.id, None).await,
        Err(TextError::MembershipRemoved)
    ));
    assert!(
        store
            .channel_summaries(removed, None)
            .await
            .unwrap()
            .is_none()
    );

    // An expired target no longer produces reply context, even before pruning.
    sqlx::query(
        "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(original.id)
    .execute(&store.0)
    .await
    .unwrap();
    let cutoff = store
        .text_history(mentioned, &channel.id, None, Some(7))
        .await
        .unwrap();
    assert!(
        cutoff
            .messages
            .iter()
            .all(|message| message.id != original.id)
    );
    let reply_cutoff = cutoff
        .messages
        .iter()
        .find(|message| message.id == reply.id)
        .expect("reply remains");
    assert!(reply_cutoff.reply_to.is_none());
    let expired = rejected_message(
        store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "expired target".into(),
                Some(original.id),
                &[],
                &[],
                Some(7),
            )
            .await,
    );
    assert!(expired.contains("reply target"));

    // Pruning the target clears the FK relation while the reply remains.
    store.prune_text(7).await.unwrap();
    let after_delete = store
        .text_history(mentioned, &channel.id, None, None)
        .await
        .unwrap();
    assert!(
        after_delete
            .messages
            .iter()
            .all(|message| message.id != original.id)
    );
    let reply_after = after_delete
        .messages
        .iter()
        .find(|message| message.id == reply.id)
        .expect("reply remains after target prune");
    assert!(reply_after.reply_to.is_none());

    // Archived channels stay in summaries and reject new sends.
    let channel_uuid = Uuid::parse_str(&channel.id).unwrap();
    assert!(
        store
            .set_channel_archived(channel_uuid, true)
            .await
            .unwrap()
            .is_some()
    );
    let archived = rejected_message(
        store
            .send_text(
                author,
                &channel.id,
                &Uuid::new_v4().to_string(),
                "archived send".into(),
                None,
                &[],
                &[],
                None,
            )
            .await,
    );
    assert!(archived.contains("archived"));
    let archived_summary = store
        .channel_summaries(mentioned, None)
        .await
        .unwrap()
        .unwrap()
        .into_iter()
        .find(|summary| summary.channel_id == channel.id)
        .expect("archived summary remains");
    assert_eq!(archived_summary.latest_message_id, Some(own_latest.id));
    assert_eq!(archived_summary.latest_mention_id, Some(reply.id));
    let archived_history = store
        .text_history(mentioned, &channel.id, None, None)
        .await
        .unwrap();
    assert!(
        archived_history
            .messages
            .iter()
            .any(|message| message.id == own_latest.id)
    );
}

#[tokio::test]
async fn mention_list_is_capped_at_sixteen_active_members() {
    use uuid::Uuid;
    use voice_protocol::ChannelKind;

    let Some(store) = test_store().await else {
        return;
    };
    let author = direct_member(&store, "capa").await;
    let mut mentions = Vec::new();
    let mut expected = std::collections::HashSet::new();
    for index in 0..17 {
        let member = direct_member(&store, &format!("cap{index}")).await;
        expected.insert(member.to_string());
        mentions.push(member.to_string());
    }
    let channel = store
        .create_channel(&unique_name("cap"), ChannelKind::Text)
        .await
        .unwrap();
    let message = store
        .send_text(
            author,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "everyone".into(),
            None,
            &mentions,
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("message");
    assert_eq!(message.mentions.len(), 16);
    assert!(message.mentions.iter().all(|id| expected.contains(id)));
    assert!(message.mentions.iter().all(|id| id != &author.to_string()));
}

#[tokio::test]
async fn legacy_messages_read_without_reply_or_mentions() {
    use uuid::Uuid;
    use voice_protocol::ChannelKind;

    let Some(store) = test_store().await else {
        return;
    };
    let author = direct_member(&store, "lega").await;
    let other = direct_member(&store, "legb").await;
    let channel = store
        .create_channel(&unique_name("legacy"), ChannelKind::Text)
        .await
        .unwrap();
    let legacy_text_id: i64 = sqlx::query_scalar(
        "INSERT INTO text_messages (channel_id, author_id, author_name, body)
             VALUES ($1, $2, 'Legacy', 'legacy text') RETURNING id",
    )
    .bind(Uuid::parse_str(&channel.id).unwrap())
    .bind(author)
    .fetch_one(&store.0)
    .await
    .unwrap();
    let page = store
        .text_history(author, &channel.id, None, None)
        .await
        .unwrap();
    let legacy_text = page
        .messages
        .iter()
        .find(|message| message.id == legacy_text_id)
        .expect("legacy text message");
    assert!(legacy_text.reply_to.is_none());
    assert!(legacy_text.mentions.is_empty());

    let conversation = store
        .open_direct_conversation(author, &other.to_string(), None)
        .await
        .unwrap();
    let legacy_direct_id: i64 = sqlx::query_scalar(
        "INSERT INTO direct_messages (conversation_id, author_id, author_name, body)
             VALUES ($1, $2, 'Legacy', 'legacy direct') RETURNING id",
    )
    .bind(Uuid::parse_str(&conversation.id).unwrap())
    .bind(author)
    .fetch_one(&store.0)
    .await
    .unwrap();
    let history = store
        .direct_history(author, &conversation.id, None, None)
        .await
        .unwrap();
    let legacy_direct = history
        .messages
        .iter()
        .find(|message| message.id == legacy_direct_id)
        .expect("legacy direct message");
    assert!(legacy_direct.reply_to.is_none());
}

#[tokio::test]
async fn message_mutations_enforce_channel_permissions_and_release_storage() {
    use super::AttachmentTarget;
    use voice_protocol::{ChannelKind, LinkPreview};

    let Some(store) = test_store().await else {
        return;
    };
    let author = direct_member(&store, "muta").await;
    let reader = direct_member(&store, "mutb").await;
    let admin = direct_member(&store, "mutc").await;
    let removed = direct_member(&store, "mutd").await;
    store.set_admin_by_id(admin, true).await.unwrap();
    store.remove_member(removed).await.unwrap();
    let channel = store
        .create_channel(&unique_name("mutate"), ChannelKind::Text)
        .await
        .unwrap();
    let channel_id = channel.id.parse().unwrap();
    let draft = store
        .create_attachment_draft(
            author,
            AttachmentTarget::Channel(channel.id.clone()),
            test_upload(b"test"),
            1 << 40,
        )
        .await
        .unwrap();
    let send_id = Uuid::new_v4().to_string();
    let first = store
        .send_text(
            author,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "First".into(),
            None,
            &[reader.to_string()],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let target = store
        .send_text(
            author,
            &channel.id,
            &send_id,
            "Original".into(),
            Some(first.id),
            &[reader.to_string()],
            &[draft.id.clone()],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    for actor in [reader, admin] {
        assert!(
            rejected_message(
                store
                    .edit_text(actor, &channel.id, target.id, "Unowned".into(), &[], None)
                    .await
            )
            .contains("own")
        );
    }
    assert!(
        rejected_message(
            store
                .delete_text(reader, &channel.id, target.id, None)
                .await
        )
        .contains("author")
    );
    assert!(matches!(
        store
            .edit_text(removed, &channel.id, target.id, "Removed".into(), &[], None)
            .await,
        Err(TextError::MembershipRemoved)
    ));
    assert!(matches!(
        store
            .delete_text(removed, &channel.id, target.id, None)
            .await,
        Err(TextError::MembershipRemoved)
    ));
    assert!(
        rejected_message(
            store
                .edit_text(author, &channel.id, first.id, " ".into(), &[], None)
                .await
        )
        .contains("Enter a message")
    );
    assert!(
        rejected_message(
            store
                .edit_text(author, &channel.id, target.id, "\u{000c}".into(), &[], None)
                .await
        )
        .contains("control characters")
    );
    assert!(
        rejected_message(
            store
                .edit_text(
                    author,
                    &channel.id,
                    target.id,
                    "é".repeat(524_289),
                    &[],
                    None
                )
                .await
        )
        .contains("1048576")
    );
    let mentions = [
        admin.to_string(),
        admin.to_string(),
        removed.to_string(),
        author.to_string(),
    ];
    let edited = store
        .edit_text(
            author,
            &channel.id,
            target.id,
            String::new(),
            &mentions,
            None,
        )
        .await
        .unwrap();
    assert_eq!(edited.id, target.id);
    assert_eq!(edited.sent_at_unix_ms, target.sent_at_unix_ms);
    assert_eq!(edited.author_id, target.author_id);
    assert_eq!(edited.reply_to, target.reply_to);
    assert_eq!(edited.attachments, target.attachments);
    assert_eq!(edited.mentions, [admin.to_string()]);
    assert!(edited.body.is_empty());
    assert!(edited.edited_at_unix_ms.is_some());
    let latest = store
        .edit_text(
            author,
            &channel.id,
            target.id,
            "Latest".into(),
            &mentions,
            None,
        )
        .await
        .unwrap();
    assert!(latest.edited_at_unix_ms > edited.edited_at_unix_ms);

    let reply = store
        .send_text(
            reader,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "Reply".into(),
            Some(target.id),
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply.reply_to.unwrap().excerpt, "Latest");
    let summary = store
        .channel_summary(reader, channel_id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(summary.latest_message_id, Some(target.id));
    assert_eq!(summary.latest_mention_id, Some(first.id));

    let preview = LinkPreview {
        url: "https://example.com/".into(),
        domain: "example.com".into(),
        title: "Test".into(),
    };
    assert!(
        store
            .save_text_preview(
                target.id,
                channel_id,
                &preview,
                latest.edited_at_unix_ms,
                None
            )
            .await
            .unwrap()
    );
    let draft_id: Uuid = draft.id.parse().unwrap();
    let stored_bytes = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT COALESCE(SUM(byte_size), 0)::bigint FROM attachments WHERE id = $1",
        )
        .bind(draft_id)
        .fetch_one(&store.0)
    };
    assert_eq!(stored_bytes().await.unwrap(), 4);

    store.set_channel_archived(channel_id, true).await.unwrap();
    assert!(
        rejected_message(
            store
                .edit_text(author, &channel.id, target.id, "Archived".into(), &[], None)
                .await
        )
        .contains("archived")
    );
    store
        .delete_text(admin, &channel.id, target.id, None)
        .await
        .unwrap();
    store
        .delete_text(admin, &channel.id, target.id, None)
        .await
        .unwrap();
    assert!(
        store
            .send_text(
                author,
                &channel.id,
                &send_id,
                "Retry".into(),
                None,
                &[],
                &[],
                None
            )
            .await
            .unwrap()
            .is_none()
    );
    let page = store
        .text_history(reader, &channel.id, None, None)
        .await
        .unwrap();
    assert!(!page.messages.iter().any(|message| message.id == target.id));
    assert!(
        page.messages
            .iter()
            .find(|message| message.id == reply.id)
            .unwrap()
            .reply_to
            .is_none()
    );
    let summary = store
        .channel_summary(reader, channel_id, None)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(summary.latest_message_id, Some(first.id));
    assert_eq!(summary.latest_mention_id, Some(first.id));
    assert!(
        store
            .live_text_preview(reader, target.id, channel_id, None)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .fetch_attachment(reader, draft_id, None)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(stored_bytes().await.unwrap(), 0);
    store
        .delete_text(author, &channel.id, first.id, None)
        .await
        .unwrap();
}
#[tokio::test]
async fn message_search_scopes_retention_archives_and_literal_queries() {
    use uuid::Uuid;
    use voice_protocol::ChannelKind;

    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "srcha").await;
    let b = direct_member(&store, "srchb").await;
    let c = direct_member(&store, "srchc").await;
    let channel = store
        .create_channel(&unique_name("search"), ChannelKind::Text)
        .await
        .unwrap();
    let token = Uuid::new_v4().simple().to_string();
    let channel_body = format!("{token} channel hit");
    let first = store
        .send_text(
            a,
            &channel.id,
            &Uuid::new_v4().to_string(),
            channel_body.clone(),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();

    let hits = store
        .search_messages(a, &format!("  {}  ", token.to_uppercase()), Some(7))
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.channel_id.as_deref(), Some(channel.id.as_str()));
    assert_eq!(hit.conversation_id, None);
    assert_eq!(hit.message_id, first.id);
    assert_eq!(hit.author_id, a.to_string());
    assert!(!hit.author_name.is_empty());
    assert_eq!(hit.body, channel_body);
    assert!(hit.sent_at_unix_ms.is_some());

    // Direct hits are scoped to conversation participants.
    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let dm_token = Uuid::new_v4().simple().to_string();
    let dm = store
        .send_direct(
            b,
            &ab.id,
            &Uuid::new_v4().to_string(),
            format!("{dm_token} direct hit"),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let dm_hits = store.search_messages(a, &dm_token, Some(7)).await.unwrap();
    assert_eq!(dm_hits.len(), 1);
    assert_eq!(dm_hits[0].channel_id, None);
    assert_eq!(dm_hits[0].conversation_id.as_deref(), Some(ab.id.as_str()));
    assert_eq!(dm_hits[0].message_id, dm.id);
    assert_eq!(dm_hits[0].author_id, b.to_string());
    assert!(
        store
            .search_messages(c, &dm_token, Some(7))
            .await
            .unwrap()
            .is_empty()
    );

    // Expired messages are omitted under retention.
    let expired_token = Uuid::new_v4().simple().to_string();
    let expired = store
        .send_text(
            a,
            &channel.id,
            &Uuid::new_v4().to_string(),
            format!("{expired_token} expired"),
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
    .bind(expired.id)
    .execute(&store.0)
    .await
    .unwrap();
    assert!(
        store
            .search_messages(a, &expired_token, Some(7))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .search_messages(a, &expired_token, None)
            .await
            .unwrap()
            .len(),
        1
    );

    // Archived channels remain searchable.
    let archived = store
        .create_channel(&unique_name("searcharch"), ChannelKind::Text)
        .await
        .unwrap();
    let archived_token = Uuid::new_v4().simple().to_string();
    store
        .send_text(
            a,
            &archived.id,
            &Uuid::new_v4().to_string(),
            format!("{archived_token} archived hit"),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    store
        .set_channel_archived(Uuid::parse_str(&archived.id).unwrap(), true)
        .await
        .unwrap();
    let archived_hits = store
        .search_messages(a, &archived_token, Some(7))
        .await
        .unwrap();
    assert_eq!(archived_hits.len(), 1);
    assert_eq!(
        archived_hits[0].channel_id.as_deref(),
        Some(archived.id.as_str())
    );

    // Percent signs in queries are literal, not LIKE wildcards.
    let pct_token = Uuid::new_v4().simple().to_string();
    let pct_hit = store
        .send_text(
            a,
            &channel.id,
            &Uuid::new_v4().to_string(),
            format!("{pct_token} 50% done"),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    store
        .send_text(
            a,
            &channel.id,
            &Uuid::new_v4().to_string(),
            format!("{pct_token} 50 done"),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let pct_hits = store
        .search_messages(a, &format!("{pct_token} 50%"), Some(7))
        .await
        .unwrap();
    assert_eq!(
        pct_hits
            .iter()
            .map(|hit| hit.message_id)
            .collect::<Vec<_>>(),
        vec![pct_hit.id]
    );

    // Deleted messages are not returned, and bodies are capped at 240 chars.
    let deleted_token = Uuid::new_v4().simple().to_string();
    let deleted = store
        .send_text(
            a,
            &channel.id,
            &Uuid::new_v4().to_string(),
            format!("{deleted_token} deleted"),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    store
        .delete_text(a, &channel.id, deleted.id, None)
        .await
        .unwrap();
    assert!(
        store
            .search_messages(a, &deleted_token, Some(7))
            .await
            .unwrap()
            .is_empty()
    );
    let long_token = Uuid::new_v4().simple().to_string();
    store
        .send_text(
            a,
            &channel.id,
            &Uuid::new_v4().to_string(),
            format!("{long_token} {}", "x".repeat(300)),
            None,
            &[],
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let long_hits = store
        .search_messages(a, &long_token, Some(7))
        .await
        .unwrap();
    assert_eq!(long_hits.len(), 1);
    assert_eq!(long_hits[0].body.chars().count(), 240);

    // Combined results are capped at 50, newest first.
    let cap_token = Uuid::new_v4().simple().to_string();
    let mut cap_ids = Vec::new();
    for page in 0..52 {
        cap_ids.push(
            store
                .send_text(
                    a,
                    &channel.id,
                    &Uuid::new_v4().to_string(),
                    format!("{cap_token} {page}"),
                    None,
                    &[],
                    &[],
                    None,
                )
                .await
                .unwrap()
                .unwrap()
                .id,
        );
    }
    let cap_hits = store.search_messages(a, &cap_token, Some(7)).await.unwrap();
    assert_eq!(cap_hits.len(), 50);
    assert_eq!(
        cap_hits
            .iter()
            .map(|hit| hit.message_id)
            .collect::<Vec<_>>(),
        cap_ids[2..].iter().rev().copied().collect::<Vec<_>>()
    );

    // Empty, oversized, and removed-member searches are rejected.
    assert!(matches!(
        store.search_messages(a, "   ", None).await,
        Err(TextError::Rejected(_))
    ));
    let oversized = "q".repeat(201);
    assert!(matches!(
        store.search_messages(a, &oversized, None).await,
        Err(TextError::Rejected(_))
    ));
    store.remove_member(b).await.unwrap();
    assert!(matches!(
        store.search_messages(b, &token, None).await,
        Err(TextError::MembershipRemoved)
    ));
}
