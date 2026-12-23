use super::*;
use gpui::{AnyElement, Element, ElementId, GlobalElementId, InspectorElementId, LayoutId, Pixels};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

impl ShellState {
    pub(super) fn apply_message_mutation(
        &mut self,
        index: usize,
        event: TextEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            TextEvent::EditAccepted {
                request_id,
                message,
            } => {
                self.edit_channel_message(index, message);
                self.finish_edit(index, &request_id, cx);
            }
            TextEvent::DeleteAccepted {
                request_id,
                channel_id,
                message_id,
            } => {
                self.finish_delete(index, &request_id);
                self.remove_channel_message(index, &channel_id, message_id);
            }
            TextEvent::DirectEditAccepted {
                request_id,
                message,
            } => {
                self.edit_direct_message(index, message);
                self.finish_edit(index, &request_id, cx);
            }
            TextEvent::DirectDeleteAccepted {
                request_id,
                conversation_id,
                message_id,
            } => {
                self.finish_delete(index, &request_id);
                self.remove_direct_message(index, &conversation_id, message_id, None);
            }
            TextEvent::MutationRejected {
                request_id,
                message,
            } => {
                self.reject_mutation(index, &request_id, message);
            }
            TextEvent::MessageEdited { message } => self.edit_channel_message(index, message),
            TextEvent::MessageDeleted {
                channel_id,
                message_id,
                summary,
            } => {
                self.remove_channel_message(index, &channel_id, message_id);
                if let Some(summary) = summary {
                    self.servers[index]
                        .chat
                        .channel_summaries
                        .insert(summary.channel_id.clone(), summary);
                }
            }
            TextEvent::DirectMessageEdited { message } => self.edit_direct_message(index, message),
            TextEvent::DirectMessageDeleted {
                conversation_id,
                message_id,
                last_message,
                last_read_message_id,
                unread_count,
                mention_count,
            } => {
                self.remove_direct_message(index, &conversation_id, message_id, Some(last_message));
                if let Some(conversation) = self.servers[index]
                    .chat
                    .direct
                    .conversations
                    .iter_mut()
                    .find(|conversation| conversation.id == conversation_id)
                {
                    conversation.last_read_message_id = last_read_message_id;
                    conversation.unread_count = unread_count;
                    conversation.mention_count = mention_count;
                }
            }
            _ => unreachable!("expected a message mutation event"),
        }
        cx.notify();
    }

    fn visible_message_in(&self, index: usize, id: i64, direct: bool, thread_id: &str) -> bool {
        self.current_message_target(index, id)
            .is_some_and(|target| match target.thread {
                MessageThread::Channel(channel_id) => !direct && channel_id == thread_id,
                MessageThread::Direct(conversation_id) => direct && conversation_id == thread_id,
            })
    }

    fn edit_channel_message(&mut self, index: usize, message: TextMessage) {
        let id = message.id;
        let pending = self
            .pending_reply
            .as_ref()
            .is_some_and(|reply| reply.id == id)
            && self.visible_message_in(index, id, false, &message.channel_id);
        let chat = &mut self.servers[index].chat;
        let Some(conversation) = chat
            .conversation
            .as_mut()
            .filter(|conversation| conversation.channel_id == message.channel_id)
        else {
            return;
        };
        let retained = conversation.messages.get(&id);
        if retained.is_some_and(|row| row.message.edited_at_unix_ms > message.edited_at_unix_ms) {
            return;
        }
        let newer =
            retained.is_none_or(|row| row.message.edited_at_unix_ms < message.edited_at_unix_ms);
        let mut changed = false;
        if newer {
            let mut excerpt = None;
            for row in conversation.messages.values_mut() {
                changed |= update_quote(&mut row.message.reply_to, id, &message.body, &mut excerpt);
            }
            if pending && let Some(reply) = &mut self.pending_reply {
                reply.excerpt = excerpt.unwrap_or_else(|| reply_excerpt(&message.body));
            }
        }
        if let Some(row) = conversation.messages.get_mut(&id) {
            if newer {
                row.message.body = message.body;
                row.message.mentions = message.mentions;
                row.message.edited_at_unix_ms = message.edited_at_unix_ms;
                row.message.preview = message.preview;
                if message.reply_to.is_none() {
                    row.message.reply_to = None;
                }
                changed = true;
            } else {
                changed |= complete_preview(&mut row.message.preview, message.preview);
            }
        }
        if changed {
            chat.viewport.preserve();
        }
    }

    pub(super) fn apply_channel_preview(
        &mut self,
        index: usize,
        channel_id: &str,
        id: i64,
        preview: LinkPreview,
    ) {
        let chat = &mut self.servers[index].chat;
        if let Some(conversation) = &mut chat.conversation
            && conversation.channel_id == channel_id
            && let Some(row) = conversation.messages.get_mut(&id)
            && row.message.preview.as_ref() != Some(&preview)
        {
            row.message.preview = Some(preview);
            chat.viewport.preserve();
        }
    }

    fn edit_direct_message(&mut self, index: usize, message: DirectMessage) {
        let id = message.id;
        let conversation_id = message.conversation_id.clone();
        let incoming_revision = message.edited_at_unix_ms;
        let pending = self
            .pending_reply
            .as_ref()
            .is_some_and(|reply| reply.id == id)
            && self.visible_message_in(index, id, true, &conversation_id);
        let mut open_changed = false;
        let mut replace_last = false;
        {
            let direct = &mut self.servers[index].chat.direct;
            let mut open = direct
                .open
                .as_mut()
                .filter(|open| open.conversation_id == conversation_id);
            let mut conversation = direct
                .conversations
                .iter_mut()
                .find(|row| row.id == conversation_id);
            let existing = open
                .as_ref()
                .and_then(|open| open.messages.get(&id))
                .map(|row| row.message.edited_at_unix_ms)
                .into_iter()
                .chain(
                    conversation
                        .as_ref()
                        .and_then(|row| row.last_message.as_ref())
                        .filter(|last| last.id == id)
                        .map(|last| last.edited_at_unix_ms),
                )
                .max();
            if existing.is_some_and(|revision| revision > incoming_revision) {
                return;
            }
            let is_newer = existing.is_none_or(|revision| revision < incoming_revision);
            let mut excerpt = None;
            if is_newer {
                if let Some(open) = &mut open {
                    for row in open.messages.values_mut() {
                        open_changed |= update_quote(
                            &mut row.message.reply_to,
                            id,
                            &message.body,
                            &mut excerpt,
                        );
                    }
                }
                if let Some(last) = conversation
                    .as_mut()
                    .and_then(|conversation| conversation.last_message.as_mut())
                {
                    update_quote(&mut last.reply_to, id, &message.body, &mut excerpt);
                }
                if pending && let Some(reply) = &mut self.pending_reply {
                    reply.excerpt = excerpt.unwrap_or_else(|| reply_excerpt(&message.body));
                }
            }
            if let Some(row) = open.as_mut().and_then(|open| open.messages.get_mut(&id)) {
                open_changed |=
                    update_direct_contents(&mut row.message, DirectEdit::from(message.clone()));
            }
            if let Some(conversation) = conversation {
                let last_id = conversation.last_message.as_ref().map(|last| last.id);
                if last_id == Some(id) {
                    if let Some(last) = conversation.last_message.as_mut() {
                        update_direct_contents(last, DirectEdit::from(message));
                    }
                } else if last_id.is_none_or(|last_id| id > last_id) {
                    conversation.last_message = Some(message);
                    replace_last = true;
                }
            }
            if open_changed && let Some(open) = open {
                open.viewport.preserve();
            }
        }
        if replace_last {
            Self::sort_direct_conversations(&mut self.servers[index].chat.direct.conversations);
            self.refresh_direct_last_deadlines(index, Instant::now());
        }
    }

    fn remove_channel_message(&mut self, index: usize, channel_id: &str, id: i64) {
        let selected_target =
            self.is_composer_target(id) && self.visible_message_in(index, id, false, channel_id);
        let chat = &mut self.servers[index].chat;
        for item in &mut chat.pending {
            if item.is_for_channel(channel_id) && item.reply_to_id == Some(id) {
                item.reply_to_id = None;
            }
        }
        let Some(conversation) = chat
            .conversation
            .as_mut()
            .filter(|row| row.channel_id == channel_id)
        else {
            return;
        };
        let removed = conversation.messages.remove(&id).is_some();
        let mut changed = removed;
        for row in conversation.messages.values_mut() {
            changed |= clear_quote(&mut row.message.reply_to, |target| target == id);
        }
        if changed {
            chat.viewport.preserve();
        }
        if selected_target {
            self.clear_removed_target(id);
        }
        if removed {
            self.prune_media_state();
            self.prune_message_actions();
        }
    }

    fn remove_direct_message(
        &mut self,
        index: usize,
        thread_id: &str,
        id: i64,
        authoritative_last: Option<Option<DirectMessage>>,
    ) {
        let selected_target =
            self.is_composer_target(id) && self.visible_message_in(index, id, true, thread_id);
        let chat = &mut self.servers[index].chat;
        for item in &mut chat.pending {
            if item.is_for_direct(thread_id) && item.reply_to_id == Some(id) {
                item.reply_to_id = None;
            }
        }
        let direct = &mut chat.direct;
        let open = direct
            .open
            .as_mut()
            .filter(|open| open.conversation_id == thread_id);
        let mut removed = false;
        if let Some(open) = open {
            removed = open.messages.remove(&id).is_some();
            let mut changed = removed;
            for row in open.messages.values_mut() {
                changed |= clear_quote(&mut row.message.reply_to, |target| target == id);
            }
            if changed {
                open.viewport.preserve();
            }
        }
        if let Some(conversation) = direct
            .conversations
            .iter_mut()
            .find(|row| row.id == thread_id)
        {
            let last = &mut conversation.last_message;
            let old_id = last.as_ref().map(|message| message.id);
            if let Some(message) = last {
                clear_quote(&mut message.reply_to, |target| target == id);
            }
            match authoritative_last {
                Some(Some(mut message))
                    if message.conversation_id == thread_id && message.id != id =>
                {
                    if let Some(current) = last.as_mut().filter(|current| current.id == message.id)
                    {
                        update_direct_contents(current, message.into());
                    } else if old_id.is_none_or(|old| old == id || message.id > old) {
                        clear_quote(&mut message.reply_to, |target| target == id);
                        *last = Some(message);
                    }
                }
                // An ack removes the deleted preview immediately, but cannot
                // infer the server's last message from partial open history.
                _ if old_id == Some(id) => *last = None,
                _ => {}
            }
            if old_id != last.as_ref().map(|message| message.id) {
                Self::sort_direct_conversations(&mut direct.conversations);
                self.refresh_direct_last_deadlines(index, Instant::now());
            }
        }
        if selected_target {
            self.clear_removed_target(id);
        }
        if removed {
            self.prune_media_state();
            self.prune_message_actions();
        }
    }

    fn is_composer_target(&self, id: i64) -> bool {
        self.highlight_message == Some(id)
            || self
                .pending_reply
                .as_ref()
                .is_some_and(|reply| reply.id == id)
    }

    fn clear_removed_target(&mut self, id: i64) {
        if self
            .pending_reply
            .as_ref()
            .is_some_and(|reply| reply.id == id)
        {
            self.pending_reply = None;
        }
        if self.highlight_message == Some(id) {
            self.highlight_message = None;
        }
    }

    pub(super) fn refresh_direct_last_deadlines(&mut self, index: usize, now: Instant) {
        let direct = &mut self.servers[index].chat.direct;
        // The list is already sorted by last ID, newest first.
        direct.last_deadlines.retain(|id, _| {
            direct
                .conversations
                .binary_search_by(|row| {
                    id.cmp(&row.last_message.as_ref().map_or(0, |message| message.id))
                })
                .is_ok()
        });
        for last in direct
            .conversations
            .iter()
            .filter_map(|row| row.last_message.as_ref())
        {
            let deadline = direct
                .open
                .as_ref()
                .and_then(|open| open.messages.get(&last.id))
                .and_then(|row| row.expires_at)
                .or_else(|| {
                    last.expires_in_ms
                        .map(|ms| now + Duration::from_millis(ms.max(0) as u64))
                });
            if let Some(deadline) = deadline {
                direct
                    .last_deadlines
                    .entry(last.id)
                    .and_modify(|known| *known = (*known).min(deadline))
                    .or_insert(deadline);
            }
        }
    }

    pub(super) fn prune_expired_chat_messages(&mut self, index: usize, now: Instant) -> bool {
        let chat = &mut self.servers[index].chat;
        let mut channel_expired = Vec::new();
        let mut direct_expired = Vec::new();
        if let Some(conversation) = &mut chat.conversation {
            conversation.messages.retain(|id, row| {
                if row.expires_at.is_some_and(|deadline| deadline <= now) {
                    channel_expired.push(*id);
                    false
                } else {
                    true
                }
            });
            if !channel_expired.is_empty() {
                let expired = |id| channel_expired.binary_search(&id).is_ok();
                for row in conversation.messages.values_mut() {
                    clear_quote(&mut row.message.reply_to, expired);
                }
                for item in &mut chat.pending {
                    if item.is_for_channel(&conversation.channel_id)
                        && item.reply_to_id.is_some_and(expired)
                    {
                        item.reply_to_id = None;
                    }
                }
                chat.viewport.preserve();
            }
        }
        let direct = &mut chat.direct;
        if let Some(open) = &mut direct.open {
            open.messages.retain(|id, row| {
                if row.expires_at.is_some_and(|deadline| deadline <= now)
                    || direct
                        .last_deadlines
                        .get(id)
                        .is_some_and(|deadline| *deadline <= now)
                {
                    direct_expired.push(*id);
                    false
                } else {
                    true
                }
            });
            if !direct_expired.is_empty() {
                let expired = |id| direct_expired.binary_search(&id).is_ok();
                for row in open.messages.values_mut() {
                    clear_quote(&mut row.message.reply_to, expired);
                }
                for item in &mut chat.pending {
                    if item.is_for_direct(&open.conversation_id)
                        && item.reply_to_id.is_some_and(expired)
                    {
                        item.reply_to_id = None;
                    }
                }
                open.viewport.preserve();
            }
        }
        let mut list_changed = false;
        let mut resort = false;
        for conversation in &mut direct.conversations {
            let Some(last) = &mut conversation.last_message else {
                continue;
            };
            let expired = |id| {
                direct_expired.binary_search(&id).is_ok()
                    || direct
                        .last_deadlines
                        .get(&id)
                        .is_some_and(|deadline| *deadline <= now)
            };
            if expired(last.id) {
                conversation.last_message = direct
                    .open
                    .as_ref()
                    .filter(|open| open.conversation_id == conversation.id)
                    .and_then(|open| open.messages.last_key_value())
                    .map(|(_, row)| row.message.clone());
                resort = true;
            } else {
                list_changed |= clear_quote(&mut last.reply_to, expired);
            }
        }
        if resort {
            Self::sort_direct_conversations(&mut direct.conversations);
            self.refresh_direct_last_deadlines(index, now);
        }
        let removed = !channel_expired.is_empty() || !direct_expired.is_empty();
        if removed {
            let clear_reply = self.pending_reply.as_ref().map(|reply| reply.id);
            for id in [clear_reply, self.highlight_message].into_iter().flatten() {
                if self
                    .current_message_target(index, id)
                    .is_some_and(|target| match target.thread {
                        MessageThread::Channel(_) => channel_expired.binary_search(&id).is_ok(),
                        MessageThread::Direct(_) => direct_expired.binary_search(&id).is_ok(),
                    })
                {
                    self.clear_removed_target(id);
                }
            }
            self.prune_media_state();
            self.prune_message_actions();
        }
        removed || list_changed || resort
    }
}

fn clear_quote(reply: &mut Option<ReplyPreview>, removed: impl FnOnce(i64) -> bool) -> bool {
    if reply.as_ref().is_some_and(|reply| removed(reply.id)) {
        *reply = None;
        true
    } else {
        false
    }
}

fn update_quote(
    reply: &mut Option<ReplyPreview>,
    id: i64,
    body: &str,
    excerpt: &mut Option<String>,
) -> bool {
    let Some(reply) = reply.as_mut().filter(|reply| reply.id == id) else {
        return false;
    };
    let excerpt = excerpt.get_or_insert_with(|| reply_excerpt(body));
    if reply.excerpt == *excerpt {
        return false;
    }
    reply.excerpt.clone_from(excerpt);
    true
}

fn complete_preview(preview: &mut Option<LinkPreview>, incoming: Option<LinkPreview>) -> bool {
    if preview.is_none() && incoming.is_some() {
        *preview = incoming;
        true
    } else {
        false
    }
}

#[derive(Clone)]
struct DirectEdit {
    edited_at_unix_ms: Option<i64>,
    body: String,
    preview: Option<LinkPreview>,
    has_reply: bool,
}

impl From<DirectMessage> for DirectEdit {
    fn from(message: DirectMessage) -> Self {
        Self {
            edited_at_unix_ms: message.edited_at_unix_ms,
            body: message.body,
            preview: message.preview,
            has_reply: message.reply_to.is_some(),
        }
    }
}

fn update_direct_contents(current: &mut DirectMessage, incoming: DirectEdit) -> bool {
    match incoming.edited_at_unix_ms.cmp(&current.edited_at_unix_ms) {
        std::cmp::Ordering::Greater => {
            current.body = incoming.body;
            current.edited_at_unix_ms = incoming.edited_at_unix_ms;
            current.preview = incoming.preview;
            if !incoming.has_reply {
                current.reply_to = None;
            }
            true
        }
        std::cmp::Ordering::Equal => complete_preview(&mut current.preview, incoming.preview),
        std::cmp::Ordering::Less => false,
    }
}

#[derive(Default)]
pub(super) struct TimelineViewport(Rc<RefCell<TimelineGeometry>>);

#[derive(Default)]
struct TimelineGeometry {
    rows: Vec<(i64, Bounds<Pixels>)>,
    preserve: bool,
}

impl TimelineViewport {
    fn preserve(&self) {
        self.0.borrow_mut().preserve = true;
    }

    pub(super) fn render(
        &self,
        scroll: &ScrollHandle,
        ids: impl Iterator<Item = i64>,
        pending_count: usize,
    ) -> TimelineRender {
        let ids: Vec<_> = ids.collect();
        let geometry = self.0.borrow();
        let offset = scroll.offset().y;
        let viewport_top = scroll.bounds().top();
        let anchor = if geometry.preserve && offset < px(0.0) {
            geometry
                .rows
                .iter()
                .skip_while(|(_, bounds)| bounds.bottom() + offset <= viewport_top)
                .find(|(id, _)| ids.binary_search(id).is_ok())
                .map(|(id, bounds)| {
                    (
                        *id,
                        bounds.top() + offset - viewport_top,
                        Rc::new(Cell::new(None)),
                    )
                })
        } else {
            None
        };
        TimelineRender {
            geometry: self.0.clone(),
            scroll: scroll.clone(),
            ids,
            pending_count,
            anchor,
        }
    }
}

type LayoutSlot = Rc<Cell<Option<LayoutId>>>;

pub(super) struct TimelineRender {
    geometry: Rc<RefCell<TimelineGeometry>>,
    scroll: ScrollHandle,
    ids: Vec<i64>,
    pending_count: usize,
    anchor: Option<(i64, Pixels, LayoutSlot)>,
}

impl TimelineRender {
    pub(super) fn row(&self, id: i64, row: AnyElement) -> AnyElement {
        if let Some((_, _, slot)) = self.anchor.as_ref().filter(|(anchor, _, _)| *anchor == id) {
            LayoutTracked {
                child: row,
                tracking: Tracking::Record(slot.clone()),
            }
            .into_any()
        } else {
            row
        }
    }

    pub(super) fn finish(
        self,
        viewport: impl ParentElement + IntoElement,
        column: Div,
    ) -> AnyElement {
        let Self {
            geometry,
            scroll,
            ids,
            pending_count,
            anchor,
        } = self;
        let tracked_scroll = scroll.clone();
        let column = column.on_children_prepainted(move |bounds, _, _| {
            let mut geometry = geometry.borrow_mut();
            geometry.preserve = false;
            geometry.rows.clear();
            let skip = bounds.len() - pending_count - ids.len();
            let offset = tracked_scroll.offset().y;
            geometry
                .rows
                .extend(ids.iter().copied().zip(bounds.into_iter().skip(skip)).map(
                    |(id, mut bounds)| {
                        bounds.origin.y -= offset;
                        (id, bounds)
                    },
                ));
        });
        let viewport = viewport.child(column).into_any_element();
        if let Some((_, relative_top, slot)) = anchor {
            LayoutTracked {
                child: viewport,
                tracking: Tracking::Restore {
                    slot,
                    relative_top,
                    scroll,
                },
            }
            .into_any()
        } else {
            viewport
        }
    }
}

// Set the scroll before the viewport prepaints its children, using the new
// layout of the same message rather than the old absolute scroll offset.
struct LayoutTracked {
    child: AnyElement,
    tracking: Tracking,
}

enum Tracking {
    Record(LayoutSlot),
    Restore {
        slot: LayoutSlot,
        relative_top: Pixels,
        scroll: ScrollHandle,
    },
}

impl Element for LayoutTracked {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let layout = self.child.request_layout(window, cx);
        if let Tracking::Record(slot) = &self.tracking {
            slot.set(Some(layout));
        }
        (layout, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Tracking::Restore {
            slot,
            relative_top,
            scroll,
        } = &self.tracking
            && let Some(layout) = slot.get()
        {
            let mut offset = scroll.offset();
            offset.y = bounds.top() + *relative_top - window.layout_bounds(layout).top();
            scroll.set_offset(offset);
        }
        self.child.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        _: &mut (),
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.child.paint(window, cx);
    }
}
