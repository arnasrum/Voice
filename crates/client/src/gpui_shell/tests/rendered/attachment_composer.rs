use super::*;
use gpui::{ClipboardEntry, ClipboardItem};

#[gpui::test]
fn pasted_clipboard_image_stages_attachment_and_text_still_pastes(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let paste = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    click(&mut view, "composer-input");
    let png = tiny_attachment_png();
    let image = Image::from_bytes(ImageFormat::Png, png.clone());
    cx.write_to_clipboard(ClipboardItem::new_image(&image));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 1);
        assert_eq!(state.staged_attachments[0].name, "pasted-image.png");
        assert_eq!(state.staged_attachments[0].content_type, "image/png");
        assert_eq!(state.staged_attachments[0].bytes, png);
        assert_eq!(state.attachment_error, None);
    });

    let unsupported = Image::from_bytes(ImageFormat::Svg, b"<svg/>".to_vec());
    cx.write_to_clipboard(ClipboardItem::new_image(&unsupported));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 1);
        assert!(state
            .attachment_error
            .as_deref()
            .is_some_and(|error| error.contains("not supported")));
    });

    let jpeg = Image::from_bytes(
        ImageFormat::Jpeg,
        vec![0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10],
    );
    cx.write_to_clipboard(ClipboardItem::new_image(&jpeg));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    let webp = Image::from_bytes(
        ImageFormat::Webp,
        b"RIFF\x04\x00\x00\x00WEBPVP8 ".to_vec(),
    );
    cx.write_to_clipboard(ClipboardItem::new_image(&webp));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 3);
        assert_eq!(state.staged_attachments[1].name, "pasted-image.jpg");
        assert_eq!(state.staged_attachments[1].content_type, "image/jpeg");
        assert_eq!(state.staged_attachments[2].name, "pasted-image.webp");
        assert_eq!(state.staged_attachments[2].content_type, "image/webp");
        assert_eq!(state.attachment_error, None);
    });

    cx.write_to_clipboard(ClipboardItem::new_string("hello".into()));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "hello");
    });
}

#[gpui::test]
fn pasted_image_while_editing_reports_the_edit_error(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(1, channel_message(
                1, "general", "me", "Me", "Original", None,
            ))]),
            cx,
        );
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    menu_click(&mut view, "message-0-1", "edit-0-1");
    click(&mut view, "composer-input");
    let paste = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    let png = tiny_attachment_png();
    let image = Image::from_bytes(ImageFormat::Png, png);
    cx.write_to_clipboard(ClipboardItem::new_image(&image));
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    assert!(view.debug_bounds("edit-error").is_some());
    state.read_with(cx, |state, _| {
        assert!(state.editing.is_some());
        assert!(state.staged_attachments.is_empty());
    });
}

#[gpui::test]
fn pasted_and_dropped_files_stage_with_validation_and_drop_hover(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let png_path = files.path().join("pasted.png");
    std::fs::write(&png_path, tiny_attachment_png()).unwrap();
    let text_path = files.path().join("dropped.txt");
    std::fs::write(&text_path, b"dropped text").unwrap();
    let empty_path = files.path().join("empty.bin");
    std::fs::write(&empty_path, b"").unwrap();
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "composer-input");
    let paste = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    cx.write_to_clipboard(ClipboardItem {
        entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
            [png_path.clone()].into_iter().collect(),
        ))],
    });
    view.simulate_keystrokes(paste);
    view.run_until_parked();
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 1);
        assert_eq!(state.staged_attachments[0].name, "pasted.png");
        assert_eq!(state.staged_attachments[0].content_type, "image/png");
        assert_eq!(state.staged_attachments[0].bytes, tiny_attachment_png());
    });

    state.update(cx, |state, cx| {
        state.ingest_attachment_paths(vec![text_path.clone()], cx);
    });
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 2);
        assert_eq!(state.staged_attachments[1].name, "dropped.txt");
        assert_eq!(state.staged_attachments[1].bytes, b"dropped text");
    });

    state.update(cx, |state, cx| {
        state.ingest_attachment_paths(vec![empty_path.clone()], cx);
    });
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 2);
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("empty"))
        );
    });

    state.update(cx, |state, cx| {
        state.servers[0].upload_max_bytes = 4;
        state.attachment_error = None;
        state.ingest_attachment_paths(vec![text_path.clone()], cx);
    });
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 2);
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("too large"))
        );
    });

    state.update(cx, |state, cx| {
        state.servers[0].upload_max_bytes = 1024 * 1024;
        state.attachment_error = None;
        state.attachment_drop_hovered = true;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &["attachment-drop-target"], &[]);
    state.update(cx, |state, cx| {
        state.attachment_drop_hovered = false;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(&mut view, &[], &["attachment-drop-target"]);

    let extra: Vec<PathBuf> = (0..5)
        .map(|index| {
            let path = files.path().join(format!("extra-{index}.txt"));
            std::fs::write(&path, b"extra").unwrap();
            path
        })
        .collect();
    state.update(cx, |state, cx| {
        state.ingest_attachment_paths(extra, cx);
    });
    cx.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(state.staged_attachments.len(), 4);
        assert!(
            state
                .attachment_error
                .as_deref()
                .is_some_and(|error| error.contains("four"))
        );
    });
}

#[gpui::test]
fn pending_attachments_show_state_cancel_and_retry_without_duplicates(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let png = tiny_attachment_png();
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        assert!(state.stage_attachment("one.png".into(), png.clone()));
        assert!(state.stage_attachment("two.png".into(), png.clone()));
        state.composer.update(cx, |input, cx| {
            input.set_content("with files".into(), "Message #General".into(), cx)
        });
        while receiver.try_recv().is_ok() {}
        state.submit_composer(cx);
    });
    let mut uploads = Vec::new();
    for _ in 0..2 {
        match receiver.try_recv() {
            Ok(Command::UploadAttachment { client_id, .. }) => uploads.push(client_id),
            _ => panic!("expected two uploads"),
        }
    }
    let send_id = state.read_with(cx, |state, _| state.servers[0].chat.pending[0].id.clone());
    let first = uploads[0].clone();
    let second = uploads[1].clone();
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: first.clone(),
                result: Ok(test_draft(&first, AttachmentKind::Image)),
            },
            cx,
        );
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: second.clone(),
                result: Err(AttachmentError::Rejected("second failed".into())),
            },
            cx,
        );
        assert!(matches!(
            &state.servers[0].chat.pending[0].status,
            SendStatus::Failed(message) if message == "second failed"
        ));
    });
    let window = cx.open_window(size(px(1100.0), px(750.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        let item = &state.servers[0].chat.pending[0];
        assert_eq!(item.attachments.len(), 2);
        assert!(item.attachments[0].uploaded.is_some());
        assert!(item.attachments[1].failed.is_some());
        assert!(
            state
                .composer
                .read(app)
                .content
                .is_empty()
        );
    });
    state.update(cx, |state, _cx| {
        state.retry_pending_attachment(0, &send_id, &second, _cx);
    });
    match receiver.try_recv() {
        Ok(Command::UploadAttachment { client_id, .. }) => assert_eq!(client_id, second),
        _ => panic!("expected retry of only failed upload"),
    }
    assert!(receiver.try_recv().is_err(), "must not duplicate uploaded files");
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: second.clone(),
                result: Ok(test_draft(&second, AttachmentKind::Image)),
            },
            cx,
        );
    });
    assert!(matches!(
        receiver.try_recv(),
        Ok(Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Send {
                    body,
                    attachments,
                    ..
                },
                ..
            }
        )) if body == "with files"
            && attachments == vec![format!("uploaded-{first}"), format!("uploaded-{second}")]
    ));

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| {
            input.set_content("cancel me".into(), "Message #General".into(), cx)
        });
        assert!(state.stage_attachment("cancel.png".into(), png.clone()));
        while receiver.try_recv().is_ok() {}
        state.submit_composer(cx);
    });
    let mut cancel_upload = None;
    let cancel_send_id = state.read_with(cx, |state, _| {
        state.servers[0].chat.pending.last().unwrap().id.clone()
    });
    if let Ok(Command::UploadAttachment { client_id, .. }) = receiver.try_recv() {
        cancel_upload = Some(client_id);
    }
    let cancel_client = cancel_upload.expect("cancel upload command");
    state.update(cx, |state, cx| {
        state.cancel_pending_attachment(0, &cancel_send_id, &cancel_client, cx);
    });
    state.read_with(cx, |state, _| {
        let item = state.servers[0]
            .chat
            .pending
            .iter()
            .find(|item| item.id == cancel_send_id)
            .expect("pending message remains until text send confirms");
        assert!(item.attachments.is_empty());
        assert!(matches!(item.status, SendStatus::Pending(_)));
    });
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentUploaded {
                origin: origin.clone(),
                client_id: cancel_client,
                result: Ok(test_draft("canceled", AttachmentKind::Image)),
            },
            cx,
        );
    });
    let mut sent_without_attachments = 0;
    while let Ok(command) = receiver.try_recv() {
        if let Command::Text(
            _,
            _,
            text::Command::Request {
                request: TextRequest::Send { body, attachments, .. },
                ..
            },
        ) = command
        {
            assert_eq!(body, "cancel me");
            assert!(attachments.is_empty());
            sent_without_attachments += 1;
        }
    }
    assert_eq!(
        sent_without_attachments, 1,
        "late upload must not send again"
    );
}

#[gpui::test]
fn archived_channel_blocks_pending_attachment_send(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    state.update(cx, |state, cx| {
        show_channel(state, BTreeMap::new(), cx);
        assert!(state.stage_attachment("late.png".into(), tiny_attachment_png()));
        state.composer.update(cx, |input, cx| {
            input.set_content("blocked body".into(), "Message #General".into(), cx)
        });
        while receiver.try_recv().is_ok() {}
        state.submit_composer(cx);
    });
    let upload_id = match receiver.try_recv() {
        Ok(Command::UploadAttachment { client_id, .. }) => client_id,
        _ => panic!("expected upload command"),
    };
    while receiver.try_recv().is_ok() {}
    state.update(cx, |state, cx| {
        state.servers[0].channels[0].archived = true;
        state.apply(
            Reply::AttachmentUploaded {
                origin,
                client_id: upload_id,
                result: Ok(test_draft("late", AttachmentKind::Image)),
            },
            cx,
        );
    });
    state.read_with(cx, |state, _| {
        assert!(matches!(
            &state.servers[0].chat.pending[0].status,
            SendStatus::Failed(message) if message.contains("archived")
        ));
    });
    assert!(
        receiver.try_recv().is_err(),
        "must not send after the channel is archived"
    );
}
