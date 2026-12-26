use super::*;

const WORKER_STOPPED: &str = "The background worker stopped.";

pub(super) struct PendingSend {
    pub(super) id: String,
    target: UploadTarget,
    pub(super) body: String,
    pub(super) reply_to_id: Option<i64>,
    pub(super) mentions: Vec<String>,
    pub(super) attachments: Vec<PendingAttachment>,
    pub(super) status: SendStatus,
}

impl PendingSend {
    pub(super) fn is_for_channel(&self, channel_id: &str) -> bool {
        matches!(&self.target, UploadTarget::Channel(id) if id == channel_id)
    }

    pub(super) fn is_for_direct(&self, conversation_id: &str) -> bool {
        matches!(&self.target, UploadTarget::Direct(id) if id == conversation_id)
    }

    fn uploads_ready(&self) -> bool {
        self.attachments.iter().all(|file| file.uploaded.is_some())
    }

    fn waiting_for_receipt(&self) -> bool {
        matches!(
            self.status,
            SendStatus::Pending(_) | SendStatus::Unconfirmed
        )
    }

    pub(super) fn needs_reconciliation(&self) -> bool {
        !matches!(self.status, SendStatus::Pending(_) | SendStatus::Uploading)
            && self.uploads_ready()
    }

    pub(super) fn mark_unconfirmed(&mut self, through: Instant) -> bool {
        if matches!(self.status, SendStatus::Pending(deadline) if deadline <= through) {
            self.status = SendStatus::Unconfirmed;
            return true;
        }
        false
    }

    pub(super) fn disconnected(&mut self) {
        if matches!(self.status, SendStatus::Pending(_)) {
            self.status = SendStatus::Unconfirmed;
        }
    }

    fn request(&self) -> TextRequest {
        let attachments = self
            .attachments
            .iter()
            .filter_map(|file| file.uploaded.as_ref().map(|draft| draft.id.clone()))
            .collect();
        match &self.target {
            UploadTarget::Channel(channel_id) => TextRequest::Send {
                channel_id: channel_id.clone(),
                send_id: self.id.clone(),
                body: self.body.clone(),
                reply_to_id: self.reply_to_id,
                mentions: self.mentions.clone(),
                attachments,
            },
            UploadTarget::Direct(conversation_id) => TextRequest::DirectSend {
                conversation_id: conversation_id.clone(),
                send_id: self.id.clone(),
                body: self.body.clone(),
                reply_to_id: self.reply_to_id,
                attachments,
            },
        }
    }

    fn upload(
        &mut self,
        index: usize,
        origin: Origin,
        commands: &UnboundedSender<Command>,
    ) -> bool {
        let file = &mut self.attachments[index];
        self.status = SendStatus::Uploading;
        file.uploading = true;
        file.failed = None;
        if commands
            .send(Command::UploadAttachment {
                origin,
                client_id: file.id.clone(),
                target: self.target.clone(),
                name: file.name.clone(),
                content_type: file.content_type.clone(),
                bytes: file.bytes.clone(),
            })
            .is_err()
        {
            file.uploading = false;
            file.failed = Some(WORKER_STOPPED.to_owned());
            self.status = SendStatus::Failed(WORKER_STOPPED.to_owned());
            return false;
        }
        true
    }
}

impl ShellState {
    pub(super) fn begin_pending_send(
        &mut self,
        index: usize,
        epoch: u64,
        target: UploadTarget,
        body: String,
        reply_to_id: Option<i64>,
        mentions: Vec<String>,
    ) {
        let attachments = std::mem::take(&mut self.staged_attachments)
            .into_iter()
            .map(PendingAttachment::from_staged)
            .collect();
        let mut item = PendingSend {
            id: Uuid::new_v4().to_string(),
            target,
            body,
            reply_to_id,
            mentions,
            attachments,
            status: SendStatus::Uploading,
        };
        if !item.body.is_empty()
            && let Some(key) = self.draft_key_for_active()
        {
            self.pending_drafts
                .insert(key, (item.id.clone(), item.body.clone()));
        }
        let server = &mut self.servers[index];
        if item.attachments.is_empty() {
            item.status = SendStatus::Pending(Instant::now() + CONFIRM_TIMEOUT);
            let _ = self.commands.send(Command::Text(
                server.origin.clone(),
                server.generation,
                text::Command::Request {
                    epoch,
                    request: item.request(),
                },
            ));
        } else {
            for index in 0..item.attachments.len() {
                if !item.upload(index, server.origin.clone(), &self.commands) {
                    break;
                }
            }
        }
        server.chat.pending.push(item);
    }

    fn pending_position(&self, index: usize, send_id: &str) -> Option<usize> {
        self.servers[index]
            .chat
            .pending
            .iter()
            .position(|item| item.id == send_id)
    }

    fn pending_target_available(&self, index: usize, target: &UploadTarget) -> bool {
        let server = &self.servers[index];
        match target {
            UploadTarget::Channel(id) => server
                .channels
                .iter()
                .find(|channel| channel.id == *id)
                .map_or(server.channels.is_empty(), |channel| !channel.archived),
            UploadTarget::Direct(id) => {
                !server.chat.direct.list_loaded
                    || server
                        .direct_conversation(id)
                        .is_some_and(|conversation| conversation.available)
            }
        }
    }

    fn dispatch_pending(&mut self, index: usize, position: usize) {
        let server = &self.servers[index];
        let item = &server.chat.pending[position];
        if !item.uploads_ready() {
            return;
        }
        let status = if let Conn::Online(epoch) = server.chat.connection {
            if self.pending_target_available(index, &item.target) {
                let command = Command::Text(
                    server.origin.clone(),
                    server.generation,
                    text::Command::Request {
                        epoch,
                        request: item.request(),
                    },
                );
                if self.commands.send(command).is_ok() {
                    SendStatus::Pending(Instant::now() + CONFIRM_TIMEOUT)
                } else {
                    SendStatus::Failed(WORKER_STOPPED.to_owned())
                }
            } else {
                SendStatus::Failed(
                    match item.target {
                        UploadTarget::Channel(_) => {
                            "This channel is archived and cannot receive messages."
                        }
                        UploadTarget::Direct(_) => {
                            "This direct conversation is no longer available."
                        }
                    }
                    .to_owned(),
                )
            }
        } else {
            SendStatus::Unconfirmed
        };
        self.servers[index].chat.pending[position].status = status;
    }

    pub(super) fn retry_pending(&mut self, index: usize, send_id: &str) {
        let Some(position) = self.pending_position(index, send_id) else {
            return;
        };
        let server = &self.servers[index];
        let item = &server.chat.pending[position];
        if !self.pending_target_available(index, &item.target) {
            return;
        }
        if !item.body.is_empty() {
            let key = match &item.target {
                UploadTarget::Channel(id) => Self::draft_key(&server.origin, id),
                UploadTarget::Direct(id) => Self::dm_draft_key(&server.origin, id),
            };
            // The queue is in submission order, not retry order.
            let has_newer_draft = self.pending_drafts.get(&key).is_some_and(|(draft_id, _)| {
                server.chat.pending[position + 1..]
                    .iter()
                    .any(|pending| pending.id == *draft_id)
            });
            if !has_newer_draft {
                self.pending_drafts
                    .insert(key, (send_id.to_owned(), item.body.clone()));
                self.schedule_draft_save();
            }
        }
        let server = &mut self.servers[index];
        let item = &mut server.chat.pending[position];
        if item.uploads_ready() {
            self.dispatch_pending(index, position);
        } else {
            item.status = SendStatus::Uploading;
            for file_index in 0..item.attachments.len() {
                let file = &item.attachments[file_index];
                if file.uploaded.is_none()
                    && !file.uploading
                    && !item.upload(file_index, server.origin.clone(), &self.commands)
                {
                    break;
                }
            }
        }
    }

    pub(super) fn cancel_pending_attachment(
        &mut self,
        index: usize,
        send_id: &str,
        attachment_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(position) = self.pending_position(index, send_id) else {
            return;
        };
        let pending = &mut self.servers[index].chat.pending;
        let item = &mut pending[position];
        item.attachments.retain(|file| file.id != attachment_id);
        if item.attachments.is_empty() && item.body.trim().is_empty() {
            pending.remove(position);
        } else if item.uploads_ready() && !item.waiting_for_receipt() {
            self.dispatch_pending(index, position);
        } else if matches!(item.status, SendStatus::Failed(_))
            && item.attachments.iter().all(|file| file.failed.is_none())
        {
            item.status = SendStatus::Uploading;
        }
        cx.notify();
    }

    pub(super) fn retry_pending_attachment(
        &mut self,
        index: usize,
        send_id: &str,
        attachment_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(position) = self.pending_position(index, send_id) else {
            return;
        };
        if !self.pending_target_available(index, &self.servers[index].chat.pending[position].target)
        {
            return;
        }
        let server = &mut self.servers[index];
        let item = &mut server.chat.pending[position];
        let Some(file_index) = item.attachments.iter().position(|file| {
            file.id == attachment_id
                && file.failed.is_some()
                && file.uploaded.is_none()
                && !file.uploading
        }) else {
            return;
        };
        item.upload(file_index, server.origin.clone(), &self.commands);
        cx.notify();
    }

    pub(super) fn apply_attachment_uploaded(
        &mut self,
        index: usize,
        client_id: &str,
        result: Result<AttachmentDraft, AttachmentError>,
        cx: &mut Context<Self>,
    ) {
        let pending = &mut self.servers[index].chat.pending;
        let Some((position, file_index)) =
            pending.iter().enumerate().find_map(|(position, item)| {
                item.attachments
                    .iter()
                    .position(|file| file.id == client_id)
                    .map(|file_index| (position, file_index))
            })
        else {
            return;
        };
        let item = &mut pending[position];
        let file = &mut item.attachments[file_index];
        file.uploading = false;
        match result {
            Ok(draft) => {
                file.uploaded = Some(draft);
                file.bytes.clear();
                file.failed = None;
                if item.uploads_ready() {
                    if !item.waiting_for_receipt() {
                        self.dispatch_pending(index, position);
                    }
                } else if let Some(error) =
                    item.attachments.iter().find_map(|file| file.failed.clone())
                {
                    item.status = SendStatus::Failed(error);
                }
            }
            Err(error) => {
                let message = error.message().to_owned();
                file.failed = Some(message.clone());
                item.status = SendStatus::Failed(message);
            }
        }
        cx.notify();
    }

    pub(super) fn acknowledge_pending(
        &mut self,
        index: usize,
        send_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<PendingSend> {
        let removed = self
            .pending_position(index, send_id)
            .map(|position| self.servers[index].chat.pending.remove(position));
        self.clear_confirmed_drafts([send_id], cx);
        removed
    }

    pub(super) fn dismiss_pending(&mut self, index: usize, send_id: &str, cx: &mut Context<Self>) {
        let Some(position) = self.pending_position(index, send_id) else {
            return;
        };
        let item = self.servers[index].chat.pending.remove(position);
        let server = &self.servers[index];
        let key = match &item.target {
            UploadTarget::Channel(id) => Self::draft_key(&server.origin, id),
            UploadTarget::Direct(id) => Self::dm_draft_key(&server.origin, id),
        };
        let mut changed = false;
        if self
            .pending_drafts
            .get(&key)
            .is_some_and(|(id, _)| id == send_id)
        {
            self.pending_drafts.remove(&key);
            changed = true;
        }
        if !item.body.is_empty() && self.drafts.get(&key) == Some(&item.body) {
            self.drafts.remove(&key);
            changed = true;
        }
        if changed {
            self.flush_drafts(cx);
        }
        cx.notify();
    }

    pub(super) fn reconcile_pending(
        &mut self,
        index: usize,
        confirmed: &[String],
        cx: &mut Context<Self>,
    ) {
        let ids: HashSet<&str> = confirmed.iter().map(String::as_str).collect();
        self.servers[index]
            .chat
            .pending
            .retain(|item| !ids.contains(item.id.as_str()));
        self.clear_confirmed_drafts(confirmed.iter().map(String::as_str), cx);
    }

    pub(super) fn reject_pending(&mut self, index: usize, id: &str, message: String) {
        if let Some(position) = self.pending_position(index, id) {
            self.servers[index].chat.pending[position].status = SendStatus::Failed(message);
        }
        if let Some(key) = self.pending_draft_key(id) {
            self.pending_drafts.remove(&key);
            self.schedule_draft_save();
        }
    }

    fn pending_draft_key(&self, send_id: &str) -> Option<String> {
        self.pending_drafts
            .iter()
            .find(|(_, (id, _))| id == send_id)
            .map(|(key, _)| key.clone())
    }

    fn clear_confirmed_drafts<'a>(
        &mut self,
        send_ids: impl IntoIterator<Item = &'a str>,
        cx: &mut Context<Self>,
    ) {
        let current_key = self.draft_key_for_active();
        let current = self.composer.read(cx).content.clone();
        let mut changed = false;
        for send_id in send_ids {
            let Some(key) = self.pending_draft_key(send_id) else {
                continue;
            };
            let (_, body) = self.pending_drafts.remove(&key).unwrap();
            let still_draft = if current_key.as_deref() == Some(key.as_str()) {
                !current.is_empty() && current != body
            } else {
                self.drafts.get(&key).is_some_and(|draft| draft != &body)
            };
            if !still_draft {
                self.drafts.remove(&key);
                changed = true;
            }
        }
        if changed {
            self.flush_drafts(cx);
        }
    }
}
