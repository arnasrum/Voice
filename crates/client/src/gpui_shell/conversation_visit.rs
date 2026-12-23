use super::ShellState;

enum Divider {
    Pending(Option<i64>),
    Anchored(Option<i64>),
}

pub(super) struct ConversationVisit {
    divider: Divider,
    unseen: usize,
}

impl Default for ConversationVisit {
    fn default() -> Self {
        Self::new(None)
    }
}

impl ConversationVisit {
    pub(super) fn new(read_marker: Option<i64>) -> Self {
        Self {
            divider: Divider::Pending(read_marker),
            unseen: 0,
        }
    }

    pub(super) fn refresh_marker(&mut self, read_marker: impl FnOnce() -> Option<i64>) {
        if let Divider::Pending(marker) = &mut self.divider {
            *marker = read_marker();
        }
    }

    pub(super) fn observe_history<'a>(
        &mut self,
        before: Option<i64>,
        messages: impl Iterator<Item = (i64, &'a str)>,
        self_id: &str,
    ) {
        if before.is_none()
            && let Divider::Pending(marker) = self.divider
        {
            let first_unread = messages
                .filter(|(id, author)| *author != self_id && marker.is_none_or(|read| *id > read))
                .map(|(id, _)| id)
                .min();
            self.divider = Divider::Anchored(first_unread);
        }
    }

    pub(super) fn unread_divider(&self) -> Option<i64> {
        match self.divider {
            Divider::Pending(_) => None,
            Divider::Anchored(id) => id,
        }
    }

    pub(super) fn unseen_count(&self) -> usize {
        self.unseen
    }

    pub(super) fn clear_unseen(&mut self) {
        self.unseen = 0;
    }

    pub(super) fn note_live_message(&mut self, following: bool, visible: bool) {
        if following {
            self.clear_unseen();
        } else if visible {
            self.unseen += 1;
        }
    }
}

pub(super) enum VisitTarget<'a> {
    Channel(&'a str),
    Direct(&'a str),
}

impl ShellState {
    pub(super) fn advance_visit_read(
        &mut self,
        index: usize,
        target: VisitTarget<'_>,
        message_id: Option<i64>,
    ) {
        let Some(message_id) = message_id.filter(|_| self.selected == Some(index)) else {
            return;
        };
        let chat = &self.servers[index].chat;
        match (&chat.direct.open, target) {
            (Some(open), VisitTarget::Direct(id)) if open.conversation_id == id => {
                self.send_direct_mark_read(index, id, Some(message_id));
            }
            (None, VisitTarget::Channel(id))
                if !self.dm_view
                    && chat
                        .conversation
                        .as_ref()
                        .is_some_and(|open| open.channel_id == id) =>
            {
                self.send_channel_mark_read(index, id, Some(message_id));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::ConversationVisit;

    #[test]
    fn visit_uses_the_server_marker_and_skips_own_messages() {
        let messages = [(1, "bob"), (2, "me"), (3, "bob"), (4, "carol"), (5, "bob")];
        for (marker, expected) in [(Some(1), Some(3)), (Some(5), None), (None, Some(1))] {
            let mut visit = ConversationVisit::new(marker);
            visit.observe_history(None, messages.into_iter(), "me");
            assert_eq!(visit.unread_divider(), expected);
        }
    }

    #[test]
    fn older_pages_do_not_anchor_or_move_the_divider() {
        let mut visit = ConversationVisit::default();
        visit.observe_history(Some(5), [(1, "bob")].into_iter(), "me");
        assert_eq!(visit.unread_divider(), None);

        visit.refresh_marker(|| Some(2));
        let latest = [(2, "bob"), (3, "me"), (4, "bob")];
        visit.observe_history(None, latest.into_iter(), "me");
        assert_eq!(visit.unread_divider(), Some(4));

        visit.refresh_marker(|| Some(4));
        visit.observe_history(Some(2), [(1, "bob")].into_iter(), "me");
        visit.observe_history(None, [(5, "bob")].into_iter(), "me");
        assert_eq!(visit.unread_divider(), Some(4));
    }

    #[test]
    fn an_empty_latest_page_still_anchors_the_visit() {
        let mut visit = ConversationVisit::default();
        visit.observe_history(None, std::iter::empty(), "me");
        visit.observe_history(None, [(1, "bob")].into_iter(), "me");
        assert_eq!(visit.unread_divider(), None);
    }
}
