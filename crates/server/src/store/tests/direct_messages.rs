use super::*;

#[tokio::test]
async fn direct_conversations_are_unique_per_pair_and_reject_self() {
    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "dma").await;
    let b = direct_member(&store, "dmb").await;
    let c = direct_member(&store, "dmc").await;
    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let ba = store
        .open_direct_conversation(b, &a.to_string(), None)
        .await
        .unwrap();
    assert_eq!(ab.id, ba.id, "opening either direction reuses the pair");
    assert_eq!(ab.member.id, b.to_string());
    assert_eq!(ba.member.id, a.to_string());
    assert!(ab.available && ab.last_message.is_none());

    let ac = store
        .open_direct_conversation(a, &c.to_string(), None)
        .await
        .unwrap();
    assert_ne!(ab.id, ac.id);
    assert!(matches!(
        store
            .open_direct_conversation(a, &a.to_string(), None)
            .await,
        Err(TextError::Rejected(_))
    ));
    assert!(matches!(
        store.open_direct_conversation(a, "not-a-uuid", None).await,
        Err(TextError::Rejected(_))
    ));
}

#[tokio::test]
async fn direct_messages_are_participant_only_and_scoped_in_lists() {
    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "dma").await;
    let b = direct_member(&store, "dmb").await;
    let c = direct_member(&store, "dmc").await;
    let d = direct_member(&store, "dmd").await;
    assert!(matches!(
        store.set_admin_by_id(a, true).await.unwrap(),
        super::AdminOutcome::Done
    ));

    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let send_id = uuid::Uuid::new_v4().to_string();
    let first = store
        .send_direct(a, &ab.id, &send_id, "hello".into(), None, &[], None)
        .await
        .unwrap()
        .expect("sent");
    assert_eq!(first.body, "hello");
    // Retrying the same send id is idempotent.
    let retried = store
        .send_direct(a, &ab.id, &send_id, "hello".into(), None, &[], None)
        .await
        .unwrap()
        .expect("retained");
    assert_eq!(retried.id, first.id);

    let reply = store
        .send_direct(
            b,
            &ab.id,
            &uuid::Uuid::new_v4().to_string(),
            "reply".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("sent");
    let page = store.direct_history(b, &ab.id, None, None).await.unwrap();
    let bodies: Vec<_> = page.messages.iter().map(|m| m.body.as_str()).collect();
    assert_eq!(bodies, ["hello", "reply"]);

    let list_a = store.direct_conversations(a, None).await.unwrap();
    assert_eq!(list_a.len(), 1);
    assert_eq!(list_a[0].id, ab.id);
    assert_eq!(list_a[0].member.id, b.to_string());
    let preview = list_a[0].last_message.as_ref().expect("preview");
    assert_eq!(preview.body, "reply");
    assert!(preview.sent_at_unix_ms.is_some());
    let list_b = store.direct_conversations(b, None).await.unwrap();
    assert_eq!(list_b[0].member.id, a.to_string());
    assert_eq!(
        list_b[0].last_message.as_ref().map(|m| m.body.as_str()),
        Some("reply")
    );
    assert!(
        store
            .direct_conversations(c, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .direct_conversations(d, None)
            .await
            .unwrap()
            .is_empty()
    );

    // B-C conversation: admin A is a third party and gets the same
    // rejection as outsider D (and as a missing conversation id).
    let bc = store
        .open_direct_conversation(b, &c.to_string(), None)
        .await
        .unwrap();
    let from_admin = rejected_message(store.direct_history(a, &bc.id, None, None).await);
    let from_outsider = rejected_message(store.direct_history(d, &bc.id, None, None).await);
    let from_missing = rejected_message(
        store
            .direct_history(d, &uuid::Uuid::new_v4().to_string(), None, None)
            .await,
    );
    assert_eq!(from_admin, from_outsider);
    assert_eq!(from_admin, from_missing);
    let send_admin = rejected_message(
        store
            .send_direct(
                a,
                &bc.id,
                &uuid::Uuid::new_v4().to_string(),
                "peek".into(),
                None,
                &[],
                None,
            )
            .await,
    );
    let send_outsider = rejected_message(
        store
            .send_direct(
                d,
                &bc.id,
                &uuid::Uuid::new_v4().to_string(),
                "peek".into(),
                None,
                &[],
                None,
            )
            .await,
    );
    assert_eq!(send_admin, send_outsider);
    assert!(
        store
            .direct_conversations(a, None)
            .await
            .unwrap()
            .iter()
            .all(|conversation| conversation.id != bc.id)
    );
    store
        .send_direct(
            c,
            &bc.id,
            &uuid::Uuid::new_v4().to_string(),
            "private".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        store
            .direct_history(b, &bc.id, None, None)
            .await
            .unwrap()
            .messages
            .len(),
        1
    );
    assert_eq!(reply.author_id, b.to_string());

    // Latest-page history is ordered oldest-to-newest with cursor paging.
    for index in 0..52 {
        store
            .send_direct(
                a,
                &ab.id,
                &uuid::Uuid::new_v4().to_string(),
                format!("page {index}"),
                None,
                &[],
                None,
            )
            .await
            .unwrap();
    }
    let latest = store.direct_history(b, &ab.id, None, None).await.unwrap();
    assert_eq!(latest.messages.len(), 50);
    assert!(latest.has_more);
    assert_eq!(latest.messages.first().unwrap().body, "page 2");
    assert_eq!(latest.messages.last().unwrap().body, "page 51");
    let older = store
        .direct_history(b, &ab.id, Some(latest.messages[0].id), None)
        .await
        .unwrap();
    assert!(!older.has_more);
    assert_eq!(
        older
            .messages
            .iter()
            .map(|m| m.body.as_str())
            .collect::<Vec<_>>(),
        ["hello", "reply", "page 0", "page 1"]
    );
}

#[tokio::test]
async fn removed_members_lose_access_but_remaining_history_stays_readable() {
    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "dma").await;
    let b = direct_member(&store, "dmb").await;
    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    store
        .send_direct(
            a,
            &ab.id,
            &uuid::Uuid::new_v4().to_string(),
            "kept".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap();
    assert!(store.remove_member(b).await.unwrap());

    let list = store.direct_conversations(a, None).await.unwrap();
    let conversation = list
        .iter()
        .find(|conversation| conversation.id == ab.id)
        .expect("conversation remains listed");
    assert!(!conversation.available);
    assert_eq!(conversation.member.id, b.to_string());
    assert_eq!(
        conversation.last_message.as_ref().map(|m| m.body.as_str()),
        Some("kept")
    );
    let history = store.direct_history(a, &ab.id, None, None).await.unwrap();
    assert_eq!(history.messages.len(), 1);
    assert_eq!(history.messages[0].body, "kept");
    let message = rejected_message(
        store
            .send_direct(
                a,
                &ab.id,
                &uuid::Uuid::new_v4().to_string(),
                "blocked".into(),
                None,
                &[],
                None,
            )
            .await,
    );
    assert!(message.contains("no longer available"));
    assert!(matches!(
        store
            .open_direct_conversation(a, &b.to_string(), None)
            .await,
        Err(TextError::Rejected(_))
    ));

    assert!(matches!(
        store.direct_conversations(b, None).await,
        Err(TextError::MembershipRemoved)
    ));
    assert!(matches!(
        store.direct_history(b, &ab.id, None, None).await,
        Err(TextError::MembershipRemoved)
    ));
    assert!(matches!(
        store
            .send_direct(
                b,
                &ab.id,
                &uuid::Uuid::new_v4().to_string(),
                "gone".into(),
                None,
                &[],
                None
            )
            .await,
        Err(TextError::MembershipRemoved)
    ));
    assert!(matches!(
        store
            .open_direct_conversation(b, &a.to_string(), None)
            .await,
        Err(TextError::MembershipRemoved)
    ));
}

#[tokio::test]
async fn reciprocal_direct_sends_run_concurrently() {
    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "dma").await;
    let b = direct_member(&store, "dmb").await;
    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    for index in 0..12 {
        let send_a = uuid::Uuid::new_v4().to_string();
        let send_b = uuid::Uuid::new_v4().to_string();
        let (from_a, from_b) = tokio::join!(
            store.send_direct(a, &ab.id, &send_a, format!("a{index}"), None, &[], None),
            store.send_direct(b, &ab.id, &send_b, format!("b{index}"), None, &[], None)
        );
        assert!(from_a.is_ok() && from_b.is_ok());
    }
    assert_eq!(
        store
            .direct_history(a, &ab.id, None, None)
            .await
            .unwrap()
            .messages
            .len(),
        24
    );
}

#[tokio::test]
async fn concurrent_direct_retries_share_one_message_and_receipt() {
    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "dra").await;
    let b = direct_member(&store, "drb").await;
    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let send_id = uuid::Uuid::new_v4().to_string();
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let store = store.clone();
        let conversation_id = ab.id.clone();
        let send_id = send_id.clone();
        tasks.push(tokio::spawn(async move {
            store
                .send_direct(
                    a,
                    &conversation_id,
                    &send_id,
                    "retry".into(),
                    None,
                    &[],
                    None,
                )
                .await
        }));
    }
    let mut ids = Vec::new();
    for task in tasks {
        let result = task.await.unwrap().expect("retry succeeds");
        let message = result.expect("retained");
        ids.push(message.id);
    }
    assert!(ids.windows(2).all(|pair| pair[0] == pair[1]));
    let page = store.direct_history(a, &ab.id, None, None).await.unwrap();
    assert_eq!(
        page.messages
            .iter()
            .filter(|message| message.body == "retry")
            .count(),
        1
    );
}

#[tokio::test]
async fn direct_replies_are_scoped_to_conversation_and_retained_target() {
    use uuid::Uuid;

    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "dra").await;
    let b = direct_member(&store, "drb").await;
    let c = direct_member(&store, "drc").await;
    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let ac = store
        .open_direct_conversation(a, &c.to_string(), None)
        .await
        .unwrap();

    let original = store
        .send_direct(
            a,
            &ab.id,
            &Uuid::new_v4().to_string(),
            "  first\n dm   message ".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("original");
    let reply = store
        .send_direct(
            b,
            &ab.id,
            &Uuid::new_v4().to_string(),
            "response".into(),
            Some(original.id),
            &[],
            None,
        )
        .await
        .unwrap()
        .expect("reply");
    let preview = reply.reply_to.as_ref().expect("reply preview");
    assert_eq!(preview.id, original.id);
    assert_eq!(preview.author_id, a.to_string());
    assert_eq!(preview.excerpt, "first dm message");

    let history = store.direct_history(a, &ab.id, None, None).await.unwrap();
    let stored = history
        .messages
        .iter()
        .find(|message| message.id == reply.id)
        .expect("reply in history");
    assert_eq!(
        stored.reply_to.as_ref().map(|preview| preview.id),
        Some(original.id)
    );
    let list = store.direct_conversations(a, None).await.unwrap();
    let conversation = list
        .iter()
        .find(|conversation| conversation.id == ab.id)
        .expect("conversation");
    assert_eq!(
        conversation
            .last_message
            .as_ref()
            .and_then(|message| message.reply_to.as_ref())
            .map(|preview| preview.id),
        Some(original.id)
    );

    let cross = rejected_message(
        store
            .send_direct(
                a,
                &ac.id,
                &Uuid::new_v4().to_string(),
                "bad".into(),
                Some(original.id),
                &[],
                None,
            )
            .await,
    );
    assert!(cross.contains("reply target"));
    let missing = rejected_message(
        store
            .send_direct(
                a,
                &ab.id,
                &Uuid::new_v4().to_string(),
                "bad".into(),
                Some(original.id + 1_000_000_000),
                &[],
                None,
            )
            .await,
    );
    assert!(missing.contains("reply target"));

    sqlx::query(
        "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(original.id)
    .execute(&store.0)
    .await
    .unwrap();
    let cutoff = store
        .direct_history(a, &ab.id, None, Some(7))
        .await
        .unwrap();
    let reply_cutoff = cutoff
        .messages
        .iter()
        .find(|message| message.id == reply.id)
        .expect("reply remains");
    assert!(reply_cutoff.reply_to.is_none());
    let conversation_id = ab.id.parse().unwrap();
    for live in [
        store
            .live_direct_message(a, conversation_id, reply.id, Some(7))
            .await
            .unwrap()
            .expect("retained live reply"),
        store
            .live_direct_last_message(a, conversation_id, Some(7))
            .await
            .unwrap()
            .expect("participant can read latest live message")
            .expect("latest live reply"),
    ] {
        assert_eq!(live.id, reply.id);
        assert!(live.reply_to.is_none());
        assert!(live.expires_in_ms.is_some_and(|ms| ms > 0));
    }
    let cutoff_list = store.direct_conversations(a, Some(7)).await.unwrap();
    let conversation_cutoff = cutoff_list
        .iter()
        .find(|conversation| conversation.id == ab.id)
        .expect("conversation remains");
    assert!(
        conversation_cutoff
            .last_message
            .as_ref()
            .is_some_and(|message| message.reply_to.is_none())
    );
    let expired = rejected_message(
        store
            .send_direct(
                a,
                &ab.id,
                &Uuid::new_v4().to_string(),
                "expired target".into(),
                Some(original.id),
                &[],
                Some(7),
            )
            .await,
    );
    assert!(expired.contains("reply target"));

    store.prune_text(7).await.unwrap();
    let after_delete = store.direct_history(a, &ab.id, None, None).await.unwrap();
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
}

#[tokio::test]
async fn message_mutations_enforce_direct_participants_and_retention() {
    use super::AttachmentTarget;

    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "mdira").await;
    let b = direct_member(&store, "mdirb").await;
    let admin = direct_member(&store, "mdirc").await;
    store.set_admin_by_id(admin, true).await.unwrap();
    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let ac = store
        .open_direct_conversation(a, &admin.to_string(), None)
        .await
        .unwrap();
    let first = store
        .send_direct(
            a,
            &ab.id,
            &Uuid::new_v4().to_string(),
            "First".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let draft = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Direct(ab.id.clone()),
            test_upload(b"dm"),
            1 << 40,
        )
        .await
        .unwrap();
    let send_id = Uuid::new_v4().to_string();
    let target = store
        .send_direct(
            a,
            &ab.id,
            &send_id,
            "Original".into(),
            Some(first.id),
            &[draft.id.clone()],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let admin_chat = store
        .send_direct(
            a,
            &ac.id,
            &Uuid::new_v4().to_string(),
            "No admin override".into(),
            None,
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(
        rejected_message(
            store
                .edit_direct(admin, &ac.id, admin_chat.id, "Unowned".into(), None)
                .await
        )
        .contains("own")
    );
    assert!(
        rejected_message(
            store
                .delete_direct(admin, &ac.id, admin_chat.id, None)
                .await
        )
        .contains("own")
    );
    for actor in [b, admin] {
        assert!(matches!(
            store
                .edit_direct(actor, &ab.id, target.id, "Unowned".into(), None)
                .await,
            Err(TextError::Rejected(_))
        ));
        assert!(matches!(
            store.delete_direct(actor, &ab.id, target.id, None).await,
            Err(TextError::Rejected(_))
        ));
    }
    assert!(matches!(
        store
            .edit_direct(a, &ac.id, target.id, "Wrong chat".into(), None)
            .await,
        Err(TextError::Rejected(_))
    ));
    store
        .delete_direct(a, &ac.id, target.id, None)
        .await
        .unwrap();
    assert!(
        rejected_message(
            store
                .edit_direct(a, &ab.id, first.id, String::new(), None)
                .await
        )
        .contains("Enter a message")
    );
    assert!(
        rejected_message(
            store
                .edit_direct(a, &ab.id, target.id, "\0".into(), None)
                .await
        )
        .contains("control characters")
    );
    let edited = store
        .edit_direct(a, &ab.id, target.id, String::new(), None)
        .await
        .unwrap();
    assert_eq!(edited.sent_at_unix_ms, target.sent_at_unix_ms);
    assert_eq!(edited.reply_to, target.reply_to);
    assert_eq!(edited.attachments, target.attachments);
    let list = store.direct_conversations(b, None).await.unwrap();
    let last = list
        .iter()
        .find(|conversation| conversation.id == ab.id)
        .unwrap()
        .last_message
        .as_ref()
        .unwrap();
    assert_eq!(last.id, target.id);
    assert!(last.body.is_empty());
    assert_eq!(last.edited_at_unix_ms, edited.edited_at_unix_ms);

    let reply = store
        .send_direct(
            b,
            &ab.id,
            &Uuid::new_v4().to_string(),
            "Reply".into(),
            Some(target.id),
            &[],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    store
        .delete_direct(a, &ab.id, target.id, None)
        .await
        .unwrap();
    store
        .delete_direct(a, &ab.id, target.id, None)
        .await
        .unwrap();
    assert!(
        store
            .send_direct(a, &ab.id, &send_id, "Retry".into(), None, &[], None)
            .await
            .unwrap()
            .is_none()
    );
    let messages = store
        .direct_history(b, &ab.id, None, None)
        .await
        .unwrap()
        .messages;
    assert_eq!(
        messages
            .iter()
            .map(|message| message.id)
            .collect::<Vec<_>>(),
        [first.id, reply.id]
    );
    assert!(messages[1].reply_to.is_none());
    assert!(
        store
            .fetch_attachment(b, draft.id.parse().unwrap(), None)
            .await
            .unwrap()
            .is_none()
    );

    sqlx::query("UPDATE direct_messages SET created_at = now() - interval '2 days' WHERE id = $1")
        .bind(first.id)
        .execute(&store.0)
        .await
        .unwrap();
    assert!(matches!(
        store
            .edit_direct(a, &ab.id, first.id, "Expired".into(), Some(1))
            .await,
        Err(TextError::Rejected(_))
    ));
    store
        .delete_direct(a, &ab.id, first.id, Some(1))
        .await
        .unwrap();
    assert_eq!(
        store
            .direct_history(a, &ab.id, None, Some(1))
            .await
            .unwrap()
            .messages[0]
            .id,
        reply.id
    );
    store.remove_member(b).await.unwrap();
    let conversation_id = ab.id.parse().unwrap();
    assert!(
        store
            .live_direct_message(a, conversation_id, reply.id, None)
            .await
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        store
            .live_direct_message(b, conversation_id, reply.id, None)
            .await,
        Err(TextError::MembershipRemoved)
    ));
    assert!(matches!(
        store
            .edit_direct(a, &ab.id, first.id, "Unavailable".into(), None)
            .await,
        Err(TextError::Rejected(_))
    ));
    assert!(matches!(
        store.delete_direct(a, &ab.id, first.id, None).await,
        Err(TextError::Rejected(_))
    ));
    assert!(matches!(
        store.delete_direct(b, &ab.id, reply.id, None).await,
        Err(TextError::MembershipRemoved)
    ));
}
