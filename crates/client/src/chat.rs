use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    time::{Duration, Instant},
};

use eframe::egui::{self, Context, TextEdit, Ui};
use uuid::Uuid;
use voice_protocol::{Channel, ChannelKind, Home, TextEvent, TextMessage, TextRequest};

use crate::{text, voice, warning, worker::Command};

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(15);
const RECONCILE_BATCH: usize = 256;
type Dispatch<'a> = &'a mut dyn FnMut(Command);

pub struct Chat {
    home: Home,
    connection: Connection,
    archive: bool,
    conversation: Option<Conversation>,
    drafts: HashMap<String, String>,
    pending: Vec<PendingSend>,
    expected: VecDeque<Expected>,
    next_read: u64,
    focus_composer: bool,
    warning: Option<String>,
    notice: Option<&'static str>,
    voice: Option<VoiceSession>,
    voice_notice: Option<voice::End>,
}

struct VoiceSession {
    id: Uuid,
    channel_id: String,
    channel_name: String,
    connected: bool,
    muted: bool,
}

#[derive(Clone, Copy)]
enum Connection {
    Connecting,
    Online(u64),
    Offline(&'static str),
}

#[derive(Default)]
struct Conversation {
    channel_id: String,
    draft: String,
    messages: BTreeMap<i64, VisibleMessage>,
    oldest: Option<i64>,
    has_more: bool,
    awaiting: Option<u64>,
    loaded: bool,
    timeline: u64,
    reveal_older: bool,
}

struct VisibleMessage {
    message: TextMessage,
    expires_at: Option<Instant>,
}

impl From<TextMessage> for VisibleMessage {
    fn from(message: TextMessage) -> Self {
        let expires_at = message
            .expires_in_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms.max(0) as u64));
        Self {
            message,
            expires_at,
        }
    }
}

impl Conversation {
    fn expire_messages(&mut self, ctx: &Context) {
        let now = Instant::now();
        let mut next = None;
        self.messages.retain(|_, visible| {
            if let Some(expires) = visible.expires_at {
                if expires <= now {
                    return false;
                }
                next = Some(next.map_or(expires, |time: Instant| time.min(expires)));
            }
            true
        });
        if let Some(expires) = next {
            ctx.request_repaint_after(expires.duration_since(now));
        }
    }
}

enum Page {
    Latest,
    Older(i64),
}

// The text stream answers Reads and Reconciles in request order. A response to
// the first A in A → B → A must not replace the second A's newer history.
enum Expected {
    History(u64),
    Reconcile,
}

struct PendingSend {
    id: String,
    channel_id: String,
    body: String,
    status: SendStatus,
}

enum SendStatus {
    Pending(Instant),
    Unconfirmed,
    Failed(String),
}

impl PendingSend {
    fn submit(&mut self, epoch: u64, send: Dispatch<'_>) {
        self.status = SendStatus::Pending(Instant::now() + CONFIRM_TIMEOUT);
        send(Command::Text(text::Command::Request {
            epoch,
            request: TextRequest::Send {
                channel_id: self.channel_id.clone(),
                send_id: self.id.clone(),
                body: self.body.clone(),
            },
        }));
    }
}

impl Chat {
    pub fn new(home: Home) -> Self {
        let mut chat = Self {
            home,
            connection: Connection::Connecting,
            archive: false,
            conversation: None,
            drafts: HashMap::new(),
            pending: Vec::new(),
            expected: VecDeque::new(),
            next_read: 0,
            focus_composer: false,
            warning: None,
            notice: None,
            voice: None,
            voice_notice: None,
        };
        chat.conversation = chat.first_channel().map(|channel| Conversation {
            channel_id: channel.id.clone(),
            ..Default::default()
        });
        chat
    }

    pub fn update(&mut self, update: text::Update, send: Dispatch<'_>) {
        match update {
            text::Update::Connected { epoch, channels } => {
                self.connection = Connection::Online(epoch);
                self.warning = None;
                self.set_channels(channels);
                if let Some(conversation) = &mut self.conversation {
                    *conversation = Conversation {
                        channel_id: std::mem::take(&mut conversation.channel_id),
                        draft: std::mem::take(&mut conversation.draft),
                        ..Default::default()
                    };
                }
                self.read(Page::Latest, send);
                self.reconcile(send);
            }
            text::Update::Disconnected(message) => {
                self.connection = Connection::Offline(message);
                self.expected.clear();
                if let Some(conversation) = &mut self.conversation {
                    conversation.awaiting = None;
                }
                for item in &mut self.pending {
                    if matches!(item.status, SendStatus::Pending(_)) {
                        item.status = SendStatus::Unconfirmed;
                    }
                }
            }
            text::Update::Event(event) => match event {
                TextEvent::SelectionCleared => {}
                TextEvent::History {
                    channel_id,
                    before,
                    messages,
                    has_more,
                } => {
                    let Some(Expected::History(read)) = self.expected.pop_front() else {
                        return;
                    };
                    if let Some(conversation) = self
                        .conversation
                        .as_mut()
                        .filter(|c| c.channel_id == channel_id && c.awaiting == Some(read))
                    {
                        conversation.awaiting = None;
                        conversation.loaded = true;
                        conversation.has_more = has_more;
                        conversation.oldest = messages.first().map(|message| message.id);
                        conversation
                            .messages
                            .extend(messages.into_iter().map(|m| (m.id, m.into())));
                        conversation.reveal_older = before.is_some();
                    }
                }
                TextEvent::Message { message } => {
                    if self.conversation.as_ref().is_some_and(|c| c.loaded) {
                        self.insert(message);
                    }
                }
                TextEvent::Accepted { send_id, message } => {
                    if let Some(index) = self.pending.iter().position(|item| item.id == send_id) {
                        let item = self.pending.remove(index);
                        if message.is_none() && self.selected_id() == Some(item.channel_id.as_str())
                        {
                            self.notice =
                                Some("Send confirmed. The server no longer retains this message.");
                        }
                    }
                    if let Some(message) = message {
                        self.insert(message);
                    }
                }
                TextEvent::Reconciled { mut confirmed } => {
                    self.expected.pop_front();
                    confirmed.sort_unstable();
                    self.pending
                        .retain(|item| confirmed.binary_search(&item.id).is_err());
                }
                TextEvent::Rejected {
                    send_id: Some(id),
                    message,
                } => {
                    if let Some(item) = self.pending.iter_mut().find(|item| item.id == id) {
                        item.status = SendStatus::Failed(message);
                    }
                }
                TextEvent::Rejected {
                    send_id: None,
                    message,
                } => match self.expected.pop_front() {
                    Some(Expected::History(read)) => {
                        if let Some(conversation) = self
                            .conversation
                            .as_mut()
                            .filter(|c| c.awaiting == Some(read))
                        {
                            conversation.awaiting = None;
                            self.warning = Some(message);
                        }
                    }
                    Some(Expected::Reconcile) => self.warning = Some(message),
                    None => {}
                },
                TextEvent::Channels { channels } => {
                    if self.set_channels(channels) {
                        self.read(Page::Latest, send);
                    }
                }
                TextEvent::MembershipRemoved => unreachable!("worker handles membership changes"),
            },
            text::Update::MembershipLost | text::Update::MembershipUnknown => {
                unreachable!("worker handles membership changes")
            }
        }
    }

    pub fn update_voice(&mut self, id: Uuid, update: voice::Update) {
        let Some(session) = self.voice.as_mut().filter(|session| session.id == id) else {
            return;
        };
        match update {
            voice::Update::Connected => session.connected = true,
            voice::Update::Ended(end) => {
                self.voice = None;
                self.voice_notice = Some(end);
            }
        }
    }

    pub fn voice_bar(&mut self, ui: &mut Ui, send: Dispatch<'_>) {
        let Some(session) = &mut self.voice else {
            if let Some(end) = &self.voice_notice {
                match end {
                    voice::End::Unavailable(message) => {
                        ui.strong("Voice unavailable");
                        warning(ui, message);
                    }
                    voice::End::Server(message) => {
                        ui.strong("Voice session ended");
                        warning(ui, message);
                    }
                    voice::End::Left
                    | voice::End::MembershipLost
                    | voice::End::MembershipUnknown => {
                        ui.label("Not in a voice channel");
                    }
                }
            } else {
                ui.label("Not in a voice channel");
            }
            return;
        };
        let channel = self
            .home
            .channels
            .iter()
            .find(|channel| channel.id == session.channel_id)
            .map_or(session.channel_name.as_str(), |channel| {
                channel.name.as_str()
            });
        ui.horizontal_wrapped(|ui| {
            ui.strong(if session.connected {
                "Voice connected"
            } else {
                "Joining voice…"
            });
            ui.label(format!("{} / {channel}", self.home.server_name));
        });
        let leave = ui
            .horizontal_wrapped(|ui| {
                ui.label(if session.muted {
                    "Microphone muted"
                } else {
                    "Microphone unmuted"
                });
                let mute = if session.muted {
                    "Unmute microphone"
                } else {
                    "Mute microphone"
                };
                if ui
                    .add_enabled(session.connected, egui::Button::new(mute))
                    .clicked()
                {
                    session.muted = !session.muted;
                    send(Command::Voice(voice::Command::SetMuted {
                        id: session.id,
                        muted: session.muted,
                    }));
                }
                ui.button("Leave voice").clicked()
            })
            .inner;
        if leave {
            send(Command::Voice(voice::Command::Leave { id: session.id }));
            self.voice = None;
            self.voice_notice = None;
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, send: Dispatch<'_>) {
        self.expire_pending(ui.ctx(), send);
        ui.heading(&self.home.server_name);
        ui.horizontal_wrapped(|ui| {
            ui.label("Display name:");
            ui.strong(&self.home.membership.display_name);
        });
        self.connection_ui(ui, send);
        self.channels_ui(ui, send);
        ui.separator();
        let Some(channel_id) = self.selected_id() else {
            ui.label(if self.archive {
                "No archived text channels."
            } else {
                "No active text channels."
            });
            return;
        };
        let name = &self
            .home
            .channels
            .iter()
            .find(|c| c.id == channel_id)
            .expect("selected channel exists")
            .name;
        ui.heading(name);
        if self.archive {
            ui.label("Archived — history is read-only.");
        }
        if let Some(message) = &self.warning {
            warning(ui, message);
        }
        if let Some(message) = &self.notice {
            ui.label(*message);
        }
        self.conversation_ui(ui, send);
    }

    fn connection_ui(&mut self, ui: &mut Ui, send: Dispatch<'_>) {
        match self.connection {
            Connection::Connecting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Connecting to text…");
                });
            }
            Connection::Online(_) => {
                ui.label("Text connected");
            }
            Connection::Offline(message) => {
                ui.horizontal_wrapped(|ui| {
                    warning(ui, "Text disconnected — reconnecting automatically");
                    if ui.button("Reconnect now").clicked() {
                        self.connection = Connection::Connecting;
                        send(Command::Text(text::Command::Reconnect));
                    }
                });
                ui.label(message);
            }
        }
    }

    fn channels_ui(&mut self, ui: &mut Ui, send: Dispatch<'_>) {
        ui.separator();
        ui.horizontal(|ui| {
            for (archive, label) in [(false, "Text channels"), (true, "Archive")] {
                if ui
                    .selectable_label(self.archive == archive, label)
                    .clicked()
                    && self.archive != archive
                {
                    self.archive = archive;
                    self.select(self.first_channel().map(|c| c.id.clone()), send);
                }
            }
        });
        let selected = egui::ScrollArea::vertical()
            .id_salt("text-channel-list")
            .max_height(85.0)
            .show(ui, |ui| {
                let mut clicked = None;
                ui.horizontal_wrapped(|ui| {
                    for channel in self
                        .home
                        .channels
                        .iter()
                        .filter(|channel| self.in_view(channel))
                    {
                        let selected = self.selected_id() == Some(channel.id.as_str());
                        if ui
                            .push_id(&channel.id, |ui| {
                                ui.selectable_label(selected, &channel.name)
                            })
                            .inner
                            .clicked()
                        {
                            clicked = Some(channel.id.clone());
                        }
                    }
                });
                clicked
            })
            .inner;
        if let Some(id) = selected {
            if let Some(current) = &self.conversation
                && current.channel_id == id
            {
                self.focus_composer = !self.archive;
            } else {
                self.select(Some(id), send);
            }
        }
        if !self.archive {
            self.voice_channels_ui(ui, send);
        }
    }

    fn voice_channels_ui(&mut self, ui: &mut Ui, send: Dispatch<'_>) {
        let channel = egui::ScrollArea::vertical()
            .id_salt("voice-channel-list")
            .max_height(64.0)
            .show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong("Voice channels:");
                    let mut channels = self
                        .home
                        .channels
                        .iter()
                        .filter(|channel| channel.kind == ChannelKind::Voice && !channel.archived)
                        .peekable();
                    if channels.peek().is_none() {
                        ui.label("None");
                    }
                    for channel in channels {
                        let already_joining_or_joined = self
                            .voice
                            .as_ref()
                            .is_some_and(|session| session.channel_id == channel.id);
                        if ui
                            .push_id(&channel.id, |ui| {
                                ui.add_enabled(
                                    !already_joining_or_joined,
                                    egui::Button::new(format!("Join voice: {}", channel.name)),
                                )
                            })
                            .inner
                            .clicked()
                        {
                            return Some(channel);
                        }
                    }
                    None
                })
                .inner
            })
            .inner;
        if let Some(channel) = channel {
            let id = Uuid::new_v4();
            self.voice = Some(VoiceSession {
                id,
                channel_id: channel.id.clone(),
                channel_name: channel.name.clone(),
                connected: false,
                muted: true,
            });
            self.voice_notice = None;
            send(Command::Voice(voice::Command::Join {
                id,
                channel_id: channel.id.clone(),
            }));
        }
    }

    fn conversation_ui(&mut self, ui: &mut Ui, send: Dispatch<'_>) {
        let connected = match self.connection {
            Connection::Online(epoch) => Some(epoch),
            _ => None,
        };
        let conversation = self.conversation.as_mut().expect("channel selected");
        conversation.expire_messages(ui.ctx());
        let page = if conversation.awaiting.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading history…");
            });
            None
        } else if let Some(oldest) = conversation.oldest.filter(|_| conversation.has_more) {
            ui.add_enabled(
                connected.is_some(),
                egui::Button::new("Load older messages"),
            )
            .clicked()
            .then_some(Page::Older(oldest))
        } else if !conversation.loaded && self.warning.is_some() {
            ui.add_enabled(connected.is_some(), egui::Button::new("Reload history"))
                .clicked()
                .then_some(Page::Latest)
        } else {
            None
        };

        let reserve_composer = if self.archive { 0.0 } else { 57.0 };
        let mut scroll = egui::ScrollArea::vertical()
            .id_salt((
                "conversation",
                &conversation.channel_id,
                conversation.timeline,
            ))
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .max_height((ui.available_height() - reserve_composer).max(55.0));
        if std::mem::take(&mut conversation.reveal_older) {
            scroll = scroll.vertical_scroll_offset(0.0).stick_to_bottom(false);
        }
        scroll.show(ui, |ui| {
            if conversation.loaded && conversation.messages.is_empty() {
                ui.label("No messages yet.");
            }
            for visible in conversation.messages.values() {
                let message = &visible.message;
                ui.horizontal_wrapped(|ui| {
                    ui.strong(&message.author_name);
                    ui.small(&message.author_id);
                    if message.author_id == self.home.membership.id {
                        ui.small("(You)");
                    }
                });
                ui.label(&message.body);
                ui.add_space(6.0);
            }
            for item in self
                .pending
                .iter_mut()
                .filter(|item| item.channel_id == conversation.channel_id)
            {
                ui.push_id(egui::Id::new(&item.id), |ui| {
                    ui.strong(&self.home.membership.display_name);
                    ui.label(&item.body);
                    match &item.status {
                        SendStatus::Pending(_) => {
                            ui.label("Pending — waiting for confirmation");
                        }
                        SendStatus::Unconfirmed => {
                            warning(ui, "Unconfirmed — not yet confirmed");
                        }
                        SendStatus::Failed(message) => {
                            warning(ui, &format!("Failed — {message}"));
                        }
                    }
                    if !self.archive
                        && !matches!(item.status, SendStatus::Pending(_))
                        && ui
                            .add_enabled(connected.is_some(), egui::Button::new("Retry message"))
                            .clicked()
                        && let Some(epoch) = connected
                    {
                        item.submit(epoch, send);
                        ui.ctx().request_repaint_after(CONFIRM_TIMEOUT);
                    }
                    ui.add_space(6.0);
                });
            }
        });
        if !self.archive {
            ui.separator();
            let channel_id = &conversation.channel_id;
            let draft = &mut conversation.draft;
            let label = ui.label("Message");
            ui.horizontal(|ui| {
                let width = (ui.available_width() - 64.0).max(90.0);
                let editor = ui
                    .push_id(channel_id, |ui| {
                        ui.add(
                            TextEdit::singleline(&mut *draft)
                                .hint_text("Type a message")
                                .desired_width(width)
                                .char_limit(8192),
                        )
                        .labelled_by(label.id)
                    })
                    .inner;
                let enter =
                    editor.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                let sendable = connected.is_some() && !draft.trim().is_empty();
                let clicked = ui
                    .add_enabled(sendable, egui::Button::new("Send"))
                    .clicked();
                if std::mem::take(&mut self.focus_composer) {
                    editor.request_focus();
                }
                if (clicked || enter)
                    && sendable
                    && let Some(epoch) = connected
                {
                    let mut item = PendingSend {
                        id: Uuid::new_v4().to_string(),
                        channel_id: channel_id.clone(),
                        body: std::mem::take(draft),
                        status: SendStatus::Unconfirmed,
                    };
                    item.submit(epoch, send);
                    self.pending.push(item);
                    self.notice = None;
                    editor.request_focus();
                    ui.ctx().request_repaint_after(CONFIRM_TIMEOUT);
                }
            });
        }
        if let Some(page) = page {
            self.read(page, send);
            self.reconcile(send);
        }
    }

    fn in_view(&self, channel: &Channel) -> bool {
        channel.kind == ChannelKind::Text && channel.archived == self.archive
    }

    fn first_channel(&self) -> Option<&Channel> {
        self.home
            .channels
            .iter()
            .find(|channel| self.in_view(channel))
    }

    fn selected_id(&self) -> Option<&str> {
        self.conversation.as_ref().map(|c| c.channel_id.as_str())
    }

    fn set_channels(&mut self, channels: Vec<Channel>) -> bool {
        self.home.channels = channels;
        if let Some(channel) = self
            .home
            .channels
            .iter()
            .find(|c| self.selected_id() == Some(c.id.as_str()))
        {
            self.archive = channel.archived;
            return false;
        }
        let channel = self.first_channel().map(|c| c.id.clone());
        self.replace_selection(channel)
    }

    fn select(&mut self, channel: Option<String>, send: Dispatch<'_>) {
        if self.replace_selection(channel) {
            self.focus_composer = !self.archive;
            self.read(Page::Latest, send);
        }
    }

    fn replace_selection(&mut self, channel: Option<String>) -> bool {
        if self.selected_id() == channel.as_deref() {
            return false;
        }
        self.warning = None;
        self.notice = None;
        if let Some(previous) = self.conversation.take()
            && !previous.draft.is_empty()
        {
            self.drafts.insert(previous.channel_id, previous.draft);
        }
        self.conversation = channel.map(|channel_id| Conversation {
            draft: self.drafts.remove(&channel_id).unwrap_or_default(),
            channel_id,
            ..Default::default()
        });
        true
    }

    fn read(&mut self, page: Page, send: Dispatch<'_>) {
        let Connection::Online(epoch) = self.connection else {
            return;
        };
        if let Some(conversation) = &mut self.conversation {
            self.next_read += 1;
            conversation.awaiting = Some(self.next_read);
            if matches!(page, Page::Latest) {
                conversation.timeline = self.next_read;
            }
            self.expected.push_back(Expected::History(self.next_read));
            self.warning = None;
            send(Command::Text(text::Command::Request {
                epoch,
                request: TextRequest::Read {
                    channel_id: conversation.channel_id.clone(),
                    before: match page {
                        Page::Latest => None,
                        Page::Older(id) => Some(id),
                    },
                },
            }));
        } else {
            send(Command::Text(text::Command::Request {
                epoch,
                request: TextRequest::ClearSelection,
            }));
        }
    }

    fn insert(&mut self, message: TextMessage) {
        if let Some(conversation) = self
            .conversation
            .as_mut()
            .filter(|c| c.channel_id == message.channel_id)
        {
            conversation.messages.insert(message.id, message.into());
        }
    }

    fn reconcile(&mut self, send: Dispatch<'_>) {
        let Connection::Online(epoch) = self.connection else {
            return;
        };
        let mut items = self
            .pending
            .iter()
            .filter(|item| !matches!(item.status, SendStatus::Pending(_)));
        loop {
            let send_ids: Vec<_> = items
                .by_ref()
                .take(RECONCILE_BATCH)
                .map(|item| item.id.clone())
                .collect();
            if send_ids.is_empty() {
                break;
            }
            self.expected.push_back(Expected::Reconcile);
            send(Command::Text(text::Command::Request {
                epoch,
                request: TextRequest::Reconcile { send_ids },
            }));
        }
    }

    fn expire_pending(&mut self, ctx: &Context, send: Dispatch<'_>) {
        let now = Instant::now();
        let mut expired = false;
        let mut delay = None;
        for item in &mut self.pending {
            if let SendStatus::Pending(deadline) = item.status {
                let remaining = deadline.saturating_duration_since(now);
                if remaining.is_zero() {
                    item.status = SendStatus::Unconfirmed;
                    expired = true;
                } else {
                    delay = Some(delay.map_or(remaining, |delay: Duration| delay.min(remaining)));
                }
            }
        }
        if let Some(delay) = delay {
            ctx.request_repaint_after(delay);
        }
        if expired {
            self.reconcile(send);
        }
    }
}
