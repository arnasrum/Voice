use super::*;

pub(super) struct QuickSwitcher {
    pub(super) input: Entity<TextInput>,
    pub(super) open: bool,
    pub(super) selected: usize,
    focus_requested: bool,
    return_focus: Option<FocusHandle>,
    scroll: ScrollHandle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct QuickSearchState {
    pub(super) server_index: usize,
    pub(super) request_id: String,
    pub(super) query: String,
    pub(super) results: Vec<MessageSearchHit>,
    pub(super) error: Option<String>,
    pub(super) pending: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SearchJumpTarget {
    Channel(String),
    Direct(String),
}

#[derive(Clone, Debug)]
pub(super) struct PendingSearchJump {
    pub(super) server_index: usize,
    pub(super) target: SearchJumpTarget,
    pub(super) message_id: i64,
    pub(super) requested: bool,
}

impl QuickSwitcher {
    pub(super) fn new(cx: &mut Context<ShellState>) -> Self {
        let input = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.set_frameless();
            input.set_element_id("quick-switcher-input");
            input.placeholder = "Jump to a server, channel, DM, or search messages".into();
            input
        });
        cx.subscribe(&input, |this, _input, _: &Submit, cx| {
            this.select_quick_switcher_current(cx);
        })
        .detach();
        cx.subscribe(&input, |this, _input, _: &Edited, cx| {
            this.quick_switcher.selected = 0;
            this.quick_switcher
                .scroll
                .set_offset(point(px(0.0), px(0.0)));
            this.request_quick_search(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&input, |this, _input, cx| {
            if this.quick_switcher.open {
                cx.notify();
            }
        })
        .detach();
        Self {
            input,
            open: false,
            selected: 0,
            focus_requested: false,
            return_focus: None,
            scroll: ScrollHandle::new(),
        }
    }

    pub(super) fn focus_if_requested(&mut self, window: &mut Window, cx: &mut Context<ShellState>) {
        if self.focus_requested {
            self.focus_requested = false;
            if self.open {
                window.focus(&self.input.read(cx).focus_handle(cx), cx);
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum QuickSwitcherKind {
    Server,
    TextChannel,
    VoiceChannel,
    Direct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct QuickSwitcherEntry {
    server_index: usize,
    pub(super) kind: QuickSwitcherKind,
    id: String,
    pub(super) label: String,
    subtitle: String,
}

impl ShellState {
    fn quick_switcher_entries(&self) -> Vec<QuickSwitcherEntry> {
        let mut entries = Vec::new();
        for (server_index, server) in self.servers.iter().enumerate() {
            let server_name = server_display_label(server);
            let server_subtitle = server.origin.as_str().trim_end_matches('/').to_owned();
            entries.push(QuickSwitcherEntry {
                server_index,
                kind: QuickSwitcherKind::Server,
                id: String::new(),
                label: server_name.clone(),
                subtitle: server_subtitle,
            });
            for channel in &server.channels {
                match channel.kind {
                    ChannelKind::Text => entries.push(QuickSwitcherEntry {
                        server_index,
                        kind: QuickSwitcherKind::TextChannel,
                        id: channel.id.clone(),
                        label: channel.name.clone(),
                        subtitle: if channel.archived {
                            format!("{server_name} · archived")
                        } else {
                            server_name.clone()
                        },
                    }),
                    ChannelKind::Voice if !channel.archived => entries.push(QuickSwitcherEntry {
                        server_index,
                        kind: QuickSwitcherKind::VoiceChannel,
                        id: channel.id.clone(),
                        label: channel.name.clone(),
                        subtitle: server_name.clone(),
                    }),
                    ChannelKind::Voice => {}
                }
            }
            for conversation in &server.chat.direct.conversations {
                entries.push(QuickSwitcherEntry {
                    server_index,
                    kind: QuickSwitcherKind::Direct,
                    id: conversation.id.clone(),
                    label: conversation.member.display_name.clone(),
                    subtitle: if conversation.available {
                        server_name.clone()
                    } else {
                        format!("{server_name} · unavailable")
                    },
                });
            }
        }
        entries
    }

    pub(super) fn quick_switcher_filtered(&self, query: &str) -> Vec<QuickSwitcherEntry> {
        let query = query.trim().to_lowercase();
        self.quick_switcher_entries()
            .into_iter()
            .filter(|entry| query.is_empty() || entry.label.to_lowercase().contains(&query))
            .collect()
    }

    pub(super) fn open_quick_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_switcher.open {
            return;
        }
        if self.show_settings {
            self.dismiss_settings();
            self.quick_switcher.return_focus = None;
        } else {
            self.quick_switcher.return_focus = window.focused(cx);
        }
        self.quick_switcher.open = true;
        self.quick_switcher.selected = 0;
        self.quick_search = None;
        self.conversation_menu = None;
        self.message_menu = None;
        self.profile_popup = None;
        self.quick_switcher
            .scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.quick_switcher
            .input
            .update(cx, |input, cx| input.clear(cx));
        self.quick_switcher.focus_requested = true;
        cx.notify();
    }

    pub(super) fn close_quick_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.quick_switcher.open {
            return;
        }
        let return_focus = self.quick_switcher.return_focus.take();
        self.quick_switcher.open = false;
        self.quick_switcher.selected = 0;
        self.quick_search = None;
        self.quick_switcher
            .input
            .update(cx, |input, cx| input.clear(cx));
        if let Some(handle) = return_focus {
            window.focus(&handle, cx);
        } else {
            self.focus_composer = true;
        }
        cx.notify();
    }

    pub(super) fn dismiss_quick_switcher(&mut self, cx: &mut Context<Self>) {
        if !self.quick_switcher.open {
            return;
        }
        self.quick_switcher.open = false;
        self.quick_switcher.selected = 0;
        self.quick_switcher.return_focus = None;
        self.quick_search = None;
        self.quick_switcher
            .input
            .update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    pub(super) fn request_quick_search(&mut self, cx: &mut Context<Self>) {
        if !self.quick_switcher.open {
            return;
        }
        let query = self.quick_switcher.input.read(cx).value().trim().to_owned();
        if query.chars().count() < 2 {
            self.quick_search = None;
            return;
        }
        let Some(index) = self.selected else {
            self.quick_search = None;
            return;
        };
        if self.quick_search.as_ref().is_some_and(|state| {
            state.server_index == index && state.query == query && state.pending
        }) {
            return;
        }
        let Conn::Online(epoch) = self.servers[index].chat.connection else {
            self.quick_search = Some(QuickSearchState {
                server_index: index,
                request_id: String::new(),
                query,
                results: Vec::new(),
                error: Some("Connect to this server to search its messages.".to_owned()),
                pending: false,
            });
            return;
        };
        self.next_search_request = self.next_search_request.wrapping_add(1);
        let request_id = format!("search-{}", self.next_search_request);
        self.quick_search = Some(QuickSearchState {
            server_index: index,
            request_id: request_id.clone(),
            query: query.clone(),
            results: Vec::new(),
            error: None,
            pending: true,
        });
        self.servers[index]
            .chat
            .expected
            .push_back(Expected::Search(request_id.clone()));
        let origin = self.servers[index].origin.clone();
        let generation = self.servers[index].generation;
        let _ = self.commands.send(Command::Text(
            origin,
            generation,
            text::Command::Request {
                epoch,
                request: TextRequest::Search { request_id, query },
            },
        ));
    }

    fn quick_search_hits(&self, query: &str) -> Vec<(usize, MessageSearchHit)> {
        let query = query.trim();
        if query.chars().count() < 2 {
            return Vec::new();
        }
        let Some(selected) = self.selected else {
            return Vec::new();
        };
        self.quick_search
            .as_ref()
            .filter(|state| state.server_index == selected && state.query == query)
            .map(|state| {
                state
                    .results
                    .iter()
                    .cloned()
                    .map(|hit| (selected, hit))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn quick_switcher_total(&self, query: &str) -> usize {
        self.quick_switcher_filtered(query).len() + self.quick_search_hits(query).len()
    }

    fn close_quick_switcher_for_result(&mut self, cx: &mut Context<Self>) {
        self.quick_switcher.open = false;
        self.quick_switcher.selected = 0;
        self.quick_switcher.return_focus = None;
        self.dismiss_settings();
        self.quick_search = None;
        self.quick_switcher
            .input
            .update(cx, |input, cx| input.clear(cx));
        self.focus_composer = true;
        cx.notify();
    }

    pub(super) fn open_message_search_hit(
        &mut self,
        server_index: usize,
        hit: MessageSearchHit,
        cx: &mut Context<Self>,
    ) {
        if hit.message_id <= 0 {
            return;
        }
        if self.selected != Some(server_index) || self.dm_view {
            self.open_server(server_index, cx);
        }
        let target = if let Some(channel_id) = hit.channel_id.clone() {
            SearchJumpTarget::Channel(channel_id.clone())
        } else if let Some(conversation_id) = hit.conversation_id.clone() {
            SearchJumpTarget::Direct(conversation_id.clone())
        } else {
            return;
        };
        match &target {
            SearchJumpTarget::Channel(channel_id) => {
                self.select_channel(channel_id.clone(), cx);
            }
            SearchJumpTarget::Direct(conversation_id) => {
                self.open_aggregate_dm(server_index, conversation_id.clone(), cx);
            }
        }
        self.pending_search_jump = Some(PendingSearchJump {
            server_index,
            target,
            message_id: hit.message_id,
            requested: false,
        });
        self.try_start_search_jump(cx);
        cx.notify();
    }

    pub(super) fn try_start_search_jump(&mut self, cx: &mut Context<Self>) {
        let Some(pending) = self.pending_search_jump.clone() else {
            return;
        };
        if pending.requested || self.selected != Some(pending.server_index) {
            return;
        }
        match &pending.target {
            SearchJumpTarget::Channel(channel_id) => {
                let ready = self.servers[pending.server_index]
                    .chat
                    .conversation
                    .as_ref()
                    .is_some_and(|conversation| {
                        conversation.channel_id == *channel_id && conversation.awaiting.is_none()
                    });
                if !ready {
                    return;
                }
                if let Some(pending) = self.pending_search_jump.as_mut() {
                    pending.requested = true;
                }
                self.read_page(
                    pending.server_index,
                    Some(pending.message_id.saturating_add(1)),
                );
            }
            SearchJumpTarget::Direct(conversation_id) => {
                let ready = self.servers[pending.server_index]
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .is_some_and(|open| {
                        open.conversation_id == *conversation_id && open.awaiting.is_none()
                    });
                if !ready {
                    return;
                }
                if let Some(pending) = self.pending_search_jump.as_mut() {
                    pending.requested = true;
                }
                self.read_direct(
                    pending.server_index,
                    Some(pending.message_id.saturating_add(1)),
                );
            }
        }
        cx.notify();
    }

    fn select_quick_switcher_current(&mut self, cx: &mut Context<Self>) {
        if !self.quick_switcher.open {
            return;
        }
        let query = self.quick_switcher.input.read(cx).value().to_owned();
        let entries = self.quick_switcher_filtered(&query);
        let hits = self.quick_search_hits(&query);
        if entries.is_empty() && hits.is_empty() {
            self.dismiss_quick_switcher(cx);
            self.dismiss_settings();
            self.focus_composer = true;
            cx.notify();
            return;
        }
        let total = entries.len() + hits.len();
        let selected = self.quick_switcher.selected.min(total.saturating_sub(1));
        if selected < entries.len() {
            self.select_quick_switcher_entry(selected, cx);
        } else if let Some((server_index, hit)) = hits.get(selected - entries.len()).cloned() {
            self.close_quick_switcher_for_result(cx);
            self.open_message_search_hit(server_index, hit, cx);
        }
    }

    fn select_quick_switcher_entry(&mut self, selected: usize, cx: &mut Context<Self>) {
        let query = self.quick_switcher.input.read(cx).value().to_owned();
        let entries = self.quick_switcher_filtered(&query);
        let Some(entry) = entries.get(selected).cloned() else {
            self.dismiss_quick_switcher(cx);
            self.dismiss_settings();
            self.focus_composer = true;
            cx.notify();
            return;
        };
        self.quick_switcher.open = false;
        self.quick_switcher.selected = 0;
        self.quick_switcher.return_focus = None;
        self.dismiss_settings();
        self.quick_switcher
            .input
            .update(cx, |input, cx| input.clear(cx));
        match entry.kind {
            QuickSwitcherKind::Server => self.open_server(entry.server_index, cx),
            QuickSwitcherKind::TextChannel => {
                if self.dm_view || self.selected != Some(entry.server_index) {
                    self.open_server(entry.server_index, cx);
                }
                self.select_channel(entry.id, cx);
            }
            QuickSwitcherKind::VoiceChannel => {
                if self.dm_view || self.selected != Some(entry.server_index) {
                    self.open_server(entry.server_index, cx);
                }
                self.join_voice(
                    entry.server_index,
                    VoiceChannel {
                        id: entry.id,
                        name: entry.label,
                    },
                    cx,
                );
            }
            QuickSwitcherKind::Direct => {
                self.open_aggregate_dm(entry.server_index, entry.id, cx);
            }
        }
        self.focus_composer = true;
        cx.notify();
    }

    fn handle_quick_switcher_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.quick_switcher.open {
            return false;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt {
            return false;
        }
        if key == "escape" {
            self.close_quick_switcher(window, cx);
            return true;
        }
        if key == "tab" {
            return true;
        }
        if key == "up" || key == "down" {
            let query = self.quick_switcher.input.read(cx).value().to_owned();
            let count = self.quick_switcher_total(&query);
            if count > 0 {
                let delta = if key == "up" { -1 } else { 1 };
                self.quick_switcher.selected = ((self.quick_switcher.selected as isize + delta)
                    .rem_euclid(count as isize))
                    as usize;
                self.quick_switcher
                    .scroll
                    .scroll_to_item(self.quick_switcher.selected);
                cx.notify();
            }
            return true;
        }
        if key == "enter" {
            self.select_quick_switcher_current(cx);
            return true;
        }
        false
    }

    pub(super) fn render_quick_switcher(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.quick_switcher.open {
            return None;
        }
        let query = self.quick_switcher.input.read(cx).value().to_owned();
        let entries = self.quick_switcher_filtered(&query);
        let hits = self.quick_search_hits(&query);
        let total = entries.len() + hits.len();
        let selected_index = self.quick_switcher.selected.min(total.saturating_sub(1));
        let results_scroll = self.quick_switcher.scroll.clone();
        let mut results = div()
            .id("quick-switcher-results")
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(340.0))
            .track_scroll(&results_scroll)
            .overflow_y_scroll()
            .p_1();
        if total == 0 {
            let empty_label = if self.quick_search.as_ref().is_some_and(|state| {
                state.pending && state.server_index == self.selected.unwrap_or(usize::MAX)
            }) {
                "Searching messages…"
            } else {
                "No matching servers, channels, direct messages, or messages."
            };
            results = results.child(
                div()
                    .id("quick-switcher-empty")
                    .px_3()
                    .py_4()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child(empty_label),
            );
        } else {
            for (index, entry) in entries.iter().enumerate() {
                let selected = index == selected_index;
                let display = match entry.kind {
                    QuickSwitcherKind::Server => entry.label.clone(),
                    QuickSwitcherKind::TextChannel => format!("# {}", entry.label),
                    QuickSwitcherKind::VoiceChannel => format!("Voice · {}", entry.label),
                    QuickSwitcherKind::Direct => format!("@ {}", entry.label),
                };
                let kind_label = match entry.kind {
                    QuickSwitcherKind::Server => "Server",
                    QuickSwitcherKind::TextChannel => "Text channel",
                    QuickSwitcherKind::VoiceChannel => "Voice channel",
                    QuickSwitcherKind::Direct => "Direct message",
                };
                let debug_index = index;
                results = results.child(
                    div()
                        .id(format!("quick-switcher-result-{index}"))
                        .debug_selector(move || format!("quick-switcher-result-{debug_index}"))
                        .role(gpui::Role::Button)
                        .aria_label(format!(
                            "{} {display} — {}",
                            if selected { "Selected " } else { "" },
                            entry.subtitle
                        ))
                        .aria_selected(selected)
                        .cursor_pointer()
                        .rounded(px(6.0))
                        .border_l_2()
                        .border_color(if selected {
                            col(palette.accent_text())
                        } else {
                            gpui::transparent_black()
                        })
                        .when(selected, |row| row.bg(col(palette.selection_fill())))
                        .px_2()
                        .py_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .hover(move |style| {
                            if selected {
                                style.border_color(col(palette.text))
                            } else {
                                style.bg(col(palette.hover()))
                            }
                        })
                        .on_click(cx.listener(move |this, _event, _window, cx| {
                            this.select_quick_switcher_entry(index, cx);
                        }))
                        .child(
                            div()
                                .w(px(14.0))
                                .text_color(col(if selected {
                                    palette.accent
                                } else {
                                    palette.muted()
                                }))
                                .child(if selected { "›" } else { "" }),
                        )
                        .child(
                            div()
                                .rounded(px(4.0))
                                .border_1()
                                .border_color(col(palette.hairline()))
                                .px_1()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child(kind_label),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_0p5()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(col(palette.text))
                                        .child(display),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(col(palette.muted()))
                                        .child(entry.subtitle.clone()),
                                ),
                        ),
                );
            }
        }
        if !hits.is_empty() {
            let scope_label = self
                .selected
                .and_then(|index| self.servers.get(index))
                .map(|server| format!("Messages on {}", server_display_label(server)))
                .unwrap_or_else(|| "Messages".to_owned());
            results = results.child(
                div()
                    .px_2()
                    .pt_2()
                    .pb_1()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(col(palette.muted()))
                    .child(scope_label),
            );
        }
        for (hit_index, (server_index, hit)) in hits.iter().enumerate() {
            let server_index = *server_index;
            let index = entries.len() + hit_index;
            let selected = index == selected_index;
            let server = &self.servers[server_index];
            let scope = if let Some(channel_id) = &hit.channel_id {
                format!(
                    "# {}",
                    server.channel_name(channel_id).unwrap_or("Unknown channel")
                )
            } else if let Some(conversation_id) = &hit.conversation_id {
                let name = server
                    .direct_conversation(conversation_id)
                    .map(|conversation| conversation.member.display_name.clone())
                    .unwrap_or_else(|| "Direct message".to_owned());
                format!("@ {name}")
            } else {
                "Message".to_owned()
            };
            let display = format!("{} — {}", scope, hit.author_name);
            let debug_index = hit_index;
            let hit_clone = hit.clone();
            results = results.child(
                div()
                    .id(format!("quick-switcher-message-{hit_index}"))
                    .debug_selector(move || format!("quick-switcher-message-{debug_index}"))
                    .role(gpui::Role::Button)
                    .aria_label(format!(
                        "{}Message {display}: {}",
                        if selected { "Selected " } else { "" },
                        hit.body
                    ))
                    .aria_selected(selected)
                    .cursor_pointer()
                    .rounded(px(6.0))
                    .border_l_2()
                    .border_color(if selected {
                        col(palette.accent_text())
                    } else {
                        gpui::transparent_black()
                    })
                    .when(selected, |row| row.bg(col(palette.selection_fill())))
                    .px_2()
                    .py_2()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .hover(move |style| {
                        if selected {
                            style.border_color(col(palette.text))
                        } else {
                            style.bg(col(palette.hover()))
                        }
                    })
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.close_quick_switcher_for_result(cx);
                        this.open_message_search_hit(server_index, hit_clone.clone(), cx);
                    }))
                    .child(
                        div()
                            .w(px(14.0))
                            .text_color(col(if selected {
                                palette.accent
                            } else {
                                palette.muted()
                            }))
                            .child(if selected { "›" } else { "" }),
                    )
                    .child(
                        div()
                            .rounded(px(4.0))
                            .border_1()
                            .border_color(col(palette.hairline()))
                            .px_1()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("Message"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap_0p5()
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(col(palette.text))
                                    .child(display),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(col(palette.muted()))
                                    .child(hit.body.clone()),
                            ),
                    ),
            );
        }
        if let Some(state) = self.quick_search.as_ref().filter(|state| {
            state.server_index == self.selected.unwrap_or(usize::MAX) && state.query == query.trim()
        }) {
            if let Some(error) = &state.error {
                results = results.child(
                    div()
                        .id("quick-switcher-search-status")
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(col(palette.danger()))
                        .child(error.clone()),
                );
            } else if state.pending && state.results.is_empty() {
                results = results.child(
                    div()
                        .id("quick-switcher-search-status")
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(col(palette.muted()))
                        .child("Searching messages…"),
                );
            }
        }
        let input = div()
            .id("quick-switcher-input-wrap")
            .aria_label("Quick switcher query")
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if this.handle_quick_switcher_key(event, window, cx) {
                    cx.stop_propagation();
                }
            }))
            .rounded(px(8.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.input_bg()))
            .px_2()
            .py_2()
            .child(self.quick_switcher.input.clone());
        let card = div()
            .id("quick-switcher")
            .debug_selector(|| "quick-switcher".into())
            .role(gpui::Role::Dialog)
            .aria_label("Quick switcher")
            .w(px(540.0))
            .max_w(gpui::relative(0.9))
            .max_h(px(460.0))
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .p_2()
            .shadow_lg()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }),
            )
            .child(input)
            .child(results)
            .child(
                div()
                    .px_2()
                    .pb_1()
                    .text_xs()
                    .text_color(col(palette.muted()))
                    .child("Up/Down to move · Enter to open · Esc to close"),
            );
        let overlay = div()
            .id("quick-switcher-overlay")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(72.0))
            .bg(rgb(0x000000).opacity(0.45))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.dismiss_quick_switcher(cx);
                    this.dismiss_settings();
                    this.focus_composer = true;
                    cx.notify();
                }),
            )
            .child(card);
        Some(deferred(overlay).with_priority(26).into_any_element())
    }
}
