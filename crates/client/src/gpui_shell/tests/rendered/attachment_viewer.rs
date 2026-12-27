use super::*;

fn sized_png(width: u32, height: u32) -> Vec<u8> {
    let image = image::RgbaImage::from_pixel(width, height, image::Rgba([10, 20, 30, 255]));
    let mut bytes = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
        .unwrap();
    bytes
}

#[gpui::test]
fn rendered_image_modal_is_fullscreen_and_closes_with_button_escape_and_backdrop(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let attachment = test_attachment("attachment-pic", AttachmentKind::Image);
    let png = tiny_attachment_png();
    let image = media::decode_attachment_image(&png).unwrap();
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![attachment.clone()], None),
            )]),
            cx,
        );
        state
            .media_images
            .insert(attachment_media_key(&origin, &attachment.id), image.clone());
        state.composer.update(cx, |input, cx| {
            input.set_content("draft".into(), "Message".into(), cx)
        });
        cx.notify();
    });
    flush_commands(&mut commands);
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    let image_selector = "attachment-image-0-1-attachment-pic";
    assert!(view.debug_bounds(image_selector).is_some());

    click(&mut view, image_selector);
    expect_controls(
        &mut view,
        &["image-modal", "image-modal-content", "image-modal-close"],
        &["image-modal-download"],
    );
    view.simulate_keystrokes("x enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "draft");
    });
    assert!(
        commands.try_recv().is_err(),
        "typing or Enter while the image modal is open must not edit or send chat"
    );
    let modal = view.debug_bounds("image-modal").unwrap();
    let viewport = view.update(|window, _| window.viewport_size());
    assert!(modal.size.width >= viewport.width - px(1.0));
    assert!(modal.size.height >= viewport.height - px(1.0));
    let content = view.debug_bounds("image-modal-content").unwrap();
    let image = view.debug_bounds("image-modal-image").unwrap();
    assert!(content.size.width <= px(281.0));
    assert!(content.size.height <= px(120.0));
    assert!(image.size.width <= px(2.5));
    assert!(image.size.height <= px(2.5));

    // Clicking the image/content surface must not dismiss the modal.
    let inside = view.debug_bounds("image-modal-content").unwrap().center();
    view.simulate_mouse_move(inside, None, gpui::Modifiers::none());
    view.simulate_click(inside, gpui::Modifiers::none());
    view.run_until_parked();
    assert!(view.debug_bounds("image-modal").is_some());

    click(&mut view, "image-modal-close");
    expect_controls(&mut view, &[], &["image-modal", "image-modal-content"]);

    click(&mut view, image_selector);
    view.simulate_keystrokes("escape");
    view.run_until_parked();
    expect_controls(&mut view, &[], &["image-modal"]);

    click(&mut view, image_selector);
    let modal = view.debug_bounds("image-modal").unwrap();
    let backdrop = gpui::point(modal.left() + px(2.0), modal.top() + px(2.0));
    view.simulate_mouse_move(backdrop, None, gpui::Modifiers::none());
    view.simulate_click(backdrop, gpui::Modifiers::none());
    view.run_until_parked();
    expect_controls(&mut view, &[], &["image-modal"]);
}

#[gpui::test]
fn rendered_image_modal_scales_large_picture_to_fit_viewport(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let mut attachment = test_attachment("wide-pic", AttachmentKind::Image);
    attachment.width = Some(800);
    attachment.height = Some(400);
    let image = media::decode_attachment_image(&sized_png(800, 400)).unwrap();
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![attachment.clone()], None),
            )]),
            cx,
        );
        state
            .media_images
            .insert(attachment_media_key(&origin, &attachment.id), image);
        cx.notify();
    });
    flush_commands(&mut commands);
    let window = cx.open_window(size(px(800.0), px(600.0)), |_, _| {
        MessageActionsView(state.clone())
    });
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "attachment-image-0-1-wide-pic");
    expect_controls(
        &mut view,
        &["image-modal-content", "image-modal-image"],
        &[],
    );
    let viewport = view.update(|window, _| window.viewport_size());
    let content = view.debug_bounds("image-modal-content").unwrap();
    let image = view.debug_bounds("image-modal-image").unwrap();
    assert!(content.size.width <= viewport.width - px(30.0));
    assert!(content.size.height <= viewport.height - px(30.0));
    assert!((image.size.width / image.size.height - 2.0).abs() < 0.02);
    assert!(image.size.width > px(500.0));
}

#[gpui::test]
fn rendered_image_download_saves_exact_bytes_and_reports_errors(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let save_dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let attachment = test_attachment("download-pic", AttachmentKind::Image);
    let png = tiny_attachment_png();
    let image = media::decode_attachment_image(&png).unwrap();
    let key = attachment_media_key(&origin, &attachment.id);
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![attachment.clone()], None),
            )]),
            cx,
        );
        state.media_images.insert(key.clone(), image);
        cx.notify();
    });
    flush_commands(&mut commands);
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["attachment-image-0-1-download-pic"],
        &["image-download-0-1-download-pic"],
    );

    let start_download = |view: &mut VisualTestContext| {
        right_click(view, "message-0-1");
        expect_controls(
            view,
            &["message-menu", "download-0-1-download-pic"],
            &["image-download-0-1-download-pic"],
        );
        click(view, "download-0-1-download-pic");
        view.run_until_parked();
    };

    start_download(&mut view);
    assert!(cx.did_prompt_for_new_path());
    state.read_with(cx, |state, _| {
        assert!(state.download_pending.contains(&key));
        assert!(state.download_paths.is_empty());
    });
    // Clicking while pending must not queue a second prompt or command.
    start_download(&mut view);
    let card_destination = save_dir.path().join("saved.png");
    cx.simulate_new_path_selection(|_| Some(card_destination.clone()));
    view.run_until_parked();
    match commands.try_recv() {
        Ok(Command::DownloadAttachment {
            origin: command_origin,
            attachment_id,
            url,
        }) => {
            assert!(command_origin == origin);
            assert_eq!(attachment_id, "download-pic");
            assert_eq!(url, "/v1/attachments/download-pic");
        }
        _ => panic!("download must request exact attachment bytes"),
    }
    state.update(cx, |state, cx| {
        assert!(state.download_paths.contains_key(&key));
        state.apply(
            Reply::AttachmentDownloaded {
                origin: origin.clone(),
                attachment_id: "download-pic".into(),
                result: Ok(png.clone()),
            },
            cx,
        );
    });
    view.run_until_parked();
    assert_eq!(std::fs::read(&card_destination).unwrap(), png);
    state.read_with(cx, |state, _| {
        assert!(!state.download_pending.contains(&key));
        assert!(!state.download_errors.contains_key(&key));
        assert!(!state.download_paths.contains_key(&key));
    });

    // Cancel leaves state usable and sends no download.
    start_download(&mut view);
    cx.simulate_new_path_selection(|_| None);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(!state.download_pending.contains(&key));
        assert!(state.download_paths.is_empty());
    });
    assert!(commands.try_recv().is_err());

    // Transport failure.
    start_download(&mut view);
    cx.simulate_new_path_selection(|_| Some(save_dir.path().join("failed.png")));
    view.run_until_parked();
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::DownloadAttachment { .. })
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentDownloaded {
                origin: origin.clone(),
                attachment_id: "download-pic".into(),
                result: Err(AttachmentError::Rejected(
                    "That attachment is no longer available.".into(),
                )),
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert_eq!(
            state.download_errors.get(&key).map(String::as_str),
            Some("That attachment is no longer available.")
        );
    });
    assert!(
        view.debug_bounds("image-download-error-0-1-download-pic")
            .is_some()
    );

    // File write failure.
    let unwritable = save_dir.path().join("missing").join("failed.png");
    start_download(&mut view);
    cx.simulate_new_path_selection(|_| Some(unwritable.clone()));
    view.run_until_parked();
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::DownloadAttachment { .. })
    ));
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentDownloaded {
                origin: origin.clone(),
                attachment_id: "download-pic".into(),
                result: Ok(png.clone()),
            },
            cx,
        );
    });
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(
            state
                .download_errors
                .get(&key)
                .is_some_and(|error| error.starts_with("Could not save the file:"))
        );
    });
    assert!(!unwritable.exists());
    assert!(
        view.debug_bounds("image-download-error-0-1-download-pic")
            .is_some()
    );

    // Directory selection is rejected before a fetch starts.
    start_download(&mut view);
    cx.simulate_new_path_selection(|_| Some(save_dir.path().to_path_buf()));
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(
            state
                .download_errors
                .get(&key)
                .is_some_and(|error| error.contains("file path"))
        );
    });
    assert!(commands.try_recv().is_err());
    assert!(
        view.debug_bounds("image-download-error-0-1-download-pic")
            .is_some()
    );
}

#[gpui::test]
fn rendered_zip_card_offers_download_of_exact_bytes(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let save_dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let attachment = test_attachment("archive", AttachmentKind::File);
    let key = attachment_media_key(&origin, &attachment.id);
    let zip_bytes = b"PK\x03\x04zip-payload".to_vec();
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![attachment], None),
            )]),
            cx,
        );
    });
    flush_commands(&mut commands);
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["file-card-0-1-archive"],
        &["file-download-0-1-archive"],
    );
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &["message-menu", "download-0-1-archive"],
        &["file-download-0-1-archive"],
    );
    click(&mut view, "download-0-1-archive");
    view.run_until_parked();
    assert!(cx.did_prompt_for_new_path());
    state.read_with(cx, |state, _| {
        assert!(state.download_pending.contains(&key))
    });
    let destination = save_dir.path().join("archive.zip");
    cx.simulate_new_path_selection(|_| Some(destination.clone()));
    view.run_until_parked();
    match commands.try_recv() {
        Ok(Command::DownloadAttachment {
            origin: command_origin,
            attachment_id,
            url,
        }) => {
            assert!(command_origin == origin);
            assert_eq!(attachment_id, "archive");
            assert_eq!(url, "/v1/attachments/archive");
        }
        _ => panic!("zip download must request exact attachment bytes"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::AttachmentDownloaded {
                origin: origin.clone(),
                attachment_id: "archive".into(),
                result: Ok(zip_bytes.clone()),
            },
            cx,
        );
    });
    view.run_until_parked();
    assert_eq!(std::fs::read(destination).unwrap(), zip_bytes);
    state.read_with(cx, |state, _| {
        assert!(!state.download_pending.contains(&key));
        assert!(!state.download_errors.contains_key(&key));
    });
}

#[gpui::test]
fn rendered_video_card_offers_download_and_keeps_play_controls(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let attachment = test_attachment("clip", AttachmentKind::Video);
    let key = attachment_media_key(&origin, &attachment.id);
    state.update(cx, |state, cx| {
        show_channel(
            state,
            BTreeMap::from([(
                1,
                attached_text_message(1, "general", "", vec![attachment], None),
            )]),
            cx,
        );
    });
    flush_commands(&mut commands);
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["video-play-0-1-clip"],
        &["video-download-0-1-clip"],
    );
    right_click(&mut view, "message-0-1");
    expect_controls(
        &mut view,
        &["message-menu", "download-0-1-clip"],
        &["video-download-0-1-clip"],
    );
    click(&mut view, "download-0-1-clip");
    view.run_until_parked();
    assert!(cx.did_prompt_for_new_path());
    state.read_with(cx, |state, _| {
        assert!(state.download_pending.contains(&key))
    });
    cx.simulate_new_path_selection(|_| None);
    view.run_until_parked();
    state.read_with(cx, |state, _| {
        assert!(!state.download_pending.contains(&key));
    });
    assert!(commands.try_recv().is_err());
}
