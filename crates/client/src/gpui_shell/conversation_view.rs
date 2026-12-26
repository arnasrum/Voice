mod row;

use super::*;
use row::message_row;

impl ShellState {
    pub(super) fn render_conversation_pane(
        &self,
        mut column: Div,
        index: usize,
        palette: Palette,
        wide: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let server = &self.servers[index];
        if self.dm_view
            && let Some(open) = server.chat.direct.open.as_ref()
        {
            let origin = server.origin.clone();
            let conversation_id = open.conversation_id.clone();
            let conversation = server.direct_conversation(&conversation_id).cloned();
            let other_name = conversation
                .as_ref()
                .map(|conversation| conversation.member.display_name.clone())
                .unwrap_or_else(|| "Direct message".to_owned());
            let other_id = conversation
                .as_ref()
                .map(|conversation| conversation.member.id.clone())
                .unwrap_or_default();
            let available = conversation
                .as_ref()
                .is_some_and(|conversation| conversation.available);
            let other_avatar = conversation
                .as_ref()
                .and_then(|conversation| conversation.member.avatar.as_deref())
                .and_then(|url| self.thumbnails.get(url))
                .cloned();
            let avatar_profile_origin = origin.clone();
            let avatar_profile_member = other_id.clone();
            let name_profile_origin = origin.clone();
            let name_profile_member = other_id.clone();
            column = column.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .min_h(px(46.0))
                    .bg(col(palette.window_fill()))
                    .border_b_1()
                    .border_color(col(palette.hairline()))
                    .child(
                        div()
                            .id(format!("dm-author-avatar-{index}"))
                            .debug_selector(move || format!("dm-author-avatar-{index}"))
                            .cursor_pointer()
                            .rounded_full()
                            .role(gpui::Role::Button)
                            .aria_label(format!("View {other_name}'s profile"))
                            .focusable()
                            .tab_stop(true)
                            .hover(|style| style.opacity(0.8))
                            .focus_ring(palette)
                            .on_click(cx.listener(
                                move |this, event: &gpui::ClickEvent, _window, cx| {
                                    this.open_profile_popup(
                                        avatar_profile_origin.clone(),
                                        avatar_profile_member.clone(),
                                        event.position(),
                                        cx,
                                    );
                                },
                            ))
                            .child(avatar_element(
                                other_avatar.as_ref(),
                                &other_id,
                                &other_name,
                                28.0,
                                true,
                            )),
                    )
                    .child(
                        div()
                            .id(format!("dm-author-name-{index}"))
                            .debug_selector(move || format!("dm-author-name-{index}"))
                            .min_w_0()
                            .truncate()
                            .cursor_pointer()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.text))
                            .hover(|style| style.text_color(col(palette.accent_text())))
                            .on_click(cx.listener(
                                move |this, event: &gpui::ClickEvent, _window, cx| {
                                    this.open_profile_popup(
                                        name_profile_origin.clone(),
                                        name_profile_member.clone(),
                                        event.position(),
                                        cx,
                                    );
                                },
                            ))
                            .child(other_name.clone()),
                    )
                    .child(div().flex_1())
                    .when(!available, |header| {
                        header.child(
                            div()
                                .text_xs()
                                .text_color(col(palette.danger()))
                                .child("Member unavailable"),
                        )
                    })
                    .child(switch_conversation_button(palette, cx)),
            );
            match &server.chat.connection {
                Conn::Connecting => {
                    column = column.child(ui::notice(
                        palette,
                        ui::NoticeTone::Info,
                        "Connecting to text…".into(),
                    ));
                }
                Conn::Offline(reason) => {
                    let reconnect_origin = origin.clone();
                    let generation = server.generation;
                    column = column.child(
                        div()
                            .mx_4()
                            .my_1()
                            .px_3()
                            .py_2()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(col(palette.hairline()))
                            .bg(col(palette.surface))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(col(palette.danger()))
                                    .child("Text disconnected — reconnecting automatically"),
                            )
                            .child(
                                ui::button(
                                    palette,
                                    "dm-reconnect-btn",
                                    "Reconnect now",
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    move |this, _ev, _w, _cx| {
                                        let _ = this.commands.send(Command::Text(
                                            reconnect_origin.clone(),
                                            generation,
                                            text::Command::Reconnect,
                                        ));
                                    },
                                )),
                            ),
                    );
                    if !reason.is_empty() {
                        column = column.child(
                            div()
                                .px_4()
                                .pb_1()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child(reason.clone()),
                        );
                    }
                }
                Conn::Online(_) => {}
            }
            if !available {
                column = column.child(ui::notice(
                    palette,
                    ui::NoticeTone::Error,
                    format!(
                        "{other_name} was removed from this server. History stays readable, but you can no longer send messages."
                    ),
                ));
            } else if matches!(server.chat.connection, Conn::Offline(_))
                && (open.loaded || !open.messages.is_empty())
            {
                column = column.child(ui::notice(
                    palette,
                    ui::NoticeTone::Warning,
                    "Cached history — read-only while disconnected.".into(),
                ));
            }
            if let Some(warning) = &server.chat.direct.warning {
                column = column.child(ui::notice(
                    palette,
                    ui::NoticeTone::Warning,
                    warning.clone(),
                ));
            }
            let visible: Vec<MessageRowSnapshot> = open
                .messages
                .values()
                .map(|visible| {
                    let author_id = visible.message.author_id.clone();
                    let avatar = member_avatar_image(Some(server), &self.thumbnails, &author_id)
                        .or_else(|| {
                            (author_id == other_id)
                                .then(|| other_avatar.clone())
                                .flatten()
                        });
                    MessageRowSnapshot {
                        origin: server.origin.clone(),
                        id: visible.message.id,
                        author_id,
                        author_name: visible.message.author_name.clone(),
                        body: visible.message.body.clone(),
                        sent_at_unix_ms: visible.message.sent_at_unix_ms,
                        edited: visible.message.edited_at_unix_ms.is_some(),
                        is_you: visible.message.author_id == server.self_id,
                        avatar,
                        reply_to: visible.message.reply_to.clone(),
                        attachments: self
                            .attachment_rows(&server.origin, &visible.message.attachments),
                        preview: visible.message.preview.clone(),
                    }
                })
                .collect();
            let today = local_today();
            let presentations = row_presentations(&visible, open.visit.unread_divider(), today);
            let at_bottom = open.scroll.offset().y <= -open.scroll.max_offset().y + px(2.0);
            let anchors: Rc<HashMap<i64, ScrollAnchor>> = Rc::new(
                open.messages
                    .keys()
                    .map(|id| (*id, ScrollAnchor::for_handle(open.scroll.clone())))
                    .collect(),
            );
            let online = matches!(server.chat.connection, Conn::Online(_));
            let pending_rows: Vec<(String, String, Vec<PendingAttachmentDisplay>, String, bool)> =
                server
                    .chat
                    .pending
                    .iter()
                    .filter(|item| item.is_for_direct(&conversation_id))
                    .map(|item| {
                        let (text, retryable) = match &item.status {
                            SendStatus::Uploading => ("Uploading attachments…".to_owned(), false),
                            SendStatus::Pending(_) => {
                                ("Pending — waiting for confirmation".to_owned(), false)
                            }
                            SendStatus::Unconfirmed => {
                                ("Unconfirmed — not yet confirmed".to_owned(), true)
                            }
                            SendStatus::Failed(message) => (format!("Failed — {message}"), true),
                        };
                        (
                            item.id.clone(),
                            item.body.clone(),
                            item.attachments
                                .iter()
                                .map(|attachment| {
                                    let (status, failed) = attachment.display_state();
                                    PendingAttachmentDisplay {
                                        id: attachment.id.clone(),
                                        name: attachment.name.clone(),
                                        size: attachment.size_bytes(),
                                        status,
                                        failed,
                                        can_retry: online
                                            && available
                                            && attachment.failed.is_some()
                                            && !attachment.uploading
                                            && attachment.uploaded.is_none(),
                                        can_cancel: online
                                            && available
                                            && attachment.uploaded.is_none(),
                                    }
                                })
                                .collect(),
                            text,
                            retryable && available,
                        )
                    })
                    .collect();
            let timeline = open.viewport.render(
                &open.scroll,
                open.messages.keys().copied(),
                pending_rows.len(),
            );
            let mut messages_column = div()
                .track_focus(&self.message_text_context.focus)
                .flex()
                .flex_col()
                .gap_2()
                .px_2()
                .py_3();
            if open.awaiting.is_some() && !open.loaded {
                messages_column = messages_column.child(conversation_state(
                    palette,
                    "dm-loading-history",
                    "Loading history…",
                    "Fetching messages from the server.",
                ));
            } else if open.has_more {
                if let Some(oldest) = open.oldest {
                    let load_id = conversation_id.clone();
                    messages_column = messages_column.child(
                        ui::button(
                            palette,
                            format!("dm-load-older-{load_id}"),
                            "Load older messages",
                            ui::ButtonKind::Secondary,
                        )
                        .when(!online, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            if let Some(index) = this.selected {
                                this.read_direct(index, Some(oldest));
                                cx.notify();
                            }
                        })),
                    );
                }
            } else if !open.loaded && server.chat.direct.warning.is_some() {
                let reload_id = conversation_id.clone();
                messages_column = messages_column.child(
                    ui::button(
                        palette,
                        format!("dm-reload-{reload_id}"),
                        "Reload history",
                        ui::ButtonKind::Secondary,
                    )
                    .when(!online, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        if let Some(index) = this.selected {
                            this.read_direct(index, None);
                            cx.notify();
                        }
                    })),
                );
            }
            if open.loaded && open.messages.is_empty() {
                messages_column = messages_column.child(conversation_state(
                    palette,
                    "dm-empty-history",
                    "No messages yet.",
                    "Send a direct message below to start the conversation.",
                ));
            }
            let active_message_id = self
                .focused_message
                .filter(|focus| {
                    focus.index == index && visible.iter().any(|row| row.id == focus.id)
                })
                .map(|focus| focus.id)
                .or_else(|| visible.last().map(|row| row.id));
            let keyboard_message_focus = self.message_focus.contains_focused(window, cx);
            let actions_enabled = online && self.editing.is_none() && !self.attachment_picking;
            for (row, presentation) in visible.into_iter().zip(presentations) {
                let id = row.id;
                let tab_stop = active_message_id == Some(id);
                let keyboard_focused = tab_stop && keyboard_message_focus;
                let mut wrapped = div().flex().flex_col();
                if let Some(label) = presentation.day_label {
                    wrapped = wrapped.child(day_separator_element(palette, id, label));
                }
                if presentation.show_unread {
                    wrapped = wrapped.child(unread_divider_element(palette, id));
                }
                wrapped = wrapped.child(message_row(
                    self,
                    palette,
                    index,
                    row,
                    anchors.get(&id).cloned(),
                    &anchors,
                    available,
                    self.highlight_strength(id),
                    presentation.group_start,
                    tab_stop,
                    keyboard_focused,
                    actions_enabled,
                    cx,
                ));
                messages_column =
                    messages_column.child(timeline.row(id, wrapped.into_any_element()));
            }
            for (send_id, body, files, status_text, retryable) in pending_rows {
                let author_name = server
                    .members
                    .iter()
                    .find(|member| member.id == server.self_id)
                    .map(|member| member.display_name.clone())
                    .unwrap_or_default();
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_2()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.surface))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.text))
                            .child(author_name),
                    );
                if !body.trim().is_empty() {
                    row = row.child(message_body_element(
                        palette,
                        format!("pending-body-{index}-{send_id}"),
                        body,
                        &server.emotes,
                        &self.thumbnails,
                        Some(self.message_text_context.clone()),
                    ));
                }
                if !files.is_empty() {
                    row = row.child(pending_attachment_list(
                        palette, index, &send_id, &files, cx,
                    ));
                }
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(col(palette.muted()))
                        .child(status_text),
                );
                let dismiss_id = send_id.clone();
                if retryable {
                    let retry_id = send_id.clone();
                    row = row.child(
                        ui::button(
                            palette,
                            format!("dm-retry-{retry_id}"),
                            "Retry message",
                            ui::ButtonKind::Secondary,
                        )
                        .when(!online, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            if let Some(index) = this.selected {
                                this.retry_pending(index, &retry_id);
                                cx.notify();
                            }
                        })),
                    );
                }
                row = row.child(
                    ui::button(
                        palette,
                        format!("dm-dismiss-{dismiss_id}"),
                        "Dismiss",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        if let Some(index) = this.selected {
                            this.dismiss_pending(index, &dismiss_id, cx);
                        }
                    })),
                );
                messages_column = messages_column.child(row);
            }
            column = column.child(
                timeline.finish(
                    div()
                        .id(format!(
                            "dm-chat-{}-{}",
                            open.conversation_id, open.timeline
                        ))
                        .track_scroll(&open.scroll)
                        .overflow_y_scroll()
                        .flex_1()
                        .on_scroll(cx.listener(move |this, _ev: &ScrollEvent, _window, cx| {
                            this.note_scrolled(index);
                            cx.notify();
                        })),
                    messages_column,
                ),
            );
            if !at_bottom {
                column = column.child(
                    div().flex().justify_end().px_4().pb_2().child(
                        ui::button(
                            palette,
                            "jump-present-btn",
                            jump_present_label(open.visit.unseen_count()),
                            ui::ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            if let Some(index) = this.selected {
                                this.jump_to_present(index);
                                cx.notify();
                            }
                        })),
                    ),
                );
            }
            if let Some(label) = typing_status(&server.chat.typing_peers) {
                column = column.child(typing_indicator_element(palette, label));
            }
            if available && let Some(editor) = self.edit_composer(index, palette, cx) {
                column = column.child(editor);
            } else if available {
                let sendable = online
                    && (!self.composer.read(cx).content.trim().is_empty()
                        || !self.staged_attachments.is_empty());
                let extras = composer_extras(
                    palette,
                    index,
                    self.pending_reply.clone(),
                    &[],
                    false,
                    &[],
                    false,
                    self.emote_picker_open,
                    self.emote_search.clone(),
                    &server.emotes,
                    &self.thumbnails,
                    cx,
                );
                let mut composer_block = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .bg(col(palette.surface))
                    .border_t_1()
                    .border_color(col(palette.hairline()));
                for extra in extras {
                    composer_block = composer_block.child(extra);
                }
                for extra in attachment_extras(
                    palette,
                    &self.staged_attachments,
                    self.attachment_error.as_deref(),
                    self.attachment_picking,
                    self.attachment_drop_hovered,
                    cx,
                ) {
                    composer_block = composer_block.child(extra);
                }
                if let Some(extra) = self.inline_autocomplete_element(palette, index, cx) {
                    composer_block = composer_block.child(extra);
                }
                let composer_focused = self.composer.read(cx).is_focused(window);
                let dm_attach_button = ui::icon_button(
                    palette,
                    "dm-attach-btn",
                    include_bytes!("../../assets/paperclip.svg"),
                    "Attach files",
                    false,
                    self.attachment_picking,
                )
                .on_click(cx.listener(|this, _ev, _w, cx| {
                    this.pick_attachments(cx);
                }));
                let dm_emote_button = ui::icon_button(
                    palette,
                    "dm-emote-btn",
                    include_bytes!("../../assets/smile.svg"),
                    "Emoji and server emotes",
                    self.emote_picker_open,
                    false,
                )
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.toggle_emote_picker(index, cx);
                }));
                let composer_frame = div()
                    .id("composer-frame")
                    .debug_selector(|| "composer-frame".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(col(if composer_focused {
                        palette.accent_text()
                    } else {
                        palette.hairline()
                    }))
                    .bg(col(palette.input_bg()))
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .capture_key_down(cx.listener(
                                |this, event: &KeyDownEvent, _window, cx| {
                                    if this.handle_inline_autocomplete_key(event, cx) {
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .child(self.composer.clone()),
                    )
                    .child(dm_attach_button)
                    .child(dm_emote_button);
                composer_block = composer_block.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(composer_frame)
                        .child(
                            ui::button(
                                palette,
                                "dm-send-btn",
                                if online { "Send" } else { "Send (offline)" },
                                if sendable {
                                    ui::ButtonKind::Primary
                                } else {
                                    ui::ButtonKind::Secondary
                                },
                            )
                            .aria_label(if sendable {
                                "Send"
                            } else if !online {
                                "Send unavailable while offline"
                            } else {
                                "Send unavailable until you enter a message or attach files"
                            })
                            .when(!sendable, |this| ui::disabled(this, palette))
                            .on_click(cx.listener(
                                |this, _ev, _w, cx| {
                                    this.submit_composer(cx);
                                },
                            )),
                        ),
                );
                if wide {
                    composer_block = composer_block.child(
                        div()
                            .id("composer-hint")
                            .debug_selector(|| "composer-hint".into())
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("Shift+Enter for a new line"),
                    );
                }
                column = column.child(composer_block);
            }
        } else if self.dm_view {
            column = column.child(
                div()
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("Direct messages"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child("Select a direct message or start a new one."),
                    ),
            );
        } else if let Some(conversation) = &server.chat.conversation {
            let channel_id = conversation.channel_id.clone();
            let channel_name = server
                .channel_name(&channel_id)
                .unwrap_or_default()
                .to_owned();
            let archived = server.selected_channel_archived();
            column = column.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_2()
                    .min_h(px(46.0))
                    .bg(col(palette.window_fill()))
                    .border_b_1()
                    .border_color(col(palette.hairline()))
                    .child(div().text_lg().text_color(col(palette.muted())).child("#"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.text))
                            .child(channel_name),
                    )
                    .child(div().flex_1())
                    .when(archived, |header| {
                        header.child(
                            div()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child("Archived"),
                        )
                    })
                    .child(switch_conversation_button(palette, cx)),
            );
            match &server.chat.connection {
                Conn::Connecting => {
                    column = column.child(ui::notice(
                        palette,
                        ui::NoticeTone::Info,
                        "Connecting to text…".into(),
                    ));
                }
                Conn::Offline(reason) => {
                    let origin = server.origin.clone();
                    let generation = server.generation;
                    column = column.child(
                        div()
                            .mx_4()
                            .my_1()
                            .px_3()
                            .py_2()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(col(palette.hairline()))
                            .bg(col(palette.surface))
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(col(palette.danger()))
                                    .child("Text disconnected — reconnecting automatically"),
                            )
                            .child(
                                ui::button(
                                    palette,
                                    "reconnect-btn",
                                    "Reconnect now",
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    move |this, _ev, _w, _cx| {
                                        let _ = this.commands.send(Command::Text(
                                            origin.clone(),
                                            generation,
                                            text::Command::Reconnect,
                                        ));
                                    },
                                )),
                            ),
                    );
                    if !reason.is_empty() {
                        column = column.child(
                            div()
                                .px_4()
                                .pb_1()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child(reason.clone()),
                        );
                    }
                }
                Conn::Online(_) => {}
            }
            if archived {
                column = column.child(ui::notice(
                    palette,
                    ui::NoticeTone::Info,
                    "Archived — history is read-only.".into(),
                ));
            } else if matches!(server.chat.connection, Conn::Offline(_))
                && (conversation.loaded || !conversation.messages.is_empty())
            {
                column = column.child(ui::notice(
                    palette,
                    ui::NoticeTone::Warning,
                    "Cached history — read-only while disconnected.".into(),
                ));
            }
            if let Some(warning) = &server.chat.warning {
                column = column.child(ui::notice(
                    palette,
                    ui::NoticeTone::Warning,
                    warning.clone(),
                ));
            }
            if let Some(notice) = &server.chat.notice {
                column = column.child(ui::notice(palette, ui::NoticeTone::Info, notice.clone()));
            }

            // Snapshot rows (owned) so listeners can borrow freely.
            let visible: Vec<MessageRowSnapshot> = conversation
                .messages
                .values()
                .map(|visible| {
                    let author_id = visible.message.author_id.clone();
                    let avatar = server
                        .members
                        .iter()
                        .find(|member| member.id == author_id)
                        .and_then(|member| member.avatar.as_deref())
                        .and_then(|url| self.thumbnails.get(url))
                        .cloned();
                    MessageRowSnapshot {
                        origin: server.origin.clone(),
                        id: visible.message.id,
                        author_id,
                        author_name: visible.message.author_name.clone(),
                        body: visible.message.body.clone(),
                        sent_at_unix_ms: visible.message.sent_at_unix_ms,
                        edited: visible.message.edited_at_unix_ms.is_some(),
                        is_you: visible.message.author_id == server.self_id,
                        avatar,
                        reply_to: visible.message.reply_to.clone(),
                        attachments: self
                            .attachment_rows(&server.origin, &visible.message.attachments),
                        preview: visible.message.preview.clone(),
                    }
                })
                .collect();
            let today = local_today();
            let presentations =
                row_presentations(&visible, conversation.visit.unread_divider(), today);
            let at_bottom =
                server.chat.scroll.offset().y <= -server.chat.scroll.max_offset().y + px(2.0);
            let anchors: Rc<HashMap<i64, ScrollAnchor>> = Rc::new(
                conversation
                    .messages
                    .keys()
                    .map(|id| (*id, ScrollAnchor::for_handle(server.chat.scroll.clone())))
                    .collect(),
            );
            let online = matches!(server.chat.connection, Conn::Online(_));
            let pending_rows: Vec<(String, String, Vec<PendingAttachmentDisplay>, String, bool)> =
                server
                    .chat
                    .pending
                    .iter()
                    .filter(|item| item.is_for_channel(&channel_id))
                    .map(|item| {
                        let (text, retryable) = match &item.status {
                            SendStatus::Uploading => ("Uploading attachments…".to_owned(), false),
                            SendStatus::Pending(_) => {
                                ("Pending — waiting for confirmation".to_owned(), false)
                            }
                            SendStatus::Unconfirmed => {
                                ("Unconfirmed — not yet confirmed".to_owned(), true)
                            }
                            SendStatus::Failed(message) => (format!("Failed — {message}"), true),
                        };
                        (
                            item.id.clone(),
                            item.body.clone(),
                            item.attachments
                                .iter()
                                .map(|attachment| {
                                    let (status, failed) = attachment.display_state();
                                    PendingAttachmentDisplay {
                                        id: attachment.id.clone(),
                                        name: attachment.name.clone(),
                                        size: attachment.size_bytes(),
                                        status,
                                        failed,
                                        can_retry: online
                                            && !archived
                                            && attachment.failed.is_some()
                                            && !attachment.uploading
                                            && attachment.uploaded.is_none(),
                                        can_cancel: online
                                            && !archived
                                            && attachment.uploaded.is_none(),
                                    }
                                })
                                .collect(),
                            text,
                            retryable && !archived,
                        )
                    })
                    .collect();
            let timeline = server.chat.viewport.render(
                &server.chat.scroll,
                conversation.messages.keys().copied(),
                pending_rows.len(),
            );
            let mut messages_column = div()
                .track_focus(&self.message_text_context.focus)
                .flex()
                .flex_col()
                .gap_2()
                .px_2()
                .py_3();
            if conversation.awaiting.is_some() && !conversation.loaded {
                messages_column = messages_column.child(conversation_state(
                    palette,
                    "loading-history",
                    "Loading history…",
                    "Fetching messages from the server.",
                ));
            } else if conversation.has_more {
                if let Some(oldest) = conversation.oldest {
                    let load_id = channel_id.clone();
                    messages_column = messages_column.child(
                        ui::button(
                            palette,
                            format!("load-older-{load_id}"),
                            "Load older messages",
                            ui::ButtonKind::Secondary,
                        )
                        .when(!online, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            if let Some(idx) = this.selected {
                                this.read_page(idx, Some(oldest));
                                this.reconcile_server(idx);
                                cx.notify();
                            }
                        })),
                    );
                }
            } else if !conversation.loaded && server.chat.warning.is_some() {
                let reload_id = channel_id.clone();
                messages_column = messages_column.child(
                    ui::button(
                        palette,
                        format!("reload-{reload_id}"),
                        "Reload history",
                        ui::ButtonKind::Secondary,
                    )
                    .when(!online, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        if let Some(idx) = this.selected {
                            this.read_page(idx, None);
                            this.reconcile_server(idx);
                            cx.notify();
                        }
                    })),
                );
            }
            if conversation.loaded && conversation.messages.is_empty() {
                messages_column = messages_column.child(conversation_state(
                    palette,
                    "empty-history",
                    "No messages yet.",
                    "Send the first message below to start the conversation.",
                ));
            }
            let active_message_id = self
                .focused_message
                .filter(|focus| {
                    focus.index == index && visible.iter().any(|row| row.id == focus.id)
                })
                .map(|focus| focus.id)
                .or_else(|| visible.last().map(|row| row.id));
            let keyboard_message_focus = self.message_focus.contains_focused(window, cx);
            let actions_enabled = online && self.editing.is_none() && !self.attachment_picking;
            for (row, presentation) in visible.into_iter().zip(presentations) {
                let id = row.id;
                let tab_stop = active_message_id == Some(id);
                let keyboard_focused = tab_stop && keyboard_message_focus;
                let mut wrapped = div().flex().flex_col();
                if let Some(label) = presentation.day_label {
                    wrapped = wrapped.child(day_separator_element(palette, id, label));
                }
                if presentation.show_unread {
                    wrapped = wrapped.child(unread_divider_element(palette, id));
                }
                wrapped = wrapped.child(message_row(
                    self,
                    palette,
                    index,
                    row,
                    anchors.get(&id).cloned(),
                    &anchors,
                    !archived,
                    self.highlight_strength(id),
                    presentation.group_start,
                    tab_stop,
                    keyboard_focused,
                    actions_enabled,
                    cx,
                ));
                messages_column =
                    messages_column.child(timeline.row(id, wrapped.into_any_element()));
            }
            for (send_id, body, files, status_text, retryable) in pending_rows {
                let author_name = server
                    .members
                    .iter()
                    .find(|m| m.id == server.self_id)
                    .map(|m| m.display_name.clone())
                    .unwrap_or_default();
                let mut row = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_2()
                    .rounded(px(10.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.surface))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.text))
                            .child(author_name),
                    );
                if !body.trim().is_empty() {
                    row = row.child(message_body_element(
                        palette,
                        format!("pending-body-{index}-{send_id}"),
                        body,
                        &server.emotes,
                        &self.thumbnails,
                        Some(self.message_text_context.clone()),
                    ));
                }
                if !files.is_empty() {
                    row = row.child(pending_attachment_list(
                        palette, index, &send_id, &files, cx,
                    ));
                }
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(col(palette.muted()))
                        .child(status_text),
                );
                let dismiss_id = send_id.clone();
                if retryable {
                    let retry_id = send_id.clone();
                    row = row.child(
                        ui::button(
                            palette,
                            format!("retry-{retry_id}"),
                            "Retry message",
                            ui::ButtonKind::Secondary,
                        )
                        .when(!online, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            if let Some(idx) = this.selected {
                                this.retry_pending(idx, &retry_id);
                                cx.notify();
                            }
                        })),
                    );
                }
                row = row.child(
                    ui::button(
                        palette,
                        format!("dismiss-{dismiss_id}"),
                        "Dismiss",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        if let Some(idx) = this.selected {
                            this.dismiss_pending(idx, &dismiss_id, cx);
                        }
                    })),
                );
                messages_column = messages_column.child(row);
            }

            column = column.child(
                timeline.finish(
                    div()
                        .id(format!(
                            "chat-{}-{channel_id}-{}",
                            server.origin.as_str(),
                            conversation.timeline
                        ))
                        .track_scroll(&server.chat.scroll)
                        .overflow_y_scroll()
                        .flex_1()
                        .on_scroll(cx.listener(move |this, _ev: &ScrollEvent, _window, cx| {
                            this.note_scrolled(index);
                            cx.notify();
                        })),
                    messages_column,
                ),
            );
            if !at_bottom {
                column = column.child(
                    div().flex().justify_end().px_4().pb_2().child(
                        ui::button(
                            palette,
                            "jump-present-btn",
                            jump_present_label(conversation.visit.unseen_count()),
                            ui::ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            if let Some(index) = this.selected {
                                this.jump_to_present(index);
                                cx.notify();
                            }
                        })),
                    ),
                );
            }
            if let Some(label) = typing_status(&server.chat.typing_peers) {
                column = column.child(typing_indicator_element(palette, label));
            }

            if !archived && let Some(editor) = self.edit_composer(index, palette, cx) {
                column = column.child(editor);
            } else if !archived {
                let sendable = online
                    && (!self.composer.read(cx).content.trim().is_empty()
                        || !self.staged_attachments.is_empty());
                let mention_members: Vec<MentionChip> = server
                    .members
                    .iter()
                    .filter(|member| member.id != server.self_id)
                    .map(|member| MentionChip {
                        id: member.id.clone(),
                        display_name: member.display_name.clone(),
                    })
                    .collect();
                let extras = composer_extras(
                    palette,
                    index,
                    self.pending_reply.clone(),
                    &self.pending_mentions,
                    self.mention_picker_open,
                    &mention_members,
                    true,
                    self.emote_picker_open,
                    self.emote_search.clone(),
                    &server.emotes,
                    &self.thumbnails,
                    cx,
                );
                let mut composer_block = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .px_4()
                    .py_3()
                    .bg(col(palette.surface))
                    .border_t_1()
                    .border_color(col(palette.hairline()));
                for extra in extras {
                    composer_block = composer_block.child(extra);
                }
                for extra in attachment_extras(
                    palette,
                    &self.staged_attachments,
                    self.attachment_error.as_deref(),
                    self.attachment_picking,
                    self.attachment_drop_hovered,
                    cx,
                ) {
                    composer_block = composer_block.child(extra);
                }
                if let Some(extra) = self.inline_autocomplete_element(palette, index, cx) {
                    composer_block = composer_block.child(extra);
                }
                let composer_focused = self.composer.read(cx).is_focused(window);
                let attach_button = ui::icon_button(
                    palette,
                    "attach-btn",
                    include_bytes!("../../assets/paperclip.svg"),
                    "Attach files",
                    false,
                    self.attachment_picking,
                )
                .on_click(cx.listener(|this, _ev, _w, cx| {
                    this.pick_attachments(cx);
                }));
                let mention_button = ui::icon_button(
                    palette,
                    "mention-btn",
                    include_bytes!("../../assets/at-sign.svg"),
                    "Mention a member",
                    self.mention_picker_open,
                    false,
                )
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.toggle_mention_picker(index);
                    cx.notify();
                }));
                let emote_button = ui::icon_button(
                    palette,
                    "emote-btn",
                    include_bytes!("../../assets/smile.svg"),
                    "Emoji and server emotes",
                    self.emote_picker_open,
                    false,
                )
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.toggle_emote_picker(index, cx);
                }));
                let composer_frame = div()
                    .id("composer-frame")
                    .debug_selector(|| "composer-frame".into())
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(col(if composer_focused {
                        palette.accent_text()
                    } else {
                        palette.hairline()
                    }))
                    .bg(col(palette.input_bg()))
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .capture_key_down(cx.listener(
                                |this, event: &KeyDownEvent, _window, cx| {
                                    if this.handle_inline_autocomplete_key(event, cx) {
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .child(self.composer.clone()),
                    )
                    .child(attach_button)
                    .child(mention_button)
                    .child(emote_button);
                composer_block = composer_block.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(composer_frame)
                        .child(
                            ui::button(
                                palette,
                                "send-btn",
                                if online { "Send" } else { "Send (offline)" },
                                if sendable {
                                    ui::ButtonKind::Primary
                                } else {
                                    ui::ButtonKind::Secondary
                                },
                            )
                            .aria_label(if sendable {
                                "Send"
                            } else if !online {
                                "Send unavailable while offline"
                            } else {
                                "Send unavailable until you enter a message or attach files"
                            })
                            .when(!sendable, |this| ui::disabled(this, palette))
                            .on_click(cx.listener(
                                |this, _ev, _w, cx| {
                                    this.submit_composer(cx);
                                },
                            )),
                        ),
                );
                if wide {
                    composer_block = composer_block.child(
                        div()
                            .id("composer-hint")
                            .debug_selector(|| "composer-hint".into())
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("Shift+Enter for a new line"),
                    );
                }
                column = column.child(composer_block);
            }
        } else if server.text_channels().next().is_none()
            && server.archived_channels().next().is_none()
        {
            column = column.child(
                div()
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.text))
                            .child("No active text channels"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child("This server has no text channels yet."),
                    ),
            );
        } else {
            column = column.child(
                div()
                    .p_6()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.text))
                            .child("Select a text channel"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child("Choose a channel from the sidebar to start reading."),
                    ),
            );
        }
        column
    }
}

struct PendingAttachmentDisplay {
    id: String,
    name: String,
    size: u64,
    status: String,
    failed: bool,
    can_retry: bool,
    can_cancel: bool,
}

#[derive(Clone)]
struct MessageRowSnapshot {
    origin: Origin,
    id: i64,
    author_id: String,
    author_name: String,
    body: String,
    sent_at_unix_ms: Option<i64>,
    edited: bool,
    is_you: bool,
    avatar: Option<Arc<Image>>,
    reply_to: Option<ReplyPreview>,
    attachments: Vec<AttachmentRow>,
    preview: Option<LinkPreview>,
}

const GROUP_WINDOW_MS: i64 = 5 * 60 * 1000;

struct RowPresentation {
    group_start: bool,
    day_label: Option<String>,
    show_unread: bool,
}

fn row_presentations(
    rows: &[MessageRowSnapshot],
    unread_divider: Option<i64>,
    today: Date,
) -> Vec<RowPresentation> {
    let mut presentations = Vec::with_capacity(rows.len());
    let mut previous: Option<&MessageRowSnapshot> = None;
    let mut previous_date: Option<Date> = None;
    for row in rows {
        let date = row
            .sent_at_unix_ms
            .and_then(|ms| local_date(ms, local_offset_at(ms)));
        let day_changed = date != previous_date;
        let day_label = if day_changed {
            date.map(|date| day_separator_label(date, today))
        } else {
            None
        };
        let group_start = match previous {
            None => true,
            Some(previous) => {
                if day_changed
                    || previous.author_id != row.author_id
                    || previous.reply_to.is_some()
                    || row.reply_to.is_some()
                {
                    true
                } else {
                    match (previous.sent_at_unix_ms, row.sent_at_unix_ms) {
                        (Some(previous), Some(current)) => {
                            current < previous || current - previous > GROUP_WINDOW_MS
                        }
                        _ => true,
                    }
                }
            }
        };
        presentations.push(RowPresentation {
            group_start,
            day_label,
            show_unread: unread_divider == Some(row.id),
        });
        previous = Some(row);
        previous_date = date;
    }
    presentations
}

fn day_separator_element(palette: Palette, message_id: i64, label: String) -> gpui::AnyElement {
    let id = format!("day-separator-{message_id}");
    let debug_id = id.clone();
    let aria = format!("Messages from {label}");
    div()
        .id(id)
        .debug_selector(move || debug_id.clone().into())
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .pt_2()
        .pb_1()
        .child(div().flex_1().h(px(1.0)).bg(col(palette.hairline())))
        .child(
            div()
                .id(format!("day-separator-label-{message_id}"))
                .role(gpui::Role::Label)
                .text_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(col(palette.muted()))
                .aria_label(aria)
                .child(label),
        )
        .child(div().flex_1().h(px(1.0)).bg(col(palette.hairline())))
        .into_any_element()
}

fn unread_divider_element(palette: Palette, message_id: i64) -> gpui::AnyElement {
    let id = format!("unread-divider-{message_id}");
    let debug_id = id.clone();
    div()
        .id(id)
        .debug_selector(move || debug_id.clone().into())
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .pt_1()
        .child(div().flex_1().h(px(1.0)).bg(col(palette.accent)))
        .child(
            div()
                .id("unread-divider-label")
                .role(gpui::Role::Label)
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(col(palette.accent_text()))
                .aria_label("New messages")
                .child("New"),
        )
        .child(div().flex_1().h(px(1.0)).bg(col(palette.accent)))
        .into_any_element()
}

fn switch_conversation_button(
    palette: Palette,
    cx: &mut Context<ShellState>,
) -> gpui::Stateful<Div> {
    let label = if cfg!(target_os = "macos") {
        "Switch conversations (⌘K)"
    } else {
        "Switch conversations (Ctrl+K)"
    };
    ui::icon_button(
        palette,
        "conversation-switcher-button",
        include_bytes!("../../assets/search.svg"),
        label,
        false,
        false,
    )
    .on_click(cx.listener(|this, _, window, cx| this.open_quick_switcher(window, cx)))
}

fn jump_present_label(unseen: usize) -> String {
    if unseen == 0 {
        "Jump to present".to_owned()
    } else {
        format!("Jump to present · {unseen} new")
    }
}

fn typing_indicator_element(palette: Palette, label: String) -> gpui::AnyElement {
    div()
        .id("typing-indicator")
        .debug_selector(|| "typing-indicator".into())
        .role(gpui::Role::Status)
        .aria_label(label.clone())
        .px_4()
        .pb_1()
        .text_xs()
        .text_color(col(palette.muted()))
        .child(label)
        .into_any_element()
}

fn conversation_state(
    palette: Palette,
    id: &'static str,
    title: &'static str,
    detail: &'static str,
) -> gpui::AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .px_2()
        .py_6()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(col(palette.text))
                .child(title),
        )
        .child(
            div()
                .text_xs()
                .text_color(col(palette.muted()))
                .child(detail),
        )
        .into_any_element()
}

fn pending_attachment_list(
    palette: Palette,
    index: usize,
    send_id: &str,
    files: &[PendingAttachmentDisplay],
    cx: &mut Context<ShellState>,
) -> Div {
    let mut list = div().flex().flex_col().gap_1();
    for file in files {
        let debug_send = send_id.to_owned();
        let debug_attachment = file.id.clone();
        let mut item = div()
            .id(format!("pending-attachment-{send_id}-{}", file.id))
            .debug_selector(move || format!("pending-attachment-{debug_send}-{debug_attachment}"))
            .aria_label(format!(
                "{} · {} · {}",
                file.name,
                media::format_size(file.size),
                file.status
            ))
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .min_w_0()
            .text_xs()
            .text_color(col(if file.failed {
                palette.danger()
            } else {
                palette.muted()
            }))
            .child(div().flex_1().min_w_0().truncate().child(format!(
                "{} · {} · {}",
                file.name,
                media::format_size(file.size),
                file.status
            )));
        if file.can_retry {
            let retry_send = send_id.to_owned();
            let retry_attachment = file.id.clone();
            item = item.child(
                ui::button(
                    palette,
                    format!("pending-attachment-retry-{send_id}-{}", file.id),
                    "Retry file",
                    ui::ButtonKind::Secondary,
                )
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.retry_pending_attachment(index, &retry_send, &retry_attachment, cx);
                })),
            );
        }
        if file.can_cancel {
            let cancel_send = send_id.to_owned();
            let cancel_attachment = file.id.clone();
            item = item.child(
                ui::button(
                    palette,
                    format!("pending-attachment-cancel-{send_id}-{}", file.id),
                    "Cancel file",
                    ui::ButtonKind::Secondary,
                )
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.cancel_pending_attachment(index, &cancel_send, &cancel_attachment, cx);
                })),
            );
        }
        list = list.child(item);
    }
    list
}
