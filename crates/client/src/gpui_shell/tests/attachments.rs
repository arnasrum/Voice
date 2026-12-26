use super::*;

#[test]
fn attachment_only_messages_hide_the_empty_body_bubble() {
    assert!(!message_body_visible("", true));
    assert!(!message_body_visible("   \n", true));
    assert!(message_body_visible("", false));
    assert!(message_body_visible("caption", true));
}

#[gpui::test]
fn attachment_staging_limits_removal_switching_and_archived_rules(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        let home = Home {
            server_name: "Server".into(),
            membership: member("me", "Me"),
            members: vec![member("me", "Me")],
            channels: Vec::new(),
            server_icon: None,
            theme: None,
            upload_max_bytes: 1000,
            message_max_bytes: 4096,
            emotes: Vec::new(),
            channel_summaries: Vec::new(),
        };
        state.upsert_home(
            origin,
            ReadyServer {
                home,
                version: None,
                generation: 4,
            },
            cx,
        );
        assert_eq!(state.servers[0].upload_max_bytes, 1000);
        state.servers[0].channels = vec![
            text_channel("general", "General", false),
            text_channel("random", "Random", false),
            text_channel("archived", "Archived", true),
        ];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            loaded: true,
            ..Conversation::default()
        });
        state.servers[0].chat.direct.conversations = vec![
            conversation("c-bob", member("bob", "Bob"), true, None),
            conversation("c-carol", member("carol", "Carol"), true, None),
        ];

        let png = tiny_attachment_png();
        assert!(state.stage_attachment("../../photo.png".into(), png.clone()));
        assert_eq!(state.staged_attachments[0].name, "photo.png");
        assert_eq!(state.staged_attachments[0].content_type, "image/png");
        assert!(!state.stage_attachment("empty.png".into(), Vec::new()));
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("empty"))
        );
        assert!(!state.stage_attachment("huge.bin".into(), vec![0u8; 1001]));
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("too large"))
        );
        while state.staged_attachments.len() < 4 {
            assert!(state.stage_attachment("more.png".into(), png.clone()));
        }
        assert!(!state.stage_attachment("fifth.png".into(), png.clone()));
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("four"))
        );
        let remove_id = state.staged_attachments[1].id.clone();
        state.remove_staged_attachment(&remove_id);
        assert_eq!(state.staged_attachments.len(), 3);
        assert!(state.stage_attachment("fourth.png".into(), png.clone()));
        assert_eq!(state.staged_attachments.len(), 4);

        // Switching channel clears staged files.
        state.select_channel("random".into(), cx);
        assert!(state.staged_attachments.is_empty());
        assert!(state.stage_attachment("channel.png".into(), png.clone()));
        // Switching to a direct message clears staged files.
        state.select_dm(0, "c-bob".into(), cx);
        assert!(state.staged_attachments.is_empty());
        assert!(state.stage_attachment("dm.png".into(), png.clone()));
        // Switching DM conversations clears staged files.
        state.select_dm(0, "c-carol".into(), cx);
        assert!(state.staged_attachments.is_empty());
        assert!(state.stage_attachment("dm2.png".into(), png.clone()));
        // Switching server clears staged files.
        let other_origin = Origin::parse("https://other.example").unwrap();
        let mut second = server(&Options {
            origin: other_origin,
        });
        second.chat.connection = Conn::Online(8);
        state.servers.push(second);
        state.switch_server(1, cx);
        assert!(state.staged_attachments.is_empty());

        // Archived channels cannot stage or send attachments.
        state.switch_server(0, cx);
        state.servers[0].chat.direct.open = None;
        state.servers[0].channels = vec![text_channel("archived", "Archived", true)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "archived".into(),
            loaded: true,
            ..Conversation::default()
        });
        assert!(!state.stage_attachment("archived.png".into(), png.clone()));
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("Archived"))
        );
        state.composer.update(cx, |input, cx| {
            input.set_content("blocked".into(), String::new(), cx)
        });
        state.submit_composer(cx);
        assert!(state.servers[0].chat.pending.is_empty());
    });
    flush_commands(&mut receiver);
}

#[gpui::test]
fn attachment_upload_send_failures_retry_reuses_uploaded_ids(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let png = tiny_attachment_png();
    state.update(cx, |state, cx| {
        state.servers[0].upload_max_bytes = 1024 * 1024;
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            loaded: true,
            ..Conversation::default()
        });
        assert!(state.stage_attachment("one.png".into(), png.clone()));
        assert!(state.stage_attachment("two.png".into(), png.clone()));
        assert_eq!(state.staged_attachments.len(), 2);
        state.composer.update(cx, |input, cx| {
            input.set_content(String::new(), String::new(), cx)
        });
        flush_commands(&mut receiver);
        state.submit_composer(cx);
        assert!(state.staged_attachments.is_empty());
        assert_eq!(state.servers[0].chat.pending.len(), 1);
        assert!(matches!(
            state.servers[0].chat.pending[0].status,
            SendStatus::Uploading
        ));
    });
    let mut uploads = Vec::new();
    for _ in 0..2 {
        match receiver.try_recv() {
            Ok(Command::UploadAttachment {
                client_id,
                target,
                name,
                content_type,
                bytes,
                ..
            }) => {
                assert_eq!(target, UploadTarget::Channel("general".into()));
                assert_eq!(content_type, "image/png");
                assert_eq!(bytes, png);
                uploads.push((client_id, name));
            }
            _ => panic!("expected attachment upload"),
        }
    }
    assert!(
        receiver.try_recv().is_err(),
        "must not send before uploads finish"
    );
    let first = uploads[0].0.clone();
    let second = uploads[1].0.clone();
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: first.clone(),
                result: Ok(test_draft(&first, AttachmentKind::Image)),
            },
            cx,
        );
        assert!(matches!(
            state.servers[0].chat.pending[0].status,
            SendStatus::Uploading
        ));
    });
    assert!(receiver.try_recv().is_err());
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: second.clone(),
                result: Err(AttachmentError::Rejected("Server rejected second".into())),
            },
            cx,
        );
        assert!(matches!(
            &state.servers[0].chat.pending[0].status,
            SendStatus::Failed(message) if message == "Server rejected second"
        ));
    });
    assert!(receiver.try_recv().is_err(), "upload failure must not send");
    let send_id = state.read_with(cx, |state, _| state.servers[0].chat.pending[0].id.clone());
    state.update(cx, |state, _cx| state.retry_pending(0, &send_id));
    match receiver.try_recv() {
        Ok(Command::UploadAttachment { client_id, .. }) => {
            assert_eq!(client_id, second);
        }
        _ => panic!("expected retry of only the failed upload"),
    }
    assert!(receiver.try_recv().is_err());
    state.update(cx, |state, cx| {
        let second_id = second.clone();
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: second_id.clone(),
                result: Ok(test_draft(&second_id, AttachmentKind::Image)),
            },
            cx,
        );
    });
    let attachment_ids = match receiver.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request:
                    TextRequest::Send {
                        send_id,
                        body,
                        attachments,
                        ..
                    },
                ..
            },
        )) => {
            assert_eq!(
                send_id,
                state.read_with(cx, |state, _| state.servers[0].chat.pending[0].id.clone())
            );
            assert!(body.is_empty());
            attachments
        }
        _ => panic!("expected channel send after uploads"),
    };
    assert_eq!(
        attachment_ids,
        vec![format!("uploaded-{first}"), format!("uploaded-{second}")]
    );
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Rejected {
                send_id: Some(send_id.clone()),
                message: "rejected".into(),
            },
            cx,
        );
    });
    state.update(cx, |state, _cx| state.retry_pending(0, &send_id));
    match receiver.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Send { attachments, .. },
                ..
            },
        )) => assert_eq!(attachments, attachment_ids),
        _ => panic!("expected retry with reused attachment ids"),
    }
    assert!(receiver.try_recv().is_err(), "retry must not re-upload");
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::Accepted {
                send_id: send_id.clone(),
                message: Some(TextMessage {
                    id: 99,
                    channel_id: "general".into(),
                    author_id: "me".into(),
                    author_name: "Me".into(),
                    body: String::new(),
                    sent_at_unix_ms: Some(1_700_000_000_099),
                    edited_at_unix_ms: None,
                    expires_in_ms: None,
                    reply_to: None,
                    mentions: Vec::new(),
                    attachments: vec![test_attachment("final-one", AttachmentKind::Image)],
                    preview: None,
                }),
            },
            cx,
        );
        assert!(state.servers[0].chat.pending.is_empty());
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .messages[&99]
                .message
                .attachments[0]
                .id,
            "final-one"
        );
    });
}

#[gpui::test]
fn direct_attachment_upload_acceptance_and_direct_list_label(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let png = tiny_attachment_png();
    state.update(cx, |state, cx| {
        state.servers[0].upload_max_bytes = 1024 * 1024;
        state.servers[0].chat.direct.conversations =
            vec![conversation("c-bob", member("bob", "Bob"), true, None)];
        let mut open = DirectChat::new("c-bob".into());
        open.loaded = true;
        state.servers[0].chat.direct.open = Some(open);
        assert!(state.stage_attachment("dm.png".into(), png.clone()));
        state.composer.update(cx, |input, cx| {
            input.set_content(String::new(), String::new(), cx)
        });
        flush_commands(&mut receiver);
        state.submit_composer(cx);
        assert_eq!(state.servers[0].chat.pending.len(), 1);
    });
    let client_id = match receiver.try_recv() {
        Ok(Command::UploadAttachment {
            client_id, target, ..
        }) => {
            assert_eq!(target, UploadTarget::Direct("c-bob".into()));
            client_id
        }
        _ => panic!("expected direct upload"),
    };
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: client_id.clone(),
                result: Ok(test_draft(&client_id, AttachmentKind::Image)),
            },
            cx,
        );
    });
    let send_id = match receiver.try_recv() {
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request:
                    TextRequest::DirectSend {
                        send_id,
                        attachments,
                        ..
                    },
                ..
            },
        )) => {
            assert_eq!(attachments, vec![format!("uploaded-{client_id}")]);
            send_id
        }
        _ => panic!("expected direct send"),
    };
    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectAccepted {
                send_id,
                message: Some(DirectMessage {
                    id: 50,
                    conversation_id: "c-bob".into(),
                    author_id: "me".into(),
                    author_name: "Me".into(),
                    body: String::new(),
                    sent_at_unix_ms: Some(1_700_000_000_050),
                    edited_at_unix_ms: None,
                    expires_in_ms: None,
                    reply_to: None,
                    attachments: vec![test_attachment("dm-final", AttachmentKind::Image)],
                    preview: None,
                }),
            },
            cx,
        );
        assert!(state.servers[0].chat.pending.is_empty());
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert_eq!(open.messages[&50].message.attachments[0].id, "dm-final");
        assert!(
            state.servers[0].chat.direct.conversations[0]
                .last_message
                .as_ref()
                .is_some_and(|message| message.attachments.len() == 1)
        );
        let rows = aggregate_direct_rows(&state.servers, &HashMap::new(), None);
        assert_eq!(rows[0].preview, "1 attachment");
    });
}
