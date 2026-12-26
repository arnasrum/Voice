use super::*;

fn emote_home(emotes: Vec<Emote>) -> Home {
    Home {
        server_name: "Server".into(),
        membership: member("me", "Me"),
        members: vec![member("me", "Me")],
        channels: vec![text_channel("general", "General", false)],
        server_icon: None,
        theme: None,
        upload_max_bytes: 100 * 1024 * 1024,
        message_max_bytes: 4096,
        emotes,
        channel_summaries: Vec::new(),
    }
}

struct EmoteBodyView {
    body: String,
    emotes: Vec<Emote>,
    images: HashMap<String, Arc<Image>>,
}

struct EmoteBodyTestView(Entity<EmoteBodyView>);

impl Render for EmoteBodyTestView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        self.0.clone()
    }
}

impl Render for EmoteBodyView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(message_body_element(
            Palette::DEFAULT,
            "emote-test-body".into(),
            self.body.clone(),
            &self.emotes,
            &self.images,
            None,
        ))
    }
}

#[gpui::test]
fn emote_catalog_refreshes_from_home_and_fetches_only_hash_versioned_server_assets(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let party = test_emote("e1", "party", "abcdef");
    let invalid = Emote {
        id: "e2".into(),
        name: "bad".into(),
        url: "/v1/server-icon/e2?v=deadbeef".into(),
    };
    state.update(cx, |state, cx| {
        state.servers[0].emotes.push(party.clone());
        state.thumbnails.insert(
            "/v1/emotes/removed?v=aaaa".into(),
            Arc::new(Image::from_bytes(ImageFormat::Png, tiny_attachment_png())),
        );
        state.upsert_home(
            origin.clone(),
            ReadyServer {
                home: emote_home(vec![party.clone(), invalid.clone()]),
                version: None,
                generation: 4,
            },
            cx,
        );
        assert_eq!(state.servers[0].emotes.len(), 2);
        assert_eq!(state.servers[0].emotes[0].name, "party");
        assert!(!state.thumbnails.contains_key("/v1/emotes/removed?v=aaaa"));
        state.ensure_thumbnails();
    });
    let mut fetched = Vec::new();
    while let Ok(command) = commands.try_recv() {
        if let Command::FetchThumbnail(origin, url) = command {
            fetched.push((origin, url));
        }
    }
    assert!(fetched.iter().any(|(_, url)| url == &party.url));
    assert!(!fetched.iter().any(|(_, url)| url == &invalid.url));

    let replacement = test_emote("e3", "wave", "0123");
    state.update(cx, |state, cx| {
        state.upsert_home(
            origin,
            ReadyServer {
                home: emote_home(vec![replacement.clone()]),
                version: None,
                generation: 5,
            },
            cx,
        );
        assert_eq!(state.servers[0].emotes, vec![replacement]);
    });
}

#[gpui::test]
fn rendered_markdown_emotes_protect_urls_and_previews_and_keep_fallbacks_literal(
    cx: &mut gpui::TestAppContext,
) {
    let party = test_emote("e1", "party", "abcdef");
    let images = emote_images(&party);
    let view = cx.new(|_| EmoteBodyView {
        body: ":party: :unknown: https://example.com/:party: [link](https://example.com/:party:)"
            .into(),
        emotes: vec![party.clone()],
        images,
    });
    let window = cx.add_window(|_, _| EmoteBodyTestView(view.clone()));
    let mut visual = VisualTestContext::from_window(*window, cx);
    visual.run_until_parked();
    assert!(visual.debug_bounds("emote-party").is_some());
    assert!(visual.debug_bounds("emote-unknown").is_none());
    assert_eq!(
        crate::gpui_shell::markdown::emote_accessible_label("party"),
        ":party:"
    );

    view.update(cx, |view, cx| {
        view.body = "https://example.com/:party: :missing:".into();
        cx.notify();
    });
    visual.run_until_parked();
    assert!(visual.debug_bounds("emote-party").is_none());
    assert!(visual.debug_bounds("emote-missing").is_none());

    view.update(cx, |view, cx| {
        view.body = ":party:".into();
        view.emotes.clear();
        cx.notify();
    });
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("emote-party").is_none(),
        "deleted emote must stay literal"
    );

    let mut broken = view.read_with(cx, |view, _| view.emotes.clone());
    broken.push(party.clone());
    view.update(cx, |view, cx| {
        view.emotes = broken;
        view.images.clear();
        cx.notify();
    });
    visual.run_until_parked();
    assert!(
        visual.debug_bounds("emote-party").is_none(),
        "failed image must stay literal"
    );
}

#[gpui::test]
fn custom_emotes_render_in_channels_and_direct_messages(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let party = test_emote("e1", "party", "abcdef");
    state.update(cx, |state, cx| {
        state.servers[0].emotes = vec![party.clone()];
        state.thumbnails = emote_images(&party);
        let mut row = channel_message(1, "general", "bob", "Bob", "plain body", None);
        row.message.preview = Some(LinkPreview {
            url: "https://preview.example/:party:".into(),
            domain: "preview.example".into(),
            title: ":party:".into(),
        });
        show_channel(state, BTreeMap::from([(1, row)]), cx);
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    assert!(
        view.debug_bounds("emote-party").is_none(),
        "preview metadata must not render emotes"
    );
    state.update(cx, |state, cx| {
        state.servers[0]
            .chat
            .conversation
            .as_mut()
            .unwrap()
            .messages
            .get_mut(&1)
            .unwrap()
            .message
            .body = "channel :party:".into();
        cx.notify();
    });
    view.run_until_parked();
    assert!(view.debug_bounds("emote-party").is_some());

    state.update(cx, |state, cx| {
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![message(
                    2,
                    "c-bob",
                    "bob",
                    "Bob",
                    "dm :party:",
                    1_700_000_002_000,
                )],
                has_more: false,
            },
            cx,
        );
    });
    view.run_until_parked();
    assert!(view.debug_bounds("emote-party").is_some());
}

#[gpui::test]
fn emote_picker_searches_inserts_and_hides_for_archived_channels(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let party = test_emote("e1", "party", "abcdef");
    state.update(cx, |state, cx| {
        state.servers[0].emotes = vec![party.clone()];
        state.thumbnails = emote_images(&party);
        show_channel(state, BTreeMap::new(), cx);
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    click(&mut view, "emote-btn");
    expect_controls(
        &mut view,
        &[
            "emote-picker",
            "emote-search-input",
            "emote-option-builtin-smile",
            "emote-option-custom-party",
        ],
        &[],
    );
    view.simulate_keystrokes("s m i l e");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["emote-option-builtin-smile"],
        &["emote-option-custom-party"],
    );
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "😄");
        assert!(!state.emote_picker_open);
    });
    expect_controls(&mut view, &[], &["emote-picker"]);

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
    });
    click(&mut view, "emote-btn");
    view.simulate_keystrokes("p a r t y");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["emote-option-custom-party"],
        &["emote-option-builtin-smile"],
    );
    click(&mut view, "emote-option-custom-party");
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, ":party: ");
        assert!(!state.emote_picker_open);
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
    });
    click(&mut view, "emote-btn");
    view.simulate_keystrokes("tab");
    view.simulate_keystrokes("enter");
    view.run_until_parked();
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, "😄");
        assert!(!state.emote_picker_open);
    });

    state.update(cx, |state, cx| {
        state.composer.update(cx, |input, cx| input.clear(cx));
        state.servers[0].channels[0].archived = true;
        state.toggle_emote_picker(0, cx);
        assert!(!state.emote_picker_open);
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[],
        &["emote-btn", "emote-picker", "composer-frame"],
    );
}

#[gpui::test]
fn admin_emotes_visibility_upload_delete_and_errors(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
    let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
    let party = test_emote("e1", "party", "abcdef");
    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.servers[0].emotes = vec![party.clone()];
        state.show_settings = true;
        state.settings_section = SettingsSection::Server;
        state.admin_origin = Some(origin.clone());
        cx.notify();
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[
            "admin-emote-list",
            "emote-file-pick",
            "emote-upload",
            "emote-delete-e1",
        ],
        &["emote-admin-error"],
    );
    while commands.try_recv().is_ok() {}

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = false;
        cx.notify();
    });
    view.run_until_parked();
    expect_controls(
        &mut view,
        &[],
        &["admin-emote-list", "emote-file-pick", "emote-upload"],
    );

    state.update(cx, |state, cx| {
        state.servers[0].membership.as_mut().unwrap().is_admin = true;
        state.admin_origin = Some(origin.clone());
        state.admin_emote_name.update(cx, |input, cx| {
            input.set_content("Bad Name".into(), String::new(), cx)
        });
        state.admin_emote_file = Some(("bad.png".into(), tiny_attachment_png()));
        state.submit_admin_emote(origin.clone(), cx);
        assert!(
            state
                .admin_emote_error
                .as_deref()
                .is_some_and(|error| error.contains("Emote names must match"))
        );
    });
    assert!(commands.try_recv().is_err());

    state.update(cx, |state, cx| {
        state.admin_emote_name.update(cx, |input, cx| {
            input.set_content("party".into(), String::new(), cx)
        });
        state.submit_admin_emote(origin.clone(), cx);
    });
    match commands.try_recv() {
        Ok(Command::UploadEmote {
            origin: o,
            name,
            bytes,
        }) => {
            assert!(o == origin);
            assert_eq!(name, "party");
            assert!(!bytes.is_empty());
        }
        _ => panic!("expected upload command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::EmoteUploaded {
                origin: origin.clone(),
                name: "party".into(),
                result: Err(crate::api::EmoteError::Rejected(
                    "That emote name is already reserved.".into(),
                )),
            },
            cx,
        );
        assert_eq!(
            state.admin_emote_error.as_deref(),
            Some("That emote name is already reserved.")
        );
        state.apply(
            Reply::EmoteUploaded {
                origin: origin.clone(),
                name: "party".into(),
                result: Ok(party.clone()),
            },
            cx,
        );
        assert_eq!(
            state.admin_emote_notice.as_deref(),
            Some("Custom emote added.")
        );
    });
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::FetchHome(o)) if o == origin
    ));

    state.update(cx, |state, cx| {
        state.submit_admin_emote_delete(origin.clone(), "e1".into(), cx);
    });
    match commands.try_recv() {
        Ok(Command::DeleteEmote { origin: o, id }) => {
            assert!(o == origin);
            assert_eq!(id, "e1");
        }
        _ => panic!("expected delete command"),
    }
    state.update(cx, |state, cx| {
        state.apply(
            Reply::EmoteDeleted {
                origin: origin.clone(),
                id: "e1".into(),
                result: Ok(()),
            },
            cx,
        );
        assert_eq!(
            state.admin_emote_notice.as_deref(),
            Some("Custom emote deleted.")
        );
    });
    assert!(matches!(
        commands.try_recv(),
        Ok(Command::FetchHome(o)) if o == origin
    ));
}

#[gpui::test]
fn emote_picker_is_available_in_direct_messages(cx: &mut gpui::TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
    let party = test_emote("e1", "party", "abcdef");
    state.update(cx, |state, cx| {
        state.dm_view = true;
        state.servers[0].emotes = vec![party.clone()];
        state.thumbnails = emote_images(&party);
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
            },
            cx,
        );
        state.select_dm(0, "c-bob".into(), cx);
    });
    let window = cx.add_window(|_, _| MessageActionsView(state.clone()));
    let mut view = VisualTestContext::from_window(*window, cx);
    view.run_until_parked();
    expect_controls(&mut view, &["dm-emote-btn"], &["emote-btn", "emote-picker"]);
    click(&mut view, "dm-emote-btn");
    expect_controls(&mut view, &["emote-picker", "emote-search-input"], &[]);
    view.simulate_keystrokes("p a r t y");
    view.run_until_parked();
    expect_controls(
        &mut view,
        &["emote-option-custom-party"],
        &["emote-option-builtin-smile"],
    );
    click(&mut view, "emote-option-custom-party");
    state.read_with(cx, |state, app| {
        assert_eq!(state.composer.read(app).content, ":party: ");
        assert!(!state.emote_picker_open);
    });
}
