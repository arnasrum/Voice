use super::*;

fn link_preview(domain: &str, title: &str, url: &str) -> LinkPreview {
    LinkPreview {
        url: url.to_owned(),
        domain: domain.to_owned(),
        title: title.to_owned(),
    }
}

#[test]
fn links_and_preview_cards_are_safe_bounded_and_fallback_to_plain_links() {
    let channel = channel_message(
        1,
        "general",
        "bob",
        "Bob",
        "Read (https://example.com/docs/page). Then http://example.org/a?b=1, and https://example.com/a_(b)!",
        None,
    );
    let spans = link_spans(&channel.message.body);
    assert_eq!(
        spans
            .iter()
            .map(|span| span.url.as_str())
            .collect::<Vec<_>>(),
        vec![
            "https://example.com/docs/page",
            "http://example.org/a?b=1",
            "https://example.com/a_(b)",
        ]
    );
    assert_eq!(
        spans[0].range.clone().start,
        channel
            .message
            .body
            .find("https://example.com/docs/page")
            .unwrap()
    );
    assert_eq!(
        &channel.message.body[spans[0].range.clone()],
        "https://example.com/docs/page"
    );

    let direct = message(
        2,
        "c-bob",
        "bob",
        "Bob",
        "mailto:user@example.com javascript:alert(1) ftp://files.example.com https://direct.example/path!",
        1_700_000_000_002,
    );
    let direct_spans = link_spans(&direct.body);
    assert_eq!(
        direct_spans
            .iter()
            .map(|span| span.url.as_str())
            .collect::<Vec<_>>(),
        vec!["https://direct.example/path"]
    );

    let unsafe_text = direct.body.clone() + " https://";
    assert_eq!(
        link_spans(&unsafe_text)
            .iter()
            .map(|span| span.url.as_str())
            .collect::<Vec<_>>(),
        vec!["https://direct.example/path"]
    );
    let html_like = "<a title=\">\" href=\"https://evil.example/x\">click</a> <https://also.example> https://safe.example/a.";
    assert_eq!(
        link_spans(html_like)
            .iter()
            .map(|span| span.url.as_str())
            .collect::<Vec<_>>(),
        vec!["https://safe.example/a"]
    );
    assert!(html_like.contains("<a title=\">\" href=\"https://evil.example/x\">"));
    let unclosed = "<a href=\"https://evil.example/x\" https://safe.example/a";
    assert!(link_spans(unclosed).is_empty());
    assert_eq!(
        link_spans("<!-- https://comment.example/x --> https://safe.example/a")
            .iter()
            .map(|span| span.url.as_str())
            .collect::<Vec<_>>(),
        vec!["https://safe.example/a"]
    );
    assert!(
        link_spans("2 < 3 https://kept.example/x")
            .iter()
            .any(|span| {
                span.url == "https://kept.example/x"
                    && &"2 < 3 https://kept.example/x"[span.range.clone()]
                        == "https://kept.example/x"
            })
    );

    let long_title = format!("  <b>{}\n\t</b>  ", "x".repeat(250));
    let card = preview_card_data(&link_preview(
        "example.com",
        &long_title,
        "https://example.com/page",
    ))
    .unwrap();
    assert_eq!(card.domain, "example.com");
    assert!(card.title.starts_with("<b>"));
    assert!(card.title.chars().count() <= MAX_PREVIEW_TITLE_CHARS);
    assert!(!card.title.chars().any(char::is_control));
    let long_domain = format!("{}.example", "d".repeat(250));
    let card = preview_card_data(&link_preview(
        &long_domain,
        "Title",
        "https://example.com/page",
    ))
    .unwrap();
    assert!(card.domain.chars().count() <= MAX_PREVIEW_DOMAIN_CHARS);
    assert_eq!(
        preview_card_data(&link_preview("", "", "https://fallback.example/path"))
            .unwrap()
            .domain,
        "fallback.example"
    );
    assert!(
        preview_card_data(&link_preview("example.com", "Bad", "javascript:alert(1)")).is_none()
    );
    assert!(
        preview_card_data(&link_preview("example.com", "Bad", "https://exa mple.com"))
            .is_none()
    );
    assert_eq!(
        preview_card_data(&link_preview(
            "example.com",
            "Hello & <World>",
            "https://example.com/page"
        ))
        .unwrap()
        .title,
        "Hello & <World>"
    );

    assert_eq!(
        direct_list_preview(Some(&message(
            3,
            "c-bob",
            "bob",
            "Bob",
            "see https://plain.example/x.",
            1_700_000_000_003,
        ))),
        "see https://plain.example/x."
    );
    let mut with_preview = message(
        4,
        "c-bob",
        "bob",
        "Bob",
        "https://example.com/page",
        1_700_000_000_004,
    );
    with_preview.preview = Some(link_preview(
        "example.com",
        "Example title",
        "https://example.com/page",
    ));
    assert_eq!(
        direct_list_preview(Some(&with_preview)),
        "example.com · Example title"
    );
    assert_eq!(
        link_spans("https://plain.example/x.").first().unwrap().url,
        "https://plain.example/x"
    );
}

#[gpui::test]
fn preview_updates_update_existing_cards_without_duplicates_or_scrolling(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let preview = link_preview("example.com", "Example title", "https://example.com/page");
    let expired_preview =
        link_preview("expired.example", "Expired", "https://expired.example/x");
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        let mut expired = channel_message(
            3,
            "general",
            "bob",
            "Bob",
            "expired https://expired.example/x",
            None,
        );
        expired.expires_at = Some(Instant::now() - Duration::from_secs(1));
        state.servers[0].chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([
                (
                    1,
                    channel_message(
                        1,
                        "general",
                        "bob",
                        "Bob",
                        "see https://example.com/page",
                        None,
                    ),
                ),
                (
                    2,
                    channel_message(2, "general", "me", "Me", "another message", None),
                ),
                (3, expired),
            ]),
            loaded: true,
            ..Conversation::default()
        });
        let scroll_before = state.servers[0].chat.scroll.offset();
        state.apply_text_event(
            0,
            TextEvent::PreviewUpdated {
                channel_id: "general".into(),
                message_id: 1,
                preview: preview.clone(),
            },
            cx,
        );
        {
            let conversation = state.servers[0].chat.conversation.as_ref().unwrap();
            assert_eq!(conversation.messages.len(), 3);
            let updated = conversation.messages.get(&1).unwrap();
            assert_eq!(updated.message.body, "see https://example.com/page");
            assert_eq!(updated.message.preview.as_ref(), Some(&preview));
            assert!(preview_card_data(updated.message.preview.as_ref().unwrap()).is_some());
            assert_eq!(conversation.messages.get(&2).unwrap().message.preview, None);
        }
        state.apply_text_event(
            0,
            TextEvent::PreviewUpdated {
                channel_id: "general".into(),
                message_id: 1,
                preview: preview.clone(),
            },
            cx,
        );
        assert_eq!(
            state.servers[0]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .messages
                .len(),
            3
        );
        state.apply_text_event(
            0,
            TextEvent::PreviewUpdated {
                channel_id: "general".into(),
                message_id: 1,
                preview: link_preview(
                    "example.com",
                    "Updated title",
                    "https://example.com/page",
                ),
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::PreviewUpdated {
                channel_id: "other".into(),
                message_id: 2,
                preview: preview.clone(),
            },
            cx,
        );
        state.apply_text_event(
            0,
            TextEvent::PreviewUpdated {
                channel_id: "general".into(),
                message_id: 99,
                preview: preview.clone(),
            },
            cx,
        );
        {
            let conversation = state.servers[0].chat.conversation.as_ref().unwrap();
            assert_eq!(conversation.messages.len(), 3);
            assert_eq!(
                conversation
                    .messages
                    .get(&1)
                    .unwrap()
                    .message
                    .preview
                    .as_ref()
                    .unwrap()
                    .title,
                "Updated title"
            );
            assert_eq!(conversation.messages.get(&2).unwrap().message.preview, None);
            assert!(!conversation.messages.contains_key(&99));
        }
        assert_eq!(state.servers[0].chat.scroll.offset(), scroll_before);
        assert!(state.expire_pending_all());
        assert!(
            !state.servers[0]
                .chat
                .conversation
                .as_ref()
                .unwrap()
                .messages
                .contains_key(&3)
        );
        state.apply_text_event(
            0,
            TextEvent::PreviewUpdated {
                channel_id: "general".into(),
                message_id: 3,
                preview: expired_preview,
            },
            cx,
        );
        let conversation = state.servers[0].chat.conversation.as_ref().unwrap();
        assert!(!conversation.messages.contains_key(&3));
        assert_eq!(conversation.messages.len(), 2);
    });
}

#[gpui::test]
fn direct_previews_come_from_history_and_list_metadata_without_opening_urls(
    cx: &mut gpui::TestAppContext,
) {
    let dir = tempfile::tempdir().unwrap();
    let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
    let preview = link_preview("example.com", "Example title", "https://example.com/page");
    let mut last = message(
        9,
        "c-bob",
        "bob",
        "Bob",
        "https://example.com/page",
        1_700_000_000_009,
    );
    last.preview = Some(preview.clone());
    let direct = message(
        8,
        "c-bob",
        "bob",
        "Bob",
        "see https://example.com/page.",
        1_700_000_000_008,
    );
    let mut direct_with_preview = direct.clone();
    direct_with_preview.preview = Some(preview.clone());
    state.update(cx, |state, cx| {
        state.servers[0].channels = vec![text_channel("general", "General", false)];
        state.apply_text_event(
            0,
            TextEvent::DirectConversations {
                conversations: vec![conversation(
                    "c-bob",
                    member("bob", "Bob"),
                    true,
                    Some(last.clone()),
                )],
            },
            cx,
        );
        assert_eq!(
            state.servers[0].chat.direct.conversations[0]
                .last_message
                .as_ref()
                .and_then(|message| message.preview.as_ref()),
            Some(&preview)
        );
        let rows = aggregate_direct_rows(&state.servers, &state.thumbnails, None);
        assert_eq!(rows[0].preview, "example.com · Example title");
        state.select_dm(0, "c-bob".into(), cx);
        state.apply_text_event(
            0,
            TextEvent::DirectHistory {
                conversation_id: "c-bob".into(),
                before: None,
                messages: vec![direct_with_preview.clone(), last.clone()],
                has_more: false,
            },
            cx,
        );
        let open = state.servers[0].chat.direct.open.as_ref().unwrap();
        assert_eq!(open.messages.len(), 2);
        assert_eq!(
            open.messages.get(&8).unwrap().message.preview.as_ref(),
            Some(&preview)
        );
        assert_eq!(
            direct_list_preview(Some(&direct)),
            "see https://example.com/page."
        );
        state.select_channel("general".into(), cx);
        let palette = state.palette();
        let emotes: Vec<Emote> = Vec::new();
        let images: HashMap<String, Arc<Image>> = HashMap::new();
        let _body = message_body_element(
            palette,
            "direct-body".into(),
            direct.body.clone(),
            &emotes,
            &images,
        );
        let card = preview_card_data(&preview).unwrap();
        let _card = preview_card_element(palette, "direct-card".into(), card);
    });
    assert_eq!(cx.opened_url(), None);
    while let Ok(command) = receiver.try_recv() {
        assert!(
            matches!(command, Command::Text(..)),
            "opening a channel or DM issued a non-text command"
        );
    }
}

struct LinkPreviewView;

impl gpui::Render for LinkPreviewView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::DEFAULT;
        let card = preview_card_data(&link_preview(
            "card.example",
            "Card title",
            "https://card.example/page",
        ))
        .expect("valid preview card");
        div()
            .flex()
            .flex_col()
            .gap_4()
            .size_full()
            .child(message_body_element(
                palette,
                "rendered-body-link".into(),
                "https://body.example/path".into(),
                &[],
                &HashMap::new(),
            ))
            .child(preview_card_element(
                palette,
                "rendered-preview-card".into(),
                card,
            ))
    }
}

#[gpui::test]
fn rendered_link_and_preview_card_open_only_on_click(cx: &mut gpui::TestAppContext) {
    let (_view, cx) = cx.add_window_view(|_window, _cx| LinkPreviewView);
    cx.run_until_parked();
    assert_eq!(cx.opened_url(), None);

    let body_point = gpui::point(px(12.0), px(10.0));
    cx.simulate_mouse_move(body_point, None, gpui::Modifiers::none());
    cx.simulate_click(body_point, gpui::Modifiers::none());
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://body.example/path")
    );

    let card_point = gpui::point(px(12.0), px(70.0));
    cx.simulate_mouse_move(card_point, None, gpui::Modifiers::none());
    cx.simulate_click(card_point, gpui::Modifiers::none());
    assert_eq!(
        cx.opened_url().as_deref(),
        Some("https://card.example/page")
    );
}

#[gpui::test]
fn explicit_link_open_rejects_unsafe_schemes_and_opens_shared_destination(
    cx: &mut gpui::TestAppContext,
) {
    assert_eq!(cx.opened_url(), None);
    cx.update(|cx| {
        open_external_url(cx, "javascript:alert(1)");
        open_external_url(cx, "data:text/html,hello");
        open_external_url(cx, "ftp://example.com");
        open_external_url(cx, "https://");
        open_external_url(cx, "https://example.com/a b");
    });
    assert_eq!(cx.opened_url(), None);
    let expected = "https://example.com/path";
    let spans = link_spans("click https://example.com/path.");
    assert_eq!(spans.len(), 1);
    assert_eq!(spans[0].url, expected);
    let card = preview_card_data(&link_preview("example.com", "Example", expected)).unwrap();
    assert_eq!(card.url, expected);
    cx.update(|cx| open_external_url(cx, &spans[0].url));
    assert_eq!(cx.opened_url().as_deref(), Some(expected));
    cx.update(|cx| open_external_url(cx, &card.url));
    assert_eq!(cx.opened_url().as_deref(), Some(expected));
}
