use super::*;

async fn active_attachment_storage(store: &Store) -> i64 {
    sqlx::query_scalar(
        "SELECT COALESCE(SUM(byte_size), 0)::bigint FROM attachments
             WHERE NOT (text_message_id IS NULL AND direct_message_id IS NULL
                        AND created_at <= statement_timestamp() - interval '1 hour')",
    )
    .fetch_one(&store.0)
    .await
    .unwrap()
}

async fn remove_attachment(store: &Store, id: &str) {
    sqlx::query("DELETE FROM attachments WHERE id = $1")
        .bind(Uuid::parse_str(id).unwrap())
        .execute(&store.0)
        .await
        .unwrap();
}

#[tokio::test]
async fn attachments_are_scoped_attached_once_and_fetched_by_active_members() {
    use super::{AttachmentTarget, UploadError};
    use voice_protocol::{AttachmentKind, ChannelKind};

    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "atta").await;
    let b = direct_member(&store, "attb").await;
    let c = direct_member(&store, "attc").await;
    let removed = direct_member(&store, "attd").await;
    assert!(store.remove_member(removed).await.unwrap());
    let channel_one = store
        .create_channel(&unique_name("attach1"), ChannelKind::Text)
        .await
        .unwrap();
    let channel_two = store
        .create_channel(&unique_name("attach2"), ChannelKind::Text)
        .await
        .unwrap();
    let huge_quota = 1_u64 << 40;

    let draft = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Channel(channel_one.id.clone()),
            test_upload(b"attachment-one"),
            huge_quota,
        )
        .await
        .unwrap();
    assert_eq!(draft.kind, AttachmentKind::Image);
    assert_eq!(draft.name, "photo.png");
    assert_eq!(draft.media_type, "image/png");
    assert_eq!(draft.size_bytes, 14);
    assert_eq!(draft.width, Some(1));
    assert_eq!(draft.height, Some(1));
    let draft_id = Uuid::parse_str(&draft.id).unwrap();
    assert!(
        store
            .fetch_attachment(a, draft_id, None)
            .await
            .unwrap()
            .is_none()
    );

    // Drafts belong to their uploader and target.
    let stolen = store
        .send_text(
            b,
            &channel_one.id,
            &Uuid::new_v4().to_string(),
            "stolen".into(),
            None,
            &[],
            &[draft.id.clone()],
            None,
        )
        .await;
    assert!(matches!(stolen, Err(TextError::Rejected(_))));
    let wrong_channel = store
        .send_text(
            a,
            &channel_two.id,
            &Uuid::new_v4().to_string(),
            "wrong".into(),
            None,
            &[],
            &[draft.id.clone()],
            None,
        )
        .await;
    assert!(matches!(wrong_channel, Err(TextError::Rejected(_))));

    // Empty bodies need an attachment, and attachment lists are bounded.
    let empty = store
        .send_text(
            a,
            &channel_one.id,
            &Uuid::new_v4().to_string(),
            "   ".into(),
            None,
            &[],
            &[],
            None,
        )
        .await;
    assert!(matches!(empty, Err(TextError::Rejected(_))));
    let duplicate = store
        .send_text(
            a,
            &channel_one.id,
            &Uuid::new_v4().to_string(),
            "dupe".into(),
            None,
            &[],
            &[draft.id.clone(), draft.id.clone()],
            None,
        )
        .await;
    assert!(matches!(duplicate, Err(TextError::Rejected(_))));
    let too_many = (0..5)
        .map(|_| Uuid::new_v4().to_string())
        .collect::<Vec<_>>();
    let too_many = store
        .send_text(
            a,
            &channel_one.id,
            &Uuid::new_v4().to_string(),
            "many".into(),
            None,
            &[],
            &too_many,
            None,
        )
        .await;
    assert!(matches!(too_many, Err(TextError::Rejected(_))));

    let send_id = Uuid::new_v4().to_string();
    let message = store
        .send_text(
            a,
            &channel_one.id,
            &send_id,
            String::new(),
            None,
            &[],
            &[draft.id.clone()],
            None,
        )
        .await
        .unwrap()
        .expect("attachment message");
    assert!(message.body.is_empty());
    assert_eq!(message.attachments.len(), 1);
    assert_eq!(message.attachments[0].id, draft.id);
    assert_eq!(
        message.attachments[0].url,
        format!("/v1/attachments/{}", draft.id)
    );
    let fetched = store
        .fetch_attachment(b, draft_id, None)
        .await
        .unwrap()
        .expect("channel member can fetch");
    assert_eq!(fetched.media_type, "image/png");
    assert_eq!(fetched.data, b"attachment-one");
    assert_eq!(fetched.content_hash, "a".repeat(64));
    assert!(
        store
            .fetch_attachment(removed, draft_id, None)
            .await
            .unwrap()
            .is_none()
    );

    // Retrying the same send returns the retained message without
    // attaching the draft twice.
    let retried = store
        .send_text(
            a,
            &channel_one.id,
            &send_id,
            String::new(),
            None,
            &[],
            &[draft.id.clone()],
            None,
        )
        .await
        .unwrap()
        .expect("retained attachment message");
    assert_eq!(retried.id, message.id);
    assert_eq!(retried.attachments, message.attachments);
    let linked: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM attachments WHERE text_message_id = $1")
            .bind(message.id)
            .fetch_one(&store.0)
            .await
            .unwrap();
    assert_eq!(linked, 1);
    let reused = store
        .send_text(
            a,
            &channel_one.id,
            &Uuid::new_v4().to_string(),
            "again".into(),
            None,
            &[],
            &[draft.id.clone()],
            None,
        )
        .await;
    assert!(matches!(reused, Err(TextError::Rejected(_))));

    // Archived channels reject uploads and sends but keep retained
    // attachments readable.
    let archived_draft = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Channel(channel_one.id.clone()),
            test_upload(b"pending-before-archive"),
            huge_quota,
        )
        .await
        .unwrap();
    assert!(
        store
            .set_channel_archived(Uuid::parse_str(&channel_one.id).unwrap(), true)
            .await
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel_one.id.clone()),
                test_upload(b"after-archive"),
                huge_quota
            )
            .await,
        Err(UploadError::ChannelArchived)
    ));
    let archived_send = store
        .send_text(
            a,
            &channel_one.id,
            &Uuid::new_v4().to_string(),
            "archived".into(),
            None,
            &[],
            &[archived_draft.id],
            None,
        )
        .await;
    assert!(matches!(archived_send, Err(TextError::Rejected(_))));
    assert!(
        store
            .fetch_attachment(b, draft_id, None)
            .await
            .unwrap()
            .is_some()
    );
    assert!(matches!(
        store
            .create_attachment_draft(
                removed,
                AttachmentTarget::Channel(channel_two.id),
                test_upload(b"removed"),
                huge_quota
            )
            .await,
        Err(UploadError::MembershipRemoved)
    ));

    // Direct-message drafts are bound to one participant pair.
    let ab = store
        .open_direct_conversation(a, &b.to_string(), None)
        .await
        .unwrap();
    let ac = store
        .open_direct_conversation(a, &c.to_string(), None)
        .await
        .unwrap();
    let direct_draft = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Direct(ab.id.clone()),
            test_upload(b"direct-attachment"),
            huge_quota,
        )
        .await
        .unwrap();
    let direct_id = Uuid::parse_str(&direct_draft.id).unwrap();
    assert!(
        store
            .fetch_attachment(a, direct_id, None)
            .await
            .unwrap()
            .is_none()
    );
    let wrong_conversation = store
        .send_direct(
            a,
            &ac.id,
            &Uuid::new_v4().to_string(),
            "wrong".into(),
            None,
            &[direct_draft.id.clone()],
            None,
        )
        .await;
    assert!(matches!(wrong_conversation, Err(TextError::Rejected(_))));
    let wrong_uploader = store
        .send_direct(
            b,
            &ab.id,
            &Uuid::new_v4().to_string(),
            "stolen".into(),
            None,
            &[direct_draft.id.clone()],
            None,
        )
        .await;
    assert!(matches!(wrong_uploader, Err(TextError::Rejected(_))));
    let direct_message = store
        .send_direct(
            a,
            &ab.id,
            &Uuid::new_v4().to_string(),
            String::new(),
            None,
            &[direct_draft.id.clone()],
            None,
        )
        .await
        .unwrap()
        .expect("direct attachment message");
    assert_eq!(direct_message.attachments.len(), 1);
    assert_eq!(
        store
            .fetch_attachment(b, direct_id, None)
            .await
            .unwrap()
            .unwrap()
            .data,
        b"direct-attachment"
    );
    assert!(
        store
            .fetch_attachment(c, direct_id, None)
            .await
            .unwrap()
            .is_none()
    );

    let expired_draft = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Direct(ab.id.clone()),
            test_upload(b"expired"),
            huge_quota,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE attachments SET created_at = statement_timestamp() - interval '2 hours'
             WHERE id = $1",
    )
    .bind(Uuid::parse_str(&expired_draft.id).unwrap())
    .execute(&store.0)
    .await
    .unwrap();
    let expired_send = store
        .send_direct(
            a,
            &ab.id,
            &Uuid::new_v4().to_string(),
            "late".into(),
            None,
            &[expired_draft.id.clone()],
            None,
        )
        .await;
    assert!(matches!(expired_send, Err(TextError::Rejected(_))));
    store.prune_expired_attachment_drafts().await.unwrap();
    let expired_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM attachments WHERE id = $1")
            .bind(Uuid::parse_str(&expired_draft.id).unwrap())
            .fetch_one(&store.0)
            .await
            .unwrap();
    assert_eq!(expired_rows, 0);

    // A removed partner blocks new drafts, while the remaining participant
    // can still read retained direct-message attachments.
    assert!(store.remove_member(b).await.unwrap());
    assert!(matches!(
        store
            .create_attachment_draft(
                a,
                AttachmentTarget::Direct(ab.id.clone()),
                test_upload(b"late"),
                huge_quota
            )
            .await,
        Err(UploadError::Rejected(_))
    ));
    assert!(
        store
            .fetch_attachment(b, direct_id, None)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .fetch_attachment(a, direct_id, None)
            .await
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn attachment_quota_counts_pending_and_concurrent_uploads_and_frees_on_retention() {
    use super::AttachmentTarget;
    use voice_protocol::ChannelKind;

    let Some(store) = test_store().await else {
        return;
    };
    let a = direct_member(&store, "quota-a").await;
    let b = direct_member(&store, "quota-b").await;
    let channel = store
        .create_channel(&unique_name("quota"), ChannelKind::Text)
        .await
        .unwrap();
    let baseline = active_attachment_storage(&store).await;

    // Two concurrent uploads compete for the same remaining quota; only
    // one can commit.
    let limit = baseline as u64 + 100;
    let first = store.create_attachment_draft(
        a,
        AttachmentTarget::Channel(channel.id.clone()),
        test_upload(&[1_u8; 60]),
        limit,
    );
    let second = store.create_attachment_draft(
        a,
        AttachmentTarget::Channel(channel.id.clone()),
        test_upload(&[2_u8; 60]),
        limit,
    );
    let (first, second) = tokio::join!(first, second);
    let mut successes = vec![first, second]
        .into_iter()
        .filter_map(|result| result.ok())
        .collect::<Vec<_>>();
    assert_eq!(successes.len(), 1);
    let concurrent = successes.pop().unwrap();
    remove_attachment(&store, &concurrent.id).await;

    // Pending drafts count toward storage and remain counted after attach.
    let baseline = active_attachment_storage(&store).await;
    let limit = baseline as u64 + 100;
    let pending = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Channel(channel.id.clone()),
            test_upload(&[3_u8; 100]),
            limit,
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel.id.clone()),
                test_upload(&[4_u8; 1]),
                limit
            )
            .await,
        Err(super::UploadError::StorageFull)
    ));
    let text_message = store
        .send_text(
            a,
            &channel.id,
            &Uuid::new_v4().to_string(),
            "with file".into(),
            None,
            &[],
            &[pending.id.clone()],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel.id.clone()),
                test_upload(&[5_u8; 1]),
                limit
            )
            .await,
        Err(super::UploadError::StorageFull)
    ));

    // Text retention removes attached bytes and frees quota.
    let text_attachment = Uuid::parse_str(&pending.id).unwrap();
    assert!(
        store
            .fetch_attachment(a, text_attachment, Some(7))
            .await
            .unwrap()
            .is_some()
    );
    sqlx::query(
        "UPDATE text_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(text_message.id)
    .execute(&store.0)
    .await
    .unwrap();
    assert!(
        store
            .fetch_attachment(a, text_attachment, None)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .fetch_attachment(a, text_attachment, Some(7))
            .await
            .unwrap()
            .is_none()
    );
    store.prune_text(7).await.unwrap();
    assert_eq!(active_attachment_storage(&store).await, baseline);
    assert!(
        store
            .fetch_attachment(a, text_attachment, None)
            .await
            .unwrap()
            .is_none()
    );

    // Direct-message retention frees its attachments too.
    let direct_draft = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Direct(
                store
                    .open_direct_conversation(a, &b.to_string(), None)
                    .await
                    .unwrap()
                    .id,
            ),
            test_upload(&[6_u8; 100]),
            limit,
        )
        .await
        .unwrap();
    let conversation = store.direct_conversations(a, None).await.unwrap();
    let direct_message = store
        .send_direct(
            a,
            &conversation[0].id,
            &Uuid::new_v4().to_string(),
            "dm file".into(),
            None,
            &[direct_draft.id.clone()],
            None,
        )
        .await
        .unwrap()
        .unwrap();
    let direct_attachment = Uuid::parse_str(&direct_draft.id).unwrap();
    assert!(
        store
            .fetch_attachment(a, direct_attachment, Some(7))
            .await
            .unwrap()
            .is_some()
    );
    sqlx::query(
        "UPDATE direct_messages SET created_at = statement_timestamp() - interval '10 days'
             WHERE id = $1",
    )
    .bind(direct_message.id)
    .execute(&store.0)
    .await
    .unwrap();
    assert!(
        store
            .fetch_attachment(a, direct_attachment, None)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        store
            .fetch_attachment(a, direct_attachment, Some(7))
            .await
            .unwrap()
            .is_none()
    );
    store.prune_text(7).await.unwrap();
    assert_eq!(active_attachment_storage(&store).await, baseline);
    assert!(
        store
            .fetch_attachment(a, direct_attachment, None)
            .await
            .unwrap()
            .is_none()
    );
    let freed = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Channel(channel.id.clone()),
            test_upload(&[7_u8; 100]),
            limit,
        )
        .await
        .unwrap();
    remove_attachment(&store, &freed.id).await;

    // Expired drafts are excluded from quota even before cleanup.
    let baseline = active_attachment_storage(&store).await;
    let limit = baseline as u64 + 80;
    let expired = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Channel(channel.id.clone()),
            test_upload(&[8_u8; 80]),
            limit,
        )
        .await
        .unwrap();
    sqlx::query(
        "UPDATE attachments SET created_at = statement_timestamp() - interval '2 hours'
             WHERE id = $1",
    )
    .bind(Uuid::parse_str(&expired.id).unwrap())
    .execute(&store.0)
    .await
    .unwrap();
    let fresh = store
        .create_attachment_draft(
            a,
            AttachmentTarget::Channel(channel.id.clone()),
            test_upload(&[9_u8; 80]),
            limit,
        )
        .await
        .unwrap();
    store.prune_expired_attachment_drafts().await.unwrap();
    let expired_rows: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM attachments WHERE id = $1")
            .bind(Uuid::parse_str(&expired.id).unwrap())
            .fetch_one(&store.0)
            .await
            .unwrap();
    assert_eq!(expired_rows, 0);
    remove_attachment(&store, &fresh.id).await;

    // Zero disables uploads entirely.
    assert!(matches!(
        store
            .create_attachment_draft(
                a,
                AttachmentTarget::Channel(channel.id),
                test_upload(b"disabled"),
                0
            )
            .await,
        Err(super::UploadError::StorageDisabled)
    ));
}
