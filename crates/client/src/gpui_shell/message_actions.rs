use super::*;
use gpui::ClipboardItem;

#[derive(Clone, Eq, PartialEq)]
pub(super) enum MessageThread {
    Channel(String),
    Direct(String),
}

#[derive(Clone, Eq, PartialEq)]
pub(super) struct MessageTarget {
    pub(super) origin: Origin,
    pub(super) thread: MessageThread,
    pub(super) id: i64,
}

#[derive(Clone)]
pub(super) struct MessageMenu {
    pub(super) index: usize,
    pub(super) id: i64,
    pub(super) position: Point<Pixels>,
}

pub(super) struct MessageEdit {
    target: MessageTarget,
    input: Entity<TextInput>,
    pub(super) mentions: Vec<MentionChip>,
    attachments: Vec<(String, u64)>,
    request: Option<MutationRequest>,
    error: Option<String>,
}

pub(super) struct MessageDelete {
    target: MessageTarget,
    request: Option<MutationRequest>,
    error: Option<String>,
}

struct MutationRequest {
    id: String,
    deadline: Instant,
}

struct ActionMessage<'a> {
    body: &'a str,
    author_name: &'a str,
    mentions: &'a [String],
    attachments: &'a [Attachment],
    reply: Option<&'a ReplyPreview>,
    can_edit: bool,
    can_delete: bool,
}

impl ShellState {
    fn thread_at(&self, index: usize) -> Option<(&str, bool)> {
        if self.selected != Some(index) {
            return None;
        }
        let server = self.servers.get(index)?;
        if server.signed_out || server.removed.is_some() || server.membership.is_none() {
            return None;
        }
        if let Some(open) = &server.chat.direct.open {
            Some((&open.conversation_id, true))
        } else if !self.dm_view {
            Some((&server.chat.conversation.as_ref()?.channel_id, false))
        } else {
            None
        }
    }

    fn action_message(&self, index: usize, id: i64) -> Option<ActionMessage<'_>> {
        let (thread_id, direct) = self.thread_at(index)?;
        let server = &self.servers[index];
        let now = Instant::now();
        if direct {
            let open = server.chat.direct.open.as_ref()?;
            let visible = open.messages.get(&id)?;
            if visible.expires_at.is_some_and(|deadline| deadline <= now) {
                return None;
            }
            let message = &visible.message;
            let allowed = self.direct_available(index) && message.author_id == server.self_id;
            Some(ActionMessage {
                body: &message.body,
                author_name: &message.author_name,
                mentions: &[],
                attachments: &message.attachments,
                reply: message.reply_to.as_ref(),
                can_edit: allowed,
                can_delete: allowed,
            })
        } else {
            let channel = server
                .channels
                .iter()
                .find(|channel| channel.id == thread_id && channel.kind == ChannelKind::Text)?;
            let visible = server.chat.conversation.as_ref()?.messages.get(&id)?;
            if visible.expires_at.is_some_and(|deadline| deadline <= now) {
                return None;
            }
            let message = &visible.message;
            let author = message.author_id == server.self_id;
            Some(ActionMessage {
                body: &message.body,
                author_name: &message.author_name,
                mentions: &message.mentions,
                attachments: &message.attachments,
                reply: message.reply_to.as_ref(),
                can_edit: author && !channel.archived,
                can_delete: author
                    || server
                        .membership
                        .as_ref()
                        .is_some_and(|member| member.is_admin),
            })
        }
    }

    pub(super) fn current_message_target(&self, index: usize, id: i64) -> Option<MessageTarget> {
        let (thread, direct) = self.thread_at(index)?;
        Some(MessageTarget {
            origin: self.servers[index].origin.clone(),
            thread: if direct {
                MessageThread::Direct(thread.to_owned())
            } else {
                MessageThread::Channel(thread.to_owned())
            },
            id,
        })
    }

    fn target_index(&self, target: &MessageTarget) -> Option<usize> {
        let index = self.selected?;
        let (id, direct) = self.thread_at(index)?;
        (self.servers[index].origin == target.origin
            && match &target.thread {
                MessageThread::Channel(channel) => !direct && channel == id,
                MessageThread::Direct(conversation) => direct && conversation == id,
            })
        .then_some(index)
    }

    pub(super) fn reject_attachment_paste(&mut self) -> bool {
        let Some(edit) = self.editing.as_mut().filter(|edit| edit.request.is_none()) else {
            return false;
        };
        edit.error = Some("Save or cancel the edit before attaching files.".to_owned());
        true
    }

    pub(super) fn composer_input(&self) -> &Entity<TextInput> {
        self.editing
            .as_ref()
            .map_or(&self.composer, |edit| &edit.input)
    }

    pub(super) fn active_mentions(&self) -> &[MentionChip] {
        self.editing
            .as_ref()
            .map_or(&self.pending_mentions, |edit| &edit.mentions)
    }

    pub(super) fn edit_in_flight(&self) -> bool {
        self.editing
            .as_ref()
            .is_some_and(|edit| edit.request.is_some())
    }

    pub(super) fn start_message_edit(&mut self, target: MessageTarget, cx: &mut Context<Self>) {
        if self.editing.is_some() || self.attachment_picking {
            return;
        }
        self.message_menu = None;
        self.profile_popup = None;
        let Some(index) = self.target_index(&target) else {
            return;
        };
        let Some(message) = self
            .action_message(index, target.id)
            .filter(|message| message.can_edit)
        else {
            return;
        };
        if !matches!(self.servers[index].chat.connection, Conn::Online(_)) {
            return;
        }
        let body = message.body.to_owned();
        let attachments = message
            .attachments
            .iter()
            .map(|file| (file.name.clone(), file.size_bytes))
            .collect();
        let palette = self.palette();
        let mentions = message
            .mentions
            .iter()
            .map(|id| MentionChip {
                id: id.clone(),
                display_name: self.servers[index]
                    .members
                    .iter()
                    .find(|member| member.id == *id)
                    .map_or_else(
                        || "Former member".to_owned(),
                        |member| member.display_name.clone(),
                    ),
            })
            .collect();
        let input = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.apply_palette(palette);
            input.set_multiline();
            input.set_accepts_file_paste();
            input.set_content(body, "Edit message".into(), cx);
            input
        });
        cx.subscribe(&input, |this, input, _: &Submit, cx| {
            if this.composer_input() == &input {
                this.submit_message_edit(cx);
            }
        })
        .detach();
        cx.observe(&input, |_this, _input, cx| cx.notify()).detach();
        cx.subscribe(&input, |this, _input, event: &PasteImage, cx| {
            this.paste_image(event.0.clone(), cx);
        })
        .detach();
        cx.subscribe(&input, |this, _input, event: &PasteFiles, cx| {
            this.ingest_attachment_paths(event.0.paths().to_vec(), cx);
        })
        .detach();
        self.attachment_ingest_serial = self.attachment_ingest_serial.wrapping_add(1);
        self.attachment_drop_hovered = false;
        self.editing = Some(MessageEdit {
            target,
            input,
            mentions,
            attachments,
            request: None,
            error: None,
        });
        self.mention_picker_open = false;
        self.focus_composer = true;
        cx.notify();
    }

    pub(super) fn cancel_message_edit(&mut self) {
        if self.editing.take().is_some() {
            self.mention_picker_open = false;
            self.focus_composer = true;
        }
    }

    fn send_message_mutation(
        &self,
        index: usize,
        request: TextRequest,
    ) -> Result<(), &'static str> {
        let server = &self.servers[index];
        let Conn::Online(epoch) = server.chat.connection else {
            return Err("Text is offline. Try again once connected.");
        };
        self.commands
            .send(Command::Text(
                server.origin.clone(),
                server.generation,
                text::Command::Request { epoch, request },
            ))
            .map_err(|_| "The background worker stopped.")
    }

    pub(super) fn submit_message_edit(&mut self, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.as_ref().filter(|edit| edit.request.is_none()) else {
            return;
        };
        let Some(index) = self.target_index(&edit.target) else {
            return;
        };
        let Some(message) = self
            .action_message(index, edit.target.id)
            .filter(|message| message.can_edit)
        else {
            return;
        };
        let body = edit.input.read(cx).value();
        let max_message_bytes = self
            .servers
            .get(index)
            .map_or(4096, |server| server.message_max_bytes);
        let validation = if body.len() as u64 > max_message_bytes {
            Some(format!(
                "Messages must be at most {max_message_bytes} UTF-8 bytes."
            ))
        } else if body
            .chars()
            .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\r' | '\t'))
        {
            Some(
                "Messages cannot contain control characters other than line breaks and tabs."
                    .to_owned(),
            )
        } else if body.trim().is_empty() && message.attachments.is_empty() {
            Some("Enter a message.".to_owned())
        } else {
            None
        };
        if let Some(error) = validation {
            self.editing.as_mut().unwrap().error = Some(error);
            cx.notify();
            return;
        }
        let id = Uuid::new_v4().to_string();
        let message_id = edit.target.id;
        let request = match &edit.target.thread {
            MessageThread::Channel(channel_id) => TextRequest::Edit {
                channel_id: channel_id.clone(),
                message_id,
                request_id: id.clone(),
                body: body.to_owned(),
                mentions: edit.mentions.iter().map(|chip| chip.id.clone()).collect(),
            },
            MessageThread::Direct(conversation_id) => TextRequest::DirectEdit {
                conversation_id: conversation_id.clone(),
                message_id,
                request_id: id.clone(),
                body: body.to_owned(),
            },
        };
        let result = self.send_message_mutation(index, request);
        let edit = self.editing.as_mut().unwrap();
        edit.error = result.err().map(str::to_owned);
        edit.request = result.ok().map(|()| MutationRequest {
            id,
            deadline: Instant::now() + CONFIRM_TIMEOUT,
        });
        self.mention_picker_open = false;
        cx.notify();
    }

    pub(super) fn start_message_delete(&mut self, target: MessageTarget) {
        if self
            .deleting
            .as_ref()
            .is_some_and(|delete| delete.target == target || delete.request.is_some())
        {
            return;
        }
        self.message_menu = None;
        self.profile_popup = None;
        let Some(index) = self.target_index(&target) else {
            return;
        };
        if !matches!(self.servers[index].chat.connection, Conn::Online(_))
            || !self
                .action_message(index, target.id)
                .is_some_and(|message| message.can_delete)
        {
            return;
        }
        self.deleting = Some(MessageDelete {
            target,
            request: None,
            error: None,
        });
    }

    pub(super) fn confirm_message_delete(&mut self, cx: &mut Context<Self>) {
        let Some(delete) = self
            .deleting
            .as_ref()
            .filter(|delete| delete.request.is_none())
        else {
            return;
        };
        let Some(index) = self.target_index(&delete.target) else {
            return;
        };
        if !self
            .action_message(index, delete.target.id)
            .is_some_and(|message| message.can_delete)
        {
            return;
        }
        let message_id = delete.target.id;
        let id = Uuid::new_v4().to_string();
        let request = match &delete.target.thread {
            MessageThread::Channel(channel_id) => TextRequest::Delete {
                channel_id: channel_id.clone(),
                message_id,
                request_id: id.clone(),
            },
            MessageThread::Direct(conversation_id) => TextRequest::DirectDelete {
                conversation_id: conversation_id.clone(),
                message_id,
                request_id: id.clone(),
            },
        };
        let result = self.send_message_mutation(index, request);
        let delete = self.deleting.as_mut().unwrap();
        delete.error = result.err().map(str::to_owned);
        delete.request = result.ok().map(|()| MutationRequest {
            id,
            deadline: Instant::now() + CONFIRM_TIMEOUT,
        });
        cx.notify();
    }

    pub(super) fn finish_edit(&mut self, index: usize, request_id: &str, _cx: &mut Context<Self>) {
        if self.editing.as_ref().is_some_and(|edit| {
            edit.target.origin == self.servers[index].origin
                && edit
                    .request
                    .as_ref()
                    .is_some_and(|request| request.id == request_id)
        }) {
            self.cancel_message_edit();
        }
    }

    pub(super) fn finish_delete(&mut self, index: usize, request_id: &str) {
        if self.deleting.as_ref().is_some_and(|delete| {
            delete.target.origin == self.servers[index].origin
                && delete
                    .request
                    .as_ref()
                    .is_some_and(|request| request.id == request_id)
        }) {
            self.deleting = None;
        }
    }

    pub(super) fn reject_mutation(&mut self, index: usize, request_id: &str, message: String) {
        let origin = &self.servers[index].origin;
        if let Some(edit) = self.editing.as_mut().filter(|edit| {
            &edit.target.origin == origin
                && edit
                    .request
                    .as_ref()
                    .is_some_and(|request| request.id == request_id)
        }) {
            edit.request = None;
            edit.error = Some(message);
        } else if let Some(delete) = self.deleting.as_mut().filter(|delete| {
            &delete.target.origin == origin
                && delete
                    .request
                    .as_ref()
                    .is_some_and(|request| request.id == request_id)
        }) {
            delete.request = None;
            delete.error = Some(message);
        }
    }

    fn valid_action_target(&self, target: &MessageTarget, edit: bool) -> bool {
        let Some(index) = self.target_index(target) else {
            return false;
        };
        if let Some(message) = self.action_message(index, target.id) {
            return if edit {
                message.can_edit
            } else {
                message.can_delete
            };
        }
        // On reconnect, wait for history before deciding whether the target disappeared.
        let server = &self.servers[index];
        match &target.thread {
            MessageThread::Channel(id) => {
                server
                    .chat
                    .conversation
                    .as_ref()
                    .is_some_and(|channel| !channel.loaded)
                    && server.channels.iter().any(|channel| {
                        &channel.id == id
                            && channel.kind == ChannelKind::Text
                            && (!edit || !channel.archived)
                    })
            }
            MessageThread::Direct(_) => {
                server
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .is_some_and(|open| !open.loaded)
                    && self.direct_available(index)
            }
        }
    }

    pub(super) fn edit_last_message(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_some() || self.attachment_picking {
            return;
        }
        let Some(index) = self.selected else {
            return;
        };
        let latest = {
            let server = &self.servers[index];
            if let Some(open) = &server.chat.direct.open {
                open.messages.keys().rev().copied().find(|id| {
                    self.action_message(index, *id)
                        .is_some_and(|message| message.can_edit)
                })
            } else {
                server.chat.conversation.as_ref().and_then(|conversation| {
                    conversation.messages.keys().rev().copied().find(|id| {
                        self.action_message(index, *id)
                            .is_some_and(|message| message.can_edit)
                    })
                })
            }
        };
        let Some(id) = latest else {
            return;
        };
        let Some(target) = self.current_message_target(index, id) else {
            return;
        };
        self.start_message_edit(target, cx);
    }

    fn focus_message_ids(&self, index: usize) -> Option<Vec<i64>> {
        if self.selected != Some(index) {
            return None;
        }
        let server = self.servers.get(index)?;
        if let Some(open) = server.chat.direct.open.as_ref() {
            Some(open.messages.keys().copied().collect())
        } else if !self.dm_view {
            Some(
                server
                    .chat
                    .conversation
                    .as_ref()?
                    .messages
                    .keys()
                    .copied()
                    .collect(),
            )
        } else {
            None
        }
    }

    fn focus_adjacent_message(
        &mut self,
        index: usize,
        current_id: i64,
        direction: isize,
    ) -> Option<i64> {
        let ids = self.focus_message_ids(index)?;
        let position = ids.iter().position(|id| *id == current_id)?;
        let next = if direction < 0 {
            position.checked_sub(1).and_then(|at| ids.get(at).copied())
        } else {
            ids.get(position + 1).copied()
        }?;
        self.focused_message = Some(FocusedMessage { index, id: next });
        self.focus_message_row = true;
        Some(next)
    }

    pub(super) fn handle_message_row_key(
        &mut self,
        index: usize,
        id: i64,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<i64> {
        if window.focused(cx) != Some(self.message_focus.clone()) {
            return None;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = &event.keystroke.modifiers;
        let plain = !modifiers.control && !modifiers.platform && !modifiers.alt && !modifiers.shift;
        if plain && (key == "up" || key == "down") {
            let next = self.focus_adjacent_message(index, id, if key == "up" { -1 } else { 1 });
            if next.is_some() {
                cx.notify();
                cx.stop_propagation();
            }
            return next;
        }
        let context_menu_key = (key == "f10"
            && modifiers.shift
            && !modifiers.control
            && !modifiers.platform
            && !modifiers.alt)
            || (matches!(key, "menu" | "contextmenu" | "context_menu")
                && !modifiers.control
                && !modifiers.platform
                && !modifiers.alt);
        if context_menu_key {
            let position = self
                .message_bounds
                .borrow()
                .get(&(index, id))
                .map(|bounds| gpui::point(bounds.origin.x + px(16.0), bounds.origin.y + px(16.0)))
                .unwrap_or_else(|| window.mouse_position());
            self.open_message_menu(index, id, position, cx);
            cx.stop_propagation();
        }
        None
    }

    pub(super) fn handle_message_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.message_menu.is_none() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = &event.keystroke.modifiers;
        let no_command = !modifiers.control && !modifiers.platform && !modifiers.alt;
        let plain = no_command && !modifiers.shift;
        if key == "escape" {
            if let Some(menu) = self.message_menu.take() {
                self.focused_message = Some(FocusedMessage {
                    index: menu.index,
                    id: menu.id,
                });
                self.focus_message_row = true;
            }
            cx.notify();
            cx.stop_propagation();
            return;
        }
        if (plain && matches!(key, "down" | "up")) || (no_command && key == "tab") {
            let count = self
                .message_menu_item_count
                .min(self.message_menu_item_focuses.len());
            if count == 0 {
                cx.stop_propagation();
                return;
            }
            let forward = key == "down" || (key == "tab" && !modifiers.shift);
            let focused = window.focused(cx);
            let current = self.message_menu_item_focuses[..count]
                .iter()
                .position(|handle| Some(handle.clone()) == focused);
            let next = match current {
                Some(index) if forward => (index + 1) % count,
                Some(index) => (index + count - 1) % count,
                None if forward => 0,
                None => count - 1,
            };
            let handle = self.message_menu_item_focuses[next].clone();
            window.focus(&handle, cx);
            cx.stop_propagation();
        }
    }

    pub(super) fn open_message_menu(
        &mut self,
        index: usize,
        id: i64,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.profile_popup = None;
        if !matches!(self.servers[index].chat.connection, Conn::Online(_))
            || self.editing.is_some()
            || self.attachment_picking
        {
            self.message_menu = None;
            cx.notify();
            return;
        }
        if self.action_message(index, id).is_none() {
            self.message_menu = None;
            cx.notify();
            return;
        }
        self.message_menu = Some(MessageMenu {
            index,
            id,
            position,
        });
        self.focused_message = Some(FocusedMessage { index, id });
        self.focus_message_row = false;
        self.focus_message_menu = true;
        cx.notify();
    }

    pub(super) fn prune_message_actions(&mut self) {
        if self.message_menu.as_ref().is_some_and(|menu| {
            !matches!(
                self.servers
                    .get(menu.index)
                    .map(|server| &server.chat.connection),
                Some(Conn::Online(_))
            ) || self.editing.is_some()
                || self.attachment_picking
                || self.action_message(menu.index, menu.id).is_none()
        }) {
            self.message_menu = None;
        }
        if self
            .editing
            .as_ref()
            .is_some_and(|edit| !self.valid_action_target(&edit.target, true))
        {
            self.cancel_message_edit();
        }
        if self
            .deleting
            .as_ref()
            .is_some_and(|delete| !self.valid_action_target(&delete.target, false))
        {
            self.deleting = None;
        }
    }

    pub(super) fn fail_unconfirmed_mutations(
        &mut self,
        disconnected: Option<usize>,
        now: Instant,
    ) -> bool {
        let origin = disconnected.map(|index| &self.servers[index].origin);
        let failed = |target: &MessageTarget, request: Option<&MutationRequest>| {
            request.is_some_and(|request| {
                origin.map_or(now >= request.deadline, |origin| origin == &target.origin)
            })
        };
        let error = "No confirmation received. Check the message before retrying.";
        let mut changed = false;
        if let Some(edit) = self
            .editing
            .as_mut()
            .filter(|edit| failed(&edit.target, edit.request.as_ref()))
        {
            edit.request = None;
            edit.error = Some(error.into());
            changed = true;
        }
        if let Some(delete) = self
            .deleting
            .as_mut()
            .filter(|delete| failed(&delete.target, delete.request.as_ref()))
        {
            delete.request = None;
            delete.error = Some(error.into());
            changed = true;
        }
        changed
    }
}

fn menu_item(
    palette: Palette,
    focus: &FocusHandle,
    id: impl Into<gpui::SharedString>,
    label: impl Into<gpui::SharedString>,
    icon: &'static [u8],
    activate: impl Fn(&mut ShellState, &mut Context<ShellState>) + 'static,
    cx: &mut Context<ShellState>,
) -> gpui::Stateful<Div> {
    let id = id.into();
    let label = label.into();
    div()
        .id(id.clone())
        .debug_selector(|| id.to_string())
        .track_focus(focus)
        .tab_stop(true)
        .role(gpui::Role::MenuItem)
        .aria_label(label.clone())
        .cursor_pointer()
        .w_full()
        .h(px(36.0))
        .px_3()
        .flex()
        .flex_row()
        .items_center()
        .gap_3()
        .rounded(px(8.0))
        .text_sm()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(col(palette.text))
        .hover(|this| {
            this.bg(col(palette.hover())).shadow(vec![
                gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.outline()))
                    .spread_radius(px(1.0)),
            ])
        })
        .focus(|this| {
            this.bg(col(palette.selection_fill()))
                .shadow(vec![
                    gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.accent))
                        .spread_radius(px(1.5)),
                ])
                .text_color(col(palette.text))
        })
        .on_click(cx.listener(move |this, _, _, cx| activate(this, cx)))
        .child(
            gpui::svg()
                .data(icon)
                .size(px(17.0))
                .flex_none()
                .text_color(col(palette.secondary_text())),
        )
        .child(label)
}

fn action_button(
    palette: Palette,
    id: impl Into<gpui::SharedString>,
    label: &'static str,
    activate: impl Fn(&mut ShellState, &mut Context<ShellState>) + 'static,
    cx: &mut Context<ShellState>,
) -> gpui::Stateful<Div> {
    let id = id.into();
    div()
        .id(id.clone())
        .debug_selector(|| id.to_string())
        .focusable()
        .tab_stop(true)
        .role(gpui::Role::Button)
        .aria_label(label)
        .cursor_pointer()
        .rounded(px(6.0))
        .border_1()
        .border_color(col(palette.outline()))
        .px_2()
        .py_1()
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(col(palette.text))
        .hover(|this| {
            this.bg(col(palette.hover()))
                .border_color(col(palette.outline()))
                .text_color(col(palette.text))
        })
        .focus(|this| {
            this.border_color(col(palette.accent))
                .bg(col(palette.selection_fill()))
                .text_color(col(palette.text))
        })
        .on_click(cx.listener(move |this, _, _, cx| activate(this, cx)))
        .child(label)
}

impl ShellState {
    pub(super) fn message_buttons(
        &self,
        index: usize,
        id: i64,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> (Vec<gpui::AnyElement>, usize) {
        let mut buttons = Vec::new();
        let mut item_focuses = 0usize;
        if !matches!(self.servers[index].chat.connection, Conn::Online(_)) {
            return (buttons, item_focuses);
        }
        let Some(message) = self.action_message(index, id) else {
            return (buttons, item_focuses);
        };
        let body = message.body.to_owned();
        let author_name = message.author_name.to_owned();
        let attachments = message.attachments.to_vec();
        let can_edit = message.can_edit;
        let can_delete = message.can_delete;
        let can_reply = self.editing.is_none()
            && match self.thread_at(index) {
                Some((thread, true)) => {
                    self.direct_available(index)
                        && self.servers[index]
                            .chat
                            .direct
                            .open
                            .as_ref()
                            .is_some_and(|open| open.conversation_id == thread)
                }
                Some((thread, false)) => self.servers[index]
                    .channels
                    .iter()
                    .any(|channel| channel.id == thread && !channel.archived),
                None => false,
            };
        if can_reply {
            let reply_body = body.clone();
            let focus = &self.message_menu_item_focuses[item_focuses];
            item_focuses += 1;
            buttons.push(
                menu_item(
                    palette,
                    focus,
                    format!("reply-menu-{index}-{id}"),
                    "Reply",
                    include_bytes!("../../assets/reply.svg"),
                    move |this, cx| {
                        this.message_menu = None;
                        this.focus_message_row = true;
                        if this.start_reply(index, id, author_name.clone(), &reply_body) {
                            this.focus_composer = true;
                        }
                        cx.notify();
                    },
                    cx,
                )
                .into_any_element(),
            );
        }
        for attachment in attachments {
            let key = attachment_media_key(&self.servers[index].origin, &attachment.id);
            let pending =
                self.download_pending.contains(&key) || self.download_paths.contains_key(&key);
            let label = if pending {
                format!("Downloading {}…", attachment.name)
            } else {
                format!("Download {}", attachment.name)
            };
            let download_origin = self.servers[index].origin.clone();
            let download_attachment = attachment.clone();
            let focus = &self.message_menu_item_focuses[item_focuses];
            item_focuses += 1;
            buttons.push(
                menu_item(
                    palette,
                    focus,
                    format!("download-{index}-{id}-{}", attachment.id),
                    label,
                    include_bytes!("../../assets/download.svg"),
                    move |this, cx| {
                        this.message_menu = None;
                        this.focus_message_row = true;
                        this.download_attachment(
                            download_origin.clone(),
                            download_attachment.clone(),
                            cx,
                        );
                        cx.notify();
                    },
                    cx,
                )
                .into_any_element(),
            );
        }
        if let Some(url) = link_spans(&body).into_iter().next().map(|span| span.url) {
            let focus = &self.message_menu_item_focuses[item_focuses];
            item_focuses += 1;
            buttons.push(
                menu_item(
                    palette,
                    focus,
                    format!("copy-link-{index}-{id}"),
                    "Copy Link",
                    include_bytes!("../../assets/copy.svg"),
                    move |this, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                        this.message_menu = None;
                        this.focus_message_row = true;
                        cx.notify();
                    },
                    cx,
                )
                .into_any_element(),
            );
        }
        if can_edit
            && self.editing.is_none()
            && !self.attachment_picking
            && let Some(target) = self.current_message_target(index, id)
        {
            let focus = &self.message_menu_item_focuses[item_focuses];
            item_focuses += 1;
            buttons.push(
                menu_item(
                    palette,
                    focus,
                    format!("edit-{index}-{id}"),
                    "Edit",
                    include_bytes!("../../assets/pencil.svg"),
                    move |this, cx| {
                        this.start_message_edit(target.clone(), cx);
                    },
                    cx,
                )
                .into_any_element(),
            );
        }
        if !body.is_empty() {
            let clipboard_body = body.clone();
            let focus = &self.message_menu_item_focuses[item_focuses];
            item_focuses += 1;
            buttons.push(
                menu_item(
                    palette,
                    focus,
                    format!("copy-{index}-{id}"),
                    "Copy Text",
                    include_bytes!("../../assets/copy.svg"),
                    move |this, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(clipboard_body.clone()));
                        this.message_menu = None;
                        this.focus_message_row = true;
                        cx.notify();
                    },
                    cx,
                )
                .into_any_element(),
            );
        }
        if can_delete
            && self
                .deleting
                .as_ref()
                .is_none_or(|delete| delete.request.is_none())
            && let Some(target) = self.current_message_target(index, id)
        {
            if !buttons.is_empty() {
                buttons.push(
                    div()
                        .mx_1()
                        .my_1()
                        .h(px(1.0))
                        .bg(col(palette.hairline()))
                        .into_any_element(),
                );
            }
            let focus = &self.message_menu_item_focuses[item_focuses];
            item_focuses += 1;
            buttons.push(
                menu_item(
                    palette,
                    focus,
                    format!("delete-{index}-{id}"),
                    "Delete",
                    include_bytes!("../../assets/trash-2.svg"),
                    move |this, cx| {
                        this.message_menu = None;
                        this.focus_message_row = true;
                        this.start_message_delete(target.clone());
                        cx.notify();
                    },
                    cx,
                )
                .into_any_element(),
            );
        }
        (buttons, item_focuses)
    }

    pub(super) fn delete_prompt(
        &self,
        index: usize,
        id: i64,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let delete = self.deleting.as_ref().filter(|delete| {
            delete.target.id == id && self.target_index(&delete.target) == Some(index)
        })?;
        let mut prompt = div()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(8.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.surface))
            .px_3()
            .py_2()
            .text_sm();
        if delete.request.is_some() {
            return Some(
                prompt.child(
                    div()
                        .id(format!("delete-pending-{index}-{id}"))
                        .debug_selector(|| format!("delete-pending-{index}-{id}"))
                        .child("Deleting message…"),
                ),
            );
        }
        if let Some(error) = &delete.error {
            prompt = prompt.child(
                div()
                    .id(format!("delete-error-{index}-{id}"))
                    .debug_selector(|| format!("delete-error-{index}-{id}"))
                    .text_xs()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        Some(
            prompt
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(col(palette.text))
                        .child("Permanently delete this message?"),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(action_button(
                            palette,
                            format!("delete-cancel-{index}-{id}"),
                            "Cancel",
                            |this, cx| {
                                this.deleting = None;
                                cx.notify();
                            },
                            cx,
                        ))
                        .child(action_button(
                            palette,
                            format!("delete-confirm-{index}-{id}"),
                            "Delete message",
                            |this, cx| {
                                this.confirm_message_delete(cx);
                            },
                            cx,
                        )),
                ),
        )
    }

    pub(super) fn edit_composer(
        &self,
        index: usize,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let edit = self.editing.as_ref()?;
        let channel = matches!(edit.target.thread, MessageThread::Channel(_));
        let pending = edit.request.is_some();
        let mut block = div()
            .id("edit-composer")
            .debug_selector(|| "edit-composer".into())
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .py_3()
            .bg(col(palette.surface))
            .border_t_1()
            .border_color(col(palette.hairline()))
            .child(
                div()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(col(palette.text))
                    .child("Editing message"),
            );
        if let Some(reply) = self
            .action_message(index, edit.target.id)
            .and_then(|message| message.reply)
        {
            block = block.child(
                div()
                    .rounded_r(px(6.0))
                    .border_l_2()
                    .border_color(col(palette.accent_text()))
                    .bg(col(palette.raised()))
                    .pl_2()
                    .pr_2()
                    .py_1()
                    .text_xs()
                    .text_color(col(palette.muted()))
                    .child(reply_quote_text(reply)),
            );
        }
        if !edit.attachments.is_empty() {
            block = block.child(
                div()
                    .id("edit-original-attachments")
                    .debug_selector(|| "edit-original-attachments".into())
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_1()
                    .text_xs()
                    .text_color(col(palette.muted()))
                    .child("Attachments (read-only):")
                    .children(edit.attachments.iter().map(|(name, size)| {
                        div()
                            .rounded(px(6.0))
                            .bg(col(palette.raised()))
                            .px_2()
                            .py_1()
                            .text_color(col(palette.secondary_text()))
                            .child(format!("{name} · {}", media::format_size(*size)))
                    })),
            );
        }
        if let Some(error) = &edit.error {
            block = block.child(
                div()
                    .id("edit-error")
                    .debug_selector(|| "edit-error".into())
                    .text_xs()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        let members: Vec<_> = if channel && self.mention_picker_open {
            let server = &self.servers[index];
            server
                .members
                .iter()
                .filter(|member| member.id != server.self_id)
                .map(|member| MentionChip {
                    id: member.id.clone(),
                    display_name: member.display_name.clone(),
                })
                .collect()
        } else {
            Vec::new()
        };
        block = block.children(composer_extras(
            palette,
            index,
            None,
            &edit.mentions,
            self.mention_picker_open,
            &members,
            channel,
            false,
            self.emote_search.clone(),
            &[],
            &self.thumbnails,
            cx,
        ));
        let mut input = div()
            .flex()
            .items_center()
            .gap_2()
            .child(div().flex_1().min_w_0().child(edit.input.clone()));
        if pending {
            input = input
                .capture_key_down(|event, _, cx| {
                    if event.keystroke.key != "tab" {
                        cx.stop_propagation();
                    }
                })
                .child(
                    div()
                        .id("edit-pending")
                        .debug_selector(|| "edit-pending".into())
                        .text_xs()
                        .text_color(col(palette.muted()))
                        .child("Saving…"),
                );
        } else {
            if channel {
                input = input.child(
                    ui::focusable_button(
                        palette,
                        "edit-mention",
                        "Mention",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_mention_picker(index);
                        cx.notify();
                    })),
                );
            }
            input = input
                .child(
                    ui::focusable_button(
                        palette,
                        "edit-cancel",
                        "Cancel",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.cancel_message_edit();
                        cx.notify();
                    })),
                )
                .child(
                    ui::focusable_button(palette, "edit-save", "Save", ui::ButtonKind::Primary)
                        .on_click(cx.listener(|this, _, _, cx| this.submit_message_edit(cx))),
                );
        }
        Some(block.child(input))
    }
}
