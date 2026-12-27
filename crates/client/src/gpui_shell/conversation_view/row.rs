use super::*;

struct TimestampTooltip {
    text: String,
    palette: Palette,
}

impl Render for TimestampTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(6.0))
            .border_1()
            .border_color(col(self.palette.outline()))
            .bg(col(self.palette.surface))
            .text_xs()
            .text_color(col(self.palette.text))
            .child(self.text.clone())
    }
}

fn timestamp_element(
    palette: Palette,
    index: usize,
    id: i64,
    short: String,
    full: Option<String>,
    meta_color: Rgb,
) -> gpui::AnyElement {
    let mut timestamp = div()
        .id(format!("timestamp-{index}-{id}"))
        .debug_selector(|| format!("timestamp-{index}-{id}"))
        .focusable()
        .role(gpui::Role::Label)
        .text_xs()
        .text_color(col(meta_color))
        .child(short);
    if let Some(full) = full {
        let tooltip_text = full.clone();
        timestamp = timestamp.aria_label(full).tooltip(move |_window, cx| {
            cx.new(|_| TimestampTooltip {
                text: tooltip_text.clone(),
                palette,
            })
            .into()
        });
    }
    timestamp.into_any_element()
}

fn row_action_button(
    palette: Palette,
    id: String,
    icon: &'static [u8],
    aria_label: String,
    keyboard_focusable: bool,
    activate: impl Fn(&mut ShellState, Option<Point<Pixels>>, &mut Context<ShellState>) + 'static,
    cx: &mut Context<ShellState>,
) -> gpui::Stateful<Div> {
    let debug_id = id.clone();
    let tooltip_label = aria_label.clone();
    let activate = Rc::new(activate);
    let click_activate = Rc::clone(&activate);
    let key_activate = Rc::clone(&activate);
    div()
        .id(id)
        .debug_selector(move || debug_id.clone())
        .when(keyboard_focusable, |this| this.focusable().tab_stop(true))
        .role(gpui::Role::Button)
        .aria_label(aria_label)
        .tooltip(ui::tooltip(tooltip_label, palette))
        .cursor_pointer()
        .size(px(24.0))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(5.0))
        .border_1()
        .border_color(col(palette.outline()))
        .bg(col(palette.surface))
        .text_color(col(palette.text))
        .hover(|style| {
            style
                .bg(col(palette.hover()))
                .border_color(col(palette.outline()))
                .shadow(vec![
                    gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.outline()))
                        .spread_radius(px(1.0)),
                ])
        })
        .focus(|style| {
            style
                .bg(col(palette.selection_fill()))
                .border_color(col(palette.accent))
                .shadow(vec![
                    gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.accent))
                        .spread_radius(px(1.5)),
                ])
        })
        .on_click(
            cx.listener(move |this, event: &gpui::ClickEvent, _window, cx| {
                click_activate(this, Some(event.position()), cx);
            }),
        )
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
            let modifiers = &event.keystroke.modifiers;
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !modifiers.control
                && !modifiers.platform
                && !modifiers.alt
                && !modifiers.shift
            {
                key_activate(this, None, cx);
                cx.stop_propagation();
            }
        }))
        .child(
            gpui::svg()
                .data(icon)
                .size(px(14.0))
                .text_color(col(palette.text)),
        )
}

pub(super) fn message_row(
    state: &ShellState,
    palette: Palette,
    index: usize,
    row: MessageRowSnapshot,
    anchor: Option<ScrollAnchor>,
    anchors: &Rc<HashMap<i64, ScrollAnchor>>,
    can_reply: bool,
    highlighted: f32,
    group_start: bool,
    tab_stop: bool,
    keyboard_focused: bool,
    actions_enabled: bool,
    cx: &mut Context<ShellState>,
) -> gpui::AnyElement {
    let MessageRowSnapshot {
        origin,
        id,
        author_id,
        author_name,
        body,
        sent_at_unix_ms,
        edited,
        is_you,
        avatar: avatar_image,
        reply_to,
        attachments,
        preview,
    } = row;
    let body_visible = message_body_visible(&body, !attachments.is_empty());
    let meta_color = if highlighted > 0.35 {
        palette.text
    } else {
        palette.muted()
    };
    let time_offset = sent_at_unix_ms
        .map(local_offset_at)
        .unwrap_or(UtcOffset::UTC);
    let short_timestamp = sent_at_unix_ms.and_then(|ms| short_local_timestamp(ms, time_offset));
    let full_timestamp = sent_at_unix_ms.and_then(|ms| full_local_timestamp(ms, time_offset));
    let header_origin = origin.clone();
    let header_member = author_id.clone();
    let mut header = if group_start {
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(
                div()
                    .id(format!("message-author-{index}-{id}"))
                    .debug_selector(move || format!("message-author-{index}-{id}"))
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(col(palette.text))
                    .hover(|style| style.text_color(col(palette.accent_text())))
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, _window, cx| {
                            this.open_profile_popup(
                                header_origin.clone(),
                                header_member.clone(),
                                event.position(),
                                cx,
                            );
                        }),
                    )
                    .child(author_name.clone()),
            )
            .when(is_you, |this| {
                this.child(
                    div()
                        .rounded(px(4.0))
                        .bg(col(palette.surface))
                        .px_1()
                        .text_xs()
                        .text_color(col(palette.muted()))
                        .child("(You)"),
                )
            });
        if let Some(short) = short_timestamp {
            header = header.child(timestamp_element(
                palette,
                index,
                id,
                short,
                full_timestamp,
                meta_color,
            ));
        }
        header
    } else {
        div().flex().flex_row().items_center().gap_2()
    };
    if edited {
        header = header.child(
            div()
                .id(format!("edited-{index}-{id}"))
                .debug_selector(|| format!("edited-{index}-{id}"))
                .text_xs()
                .text_color(col(meta_color))
                .child("edited"),
        );
    }
    let header_has_content = group_start || edited;
    let row_group = format!("message-row-{index}-{id}");
    let can_reply_action = can_reply && state.editing.is_none();
    let action_bar = (can_reply_action || actions_enabled).then(|| {
        let mut bar = div()
            .id(format!("message-actions-{index}-{id}"))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(px(8.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .shadow_sm()
            .invisible()
            .when(keyboard_focused, |this| this.visible())
            .group_hover(row_group.clone(), |style| style.visible());
        if can_reply_action {
            let reply_author = author_name.clone();
            let reply_body = body.clone();
            bar = bar.child(row_action_button(
                palette,
                format!("reply-{index}-{id}"),
                include_bytes!("../../../assets/reply.svg").as_slice(),
                format!("Reply to {author_name}"),
                keyboard_focused,
                move |this, _position, cx| {
                    if this.start_reply(index, id, reply_author.clone(), &reply_body) {
                        this.focus_composer = true;
                    }
                    cx.notify();
                },
                cx,
            ));
        }
        if actions_enabled {
            bar = bar.child(row_action_button(
                palette,
                format!("more-{index}-{id}"),
                include_bytes!("../../../assets/more-horizontal.svg").as_slice(),
                format!("More actions for message from {author_name}"),
                keyboard_focused,
                move |this, position, cx| {
                    let position = position.unwrap_or_else(|| {
                        this.message_bounds
                            .borrow()
                            .get(&(index, id))
                            .map(|bounds| {
                                gpui::point(bounds.origin.x + px(16.0), bounds.origin.y + px(16.0))
                            })
                            .unwrap_or_else(|| gpui::point(px(16.0), px(16.0)))
                    });
                    this.open_message_menu(index, id, position, cx);
                },
                cx,
            ));
        }
        div()
            .absolute()
            .top_0()
            .bottom_0()
            .right(px(8.0))
            .flex()
            .items_center()
            .child(bar)
    });
    let mut inner = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .when(header_has_content, |this| this.child(header));
    if let Some(prompt) = state.delete_prompt(index, id, palette, cx) {
        inner = inner.child(prompt);
    }
    if let Some(reply) = reply_to {
        let target_id = reply.id;
        let anchor = anchors.get(&target_id).cloned();
        let mut quote = div()
            .id(format!("reply-quote-{index}-{id}"))
            .flex()
            .flex_col()
            .border_l_2()
            .border_color(col(palette.accent_text()))
            .bg(col(palette.surface))
            .rounded_r(px(6.0))
            .pl_2()
            .pr_2()
            .py_1()
            .text_xs()
            .text_color(col(palette.muted()))
            .child(reply_quote_text(&reply));
        if let Some(anchor) = anchor {
            quote = quote
                .cursor_pointer()
                .hover(|style| style.bg(col(palette.raised())))
                .on_click(cx.listener(move |this, _ev, window, cx| {
                    if this.jump_to_reply(index, target_id) {
                        anchor.scroll_to(window, cx);
                    }
                    cx.notify();
                }));
        }
        inner = inner.child(quote);
    }
    if body_visible {
        inner = inner.child(message_body_element(
            palette,
            format!("message-body-{index}-{id}"),
            body,
            &state.servers[index].emotes,
            &state.thumbnails,
            Some(state.message_text_context.clone()),
        ));
    }
    if let Some(preview) = preview
        && let Some(card) = preview_card_data(&preview)
    {
        inner = inner.child(preview_card_element(
            palette,
            format!("preview-card-{index}-{id}"),
            card,
        ));
    }
    if !attachments.is_empty() {
        let mut cards = div()
            .id(format!("attachments-{index}-{id}"))
            .debug_selector(|| format!("attachments-{index}-{id}"))
            .flex()
            .flex_col()
            .gap_2()
            .mt_1();
        for (position, attachment) in attachments.into_iter().enumerate() {
            cards = cards.child(attachment_card(
                palette, index, id, position, &origin, attachment, cx,
            ));
        }
        inner = inner.child(cards);
    }
    let avatar_origin = origin.clone();
    let avatar_member = author_id.clone();
    let key_anchors = Rc::clone(anchors);
    let row_bounds = Rc::clone(&state.message_bounds);
    let avatar = if group_start {
        div()
            .id(format!("message-avatar-{index}-{id}"))
            .debug_selector(move || format!("message-avatar-{index}-{id}"))
            .w(px(28.0))
            .flex_none()
            .cursor_pointer()
            .rounded_full()
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, _window, cx| {
                    this.open_profile_popup(
                        avatar_origin.clone(),
                        avatar_member.clone(),
                        event.position(),
                        cx,
                    );
                }),
            )
            .child(avatar_element(
                avatar_image.as_ref(),
                &author_id,
                &author_name,
                28.0,
                false,
            ))
    } else {
        div()
            .id(format!("message-avatar-spacer-{index}-{id}"))
            .w(px(28.0))
            .flex_none()
    };
    div()
        .id(format!("message-{index}-{id}"))
        .debug_selector(|| format!("message-{index}-{id}"))
        .role(gpui::Role::ListItem)
        .aria_label(format!("Message from {author_name}"))
        .group(row_group)
        .relative()
        .flex()
        .flex_row()
        .gap_3()
        .px_2()
        .py_2()
        .when(!group_start, |this| this.py_1())
        .rounded(px(10.0))
        .border_b_1()
        .border_color(col(palette.hairline()))
        .hover(|style| {
            style.bg(col(palette.row_hover())).shadow(vec![
                gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.outline()))
                    .spread_radius(px(1.0)),
            ])
        })
        .when(tab_stop, |this| {
            this.track_focus(&state.message_focus)
                .tab_stop(true)
                .focus(|style| {
                    style.bg(col(palette.selection_fill())).shadow(vec![
                        gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.accent))
                            .spread_radius(px(2.0)),
                    ])
                })
                .on_key_down(cx.listener(move |this, event, window, cx| {
                    if let Some(target) = this.handle_message_row_key(index, id, event, window, cx)
                        && let Some(anchor) = key_anchors.get(&target)
                    {
                        anchor.scroll_to(window, cx);
                    }
                }))
        })
        .when(highlighted > 0.0, |this| {
            this.bg(col(palette.selection_fill()).opacity(highlighted))
                .border_l_2()
                .border_color(col(palette.accent).opacity(highlighted))
                .pl_2()
        })
        .when(anchor.is_some(), |this| this.anchor_scroll(anchor))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                this.open_message_menu(index, id, event.position, cx);
            }),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, _, _| {
                    row_bounds.borrow_mut().insert((index, id), bounds);
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .child(avatar)
        .child(inner)
        .when_some(action_bar, |this, bar| this.child(bar))
        .into_any_element()
}
