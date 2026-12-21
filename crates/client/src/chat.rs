use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    time::{Duration, Instant},
};

use eframe::egui::{self, Context, TextEdit, Ui};
use time::OffsetDateTime;
use uuid::Uuid;
use voice_protocol::{
    Channel, ChannelKind, Home, TextEvent, TextMessage, TextRequest, VoiceParticipant,
};

use crate::{text, warning};

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(15);
const RECONCILE_BATCH: usize = 256;
const MESSAGE_COLUMN_WIDTH: f32 = 680.0;
type Dispatch<'a> = &'a mut dyn FnMut(text::Command);

pub struct Chat {
    home: Home,
    connection: Connection,
    archive: bool,
    conversation: Option<Conversation>,
    drafts: HashMap<String, String>,
    pending: Vec<PendingSend>,
    expected: VecDeque<Expected>,
    next_read: u64,
    warning: Option<String>,
    notice: Option<&'static str>,
    composer_focused: bool,
    focus_composer: bool,
    voice_presence: Option<HashMap<String, Vec<VoiceParticipant>>>,
}

pub struct Navigation {
    pub selected_text: bool,
    pub voice: Option<VoiceChannel>,
}

pub struct VoiceChannel {
    pub id: String,
    pub name: String,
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
    timestamp: Option<String>,
    short_timestamp: Option<String>,
    expires_at: Option<Instant>,
}

impl From<TextMessage> for VisibleMessage {
    fn from(message: TextMessage) -> Self {
        let expires_at = message
            .expires_in_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms.max(0) as u64));
        let timestamp = message.sent_at_unix_ms.and_then(format_timestamp);
        let short_timestamp = timestamp.as_ref().map(|t| t[11..16].to_string());
        Self {
            message,
            timestamp,
            short_timestamp,
            expires_at,
        }
    }
}

fn format_timestamp(ms: i64) -> Option<String> {
    let sent = OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000)).ok()?;
    let (year, month, day) = sent.to_calendar_date();
    let (hour, minute, second) = sent.to_hms();
    let month = u8::from(month);
    Some(format!(
        "{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC"
    ))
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
        send(text::Command::Request {
            epoch,
            request: TextRequest::Send {
                channel_id: self.channel_id.clone(),
                send_id: self.id.clone(),
                body: self.body.clone(),
            },
        });
    }
}

fn avatar_color(member_id: &str) -> egui::Color32 {
    const PALETTE: [egui::Color32; 8] = [
        egui::Color32::from_rgb(124, 92, 191),
        egui::Color32::from_rgb(46, 125, 107),
        egui::Color32::from_rgb(179, 86, 47),
        egui::Color32::from_rgb(58, 110, 165),
        egui::Color32::from_rgb(160, 61, 99),
        egui::Color32::from_rgb(91, 122, 58),
        egui::Color32::from_rgb(138, 109, 59),
        egui::Color32::from_rgb(74, 85, 104),
    ];
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in member_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    PALETTE[(hash % PALETTE.len() as u64) as usize]
}

fn avatar(ui: &mut Ui, member_id: &str, display_name: &str, size: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    ui.painter()
        .circle_filled(rect.center(), size * 0.5, avatar_color(member_id));
    let initial = display_name
        .chars()
        .next()
        .unwrap_or('#')
        .to_uppercase()
        .collect::<String>();
    ui.painter().text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        initial,
        egui::FontId::proportional(size * 0.55),
        egui::Color32::WHITE,
    );
    response.on_hover_text(member_id.to_owned())
}

fn mute_icon(ui: &mut Ui, size: f32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    let painter = ui.painter();
    let center = rect.center();
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        "\u{1F3A4}",
        egui::FontId::proportional(size * 0.9),
        egui::Color32::from_rgb(148, 163, 184),
    );
    painter.line_segment(
        [
            center + egui::vec2(-size * 0.42, -size * 0.42),
            center + egui::vec2(size * 0.42, size * 0.42),
        ],
        egui::Stroke::new(2.5_f32, egui::Color32::from_rgb(224, 93, 93)),
    );
    let response = response.on_hover_text("Muted");
    response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, "Muted"));
    response
}

fn row_button(
    ui: &mut Ui,
    label: &str,
    status: Option<&str>,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 36.0), egui::Sense::click());
    let style = ui.style();
    let interact = style.visuals.widgets.inactive;
    let (fill, stroke) = if selected {
        (
            style.visuals.selection.bg_fill,
            style.visuals.selection.stroke,
        )
    } else if !enabled {
        (interact.weak_bg_fill, interact.bg_stroke)
    } else if response.hovered() {
        (
            style.visuals.widgets.hovered.weak_bg_fill,
            style.visuals.widgets.hovered.bg_stroke,
        )
    } else {
        (interact.weak_bg_fill, interact.bg_stroke)
    };
    let painter = ui.painter();
    painter.rect(
        rect.expand(interact.expansion),
        interact.corner_radius,
        fill,
        egui::Stroke::NONE,
        egui::StrokeKind::Inside,
    );
    painter.rect_stroke(
        rect.expand(interact.expansion),
        interact.corner_radius,
        if response.has_focus() {
            style.visuals.selection.stroke
        } else {
            stroke
        },
        egui::StrokeKind::Inside,
    );
    let font = egui::FontId::proportional(15.0);
    let color = if enabled {
        interact.text_color()
    } else {
        egui::Color32::from_rgb(120, 130, 150)
    };
    painter.text(
        rect.left_top() + egui::vec2(10.0, rect.height() * 0.5),
        egui::Align2::LEFT_CENTER,
        label,
        font.clone(),
        color,
    );
    if let Some(status) = status {
        painter.text(
            rect.right_bottom() + egui::vec2(-10.0, -rect.height() * 0.5),
            egui::Align2::RIGHT_CENTER,
            status,
            egui::FontId::proportional(12.0),
            egui::Color32::from_rgb(148, 163, 184),
        );
    }
    response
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
            warning: None,
            notice: None,
            composer_focused: false,
            focus_composer: false,
            voice_presence: None,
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
                self.voice_presence = None;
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
                self.voice_presence = None;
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
                TextEvent::VoicePresence { rooms } => {
                    self.voice_presence = Some(
                        rooms
                            .into_iter()
                            .map(|room| (room.channel_id, room.participants))
                            .collect(),
                    );
                }
                TextEvent::MembershipRemoved => unreachable!("worker handles membership changes"),
            },
            text::Update::MembershipLost | text::Update::MembershipUnknown => {
                unreachable!("worker handles membership changes")
            }
        }
    }

    pub fn server_name(&self) -> &str {
        &self.home.server_name
    }

    pub fn is_text_offline(&self) -> bool {
        matches!(self.connection, Connection::Offline(_))
    }

    pub fn composer_focused(&self) -> bool {
        self.composer_focused
    }

    pub fn channel_name(&self, id: &str) -> Option<&str> {
        self.home
            .channels
            .iter()
            .find(|channel| channel.id == id)
            .map(|channel| channel.name.as_str())
    }

    pub fn navigation(
        &mut self,
        ui: &mut Ui,
        address: &str,
        active_voice_channel: Option<&str>,
        focus_selected: bool,
        send: Dispatch<'_>,
    ) -> Navigation {
        ui.strong(&self.home.server_name);
        ui.small(address.trim_end_matches('/'));
        ui.add_space(4.0);
        let mut picked_archive = self.archive;
        ui.horizontal_wrapped(|ui| {
            for (archive, label) in [(false, "Text channels"), (true, "Archive")] {
                let selected = self.archive == archive;
                let response = ui.selectable_label(selected, label);
                if selected && self.conversation.is_none() && focus_selected {
                    response.request_focus();
                    response.scroll_to_me(None);
                }
                if response.clicked() {
                    picked_archive = archive;
                }
            }
        });
        if picked_archive != self.archive {
            self.archive = picked_archive;
            self.focus_composer = !picked_archive;
            self.select(self.first_channel().map(|c| c.id.clone()), send);
        }

        ui.add_space(6.0);
        ui.small(
            egui::RichText::new(if self.archive {
                "ARCHIVED CHANNELS"
            } else {
                "TEXT CHANNELS"
            })
            .color(egui::Color32::from_rgb(148, 163, 184)),
        );
        let selected_id = self.selected_id();
        let mut activated = None;
        for channel in self.home.channels.iter().filter(|c| self.in_view(c)) {
            let selected = selected_id == Some(channel.id.as_str());
            let response = ui
                .push_id(&channel.id, |ui| {
                    row_button(
                        ui,
                        &format!("# {}", channel.name),
                        selected.then_some("Selected"),
                        selected,
                        true,
                    )
                })
                .inner;
            if selected && focus_selected {
                response.request_focus();
                response.scroll_to_me(None);
            }
            if response.clicked() {
                activated = Some(channel.id.as_str());
            }
        }
        if selected_id.is_none() {
            self.empty_channels_ui(ui);
        }
        let selected_text = activated.is_some();
        if let Some(id) = activated
            && selected_id != Some(id)
        {
            self.select(Some(id.to_owned()), send);
        }
        if selected_text && !self.archive {
            self.focus_composer = true;
        }

        ui.separator();
        let voice = self.voice_channels_ui(ui, active_voice_channel);
        Navigation {
            selected_text,
            voice,
        }
    }

    pub fn conversation(&mut self, ui: &mut Ui, address: &str, send: Dispatch<'_>) {
        self.expire_pending(ui.ctx(), send);
        ui.horizontal(|ui| {
            ui.small(format!(
                "{} · {}",
                self.home.server_name,
                address.trim_end_matches('/')
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.small(if self.archive {
                    "Archived channel"
                } else {
                    "Text channel"
                });
            });
        });
        if let Some(channel_id) = self.selected_id() {
            ui.heading(format!(
                "# {}",
                self.channel_name(channel_id)
                    .expect("selected channel exists")
            ));
        }
        self.connection_ui(ui, send);
        let Some(conversation) = &self.conversation else {
            self.empty_channels_ui(ui);
            return;
        };
        if self.archive {
            ui.label("Archived — history is read-only.");
        } else if self.is_text_offline()
            && (conversation.loaded || !conversation.messages.is_empty())
        {
            ui.label("Cached history — read-only while disconnected.");
        }
        if let Some(message) = &self.warning {
            warning(ui, message);
        }
        if let Some(message) = self.notice {
            ui.label(message);
        }
        ui.separator();

        // Lay out the composer first at the bottom so only the actual remaining space scrolls.
        ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
            if !self.archive {
                self.composer_ui(ui, send);
                ui.separator();
            }
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                self.history_ui(ui, send);
            });
        });
    }

    fn empty_channels_ui(&self, ui: &mut Ui) {
        ui.label(if self.archive {
            "No archived text channels."
        } else {
            "No active text channels."
        });
    }

    fn connection_ui(&mut self, ui: &mut Ui, send: Dispatch<'_>) {
        match self.connection {
            Connection::Connecting => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Connecting to text…");
                });
            }
            Connection::Online(_) => {}
            Connection::Offline(message) => {
                ui.horizontal_wrapped(|ui| {
                    warning(ui, "Text disconnected — reconnecting automatically");
                    if ui.button("Reconnect now").clicked() {
                        send(text::Command::Reconnect);
                    }
                });
                ui.label(message);
            }
        }
    }

    fn voice_channels_ui(&self, ui: &mut Ui, active: Option<&str>) -> Option<VoiceChannel> {
        ui.add_space(6.0);
        ui.small(
            egui::RichText::new("VOICE CHANNELS").color(egui::Color32::from_rgb(148, 163, 184)),
        );
        let mut channels = self
            .home
            .channels
            .iter()
            .filter(|channel| channel.kind == ChannelKind::Voice && !channel.archived)
            .peekable();
        if channels.peek().is_none() {
            ui.label("None");
        }
        if self.voice_presence.is_none() {
            ui.small("Presence unavailable");
        }
        let mut activated = None;
        for channel in channels {
            let already_joining_or_joined = active == Some(channel.id.as_str());
            let clicked = ui
                .push_id(&channel.id, |ui| {
                    row_button(
                        ui,
                        &channel.name,
                        Some(if already_joining_or_joined {
                            "In call"
                        } else {
                            "Join"
                        }),
                        false,
                        !already_joining_or_joined,
                    )
                })
                .inner
                .clicked()
                && !already_joining_or_joined;
            if clicked {
                activated = Some(VoiceChannel {
                    id: channel.id.clone(),
                    name: channel.name.clone(),
                });
            }
            if let Some(rosters) = &self.voice_presence {
                match rosters.get(&channel.id) {
                    Some(participants) if !participants.is_empty() => {
                        for participant in participants {
                            ui.horizontal(|ui| {
                                ui.add_space(10.0);
                                avatar(ui, &participant.member_id, &participant.display_name, 20.0);
                                if participant.speaking {
                                    ui.small(
                                        egui::RichText::new(&participant.display_name).strong(),
                                    );
                                } else {
                                    ui.small(&participant.display_name);
                                }
                                if participant.muted {
                                    mute_icon(ui, 18.0);
                                }
                            });
                        }
                    }
                    _ => {
                        ui.horizontal(|ui| {
                            ui.add_space(18.0);
                            ui.small("Empty");
                        });
                    }
                }
            }
        }
        activated
    }

    fn history_ui(&mut self, ui: &mut Ui, send: Dispatch<'_>) {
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

        let mut scroll = egui::ScrollArea::vertical()
            .id_salt((
                "conversation",
                &conversation.channel_id,
                conversation.timeline,
            ))
            .auto_shrink([false, false])
            .min_scrolled_height(0.0)
            .stick_to_bottom(true);
        if std::mem::take(&mut conversation.reveal_older) {
            scroll = scroll.vertical_scroll_offset(0.0).stick_to_bottom(false);
        }
        scroll.show(ui, |ui| {
            let width = ui.available_width();
            let spacing = ui.spacing().item_spacing.x;
            let column = width.min(MESSAGE_COLUMN_WIDTH);
            let inset = if column + spacing < width {
                (width - column) * 0.5 - spacing
            } else {
                0.0
            };
            ui.horizontal_top(|ui| {
                if inset > 0.0 {
                    ui.add_space(inset);
                }
                ui.vertical(|ui| {
                    ui.set_max_width(column);
                    if conversation.loaded && conversation.messages.is_empty() {
                        ui.label("No messages yet.");
                    }
                    for visible in conversation.messages.values() {
                        let message = &visible.message;
                        ui.horizontal_top(|ui| {
                            avatar(ui, &message.author_id, &message.author_name, 28.0);
                            ui.vertical(|ui| {
                                ui.horizontal_wrapped(|ui| {
                                    let name = ui.strong(&message.author_name);
                                    match &visible.timestamp {
                                        Some(full) => {
                                            name.on_hover_text(format!(
                                                "{} · {full}",
                                                message.author_id
                                            ));
                                        }
                                        None => {
                                            name.on_hover_text(&message.author_id);
                                        }
                                    }
                                    if message.author_id == self.home.membership.id {
                                        ui.small("(You)");
                                    }
                                    if let Some(short) = &visible.short_timestamp {
                                        ui.small(short);
                                    }
                                });
                                ui.label(&message.body);
                            });
                        });
                        ui.add_space(2.0);
                        ui.separator();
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
                                    .add_enabled(
                                        connected.is_some(),
                                        egui::Button::new("Retry message"),
                                    )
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
            });
        });
        if let Some(page) = page {
            self.read(page, send);
            self.reconcile(send);
        }
    }

    fn composer_ui(&mut self, ui: &mut Ui, send: Dispatch<'_>) {
        let connected = match self.connection {
            Connection::Online(epoch) => Some(epoch),
            _ => None,
        };
        let channel_name = self
            .selected_id()
            .and_then(|id| self.channel_name(id))
            .unwrap_or_default()
            .to_owned();
        let conversation = self.conversation.as_mut().expect("channel selected");
        let channel_id = &conversation.channel_id;
        let draft = &mut conversation.draft;
        let button = egui::WidgetText::from("Send").into_galley(
            ui,
            Some(egui::TextWrapMode::Extend),
            f32::INFINITY,
            egui::TextStyle::Button,
        );
        let button_size = button.size() + 2.0 * ui.spacing().button_padding;
        let editor_margin = egui::Margin::symmetric(10, 7);
        let row_height = ui.text_style_height(&egui::TextStyle::Body) + editor_margin.sum().y;
        let row_height = row_height
            .max(button_size.y)
            .max(ui.spacing().interact_size.y);
        let editor = ui
            .allocate_ui_with_layout(
                egui::vec2(ui.available_width(), row_height),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let width = ui.available_width() - button_size.x - ui.spacing().item_spacing.x;
                    let editor = ui.add_sized(
                        egui::vec2(width.max(0.0), row_height),
                        TextEdit::singleline(&mut *draft)
                            .hint_text(format!("Message #{channel_name}"))
                            .desired_width(f32::INFINITY)
                            .id(ui.make_persistent_id(("composer", channel_id)))
                            .margin(editor_margin)
                            .char_limit(8192),
                    );
                    let enter = editor.lost_focus()
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    let sendable = connected.is_some() && !draft.trim().is_empty();
                    let clicked = ui
                        .add_enabled(sendable, egui::Button::new(button))
                        .clicked();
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
                    editor
                },
            )
            .inner;
        self.composer_focused = editor.has_focus();
        if self.focus_composer {
            self.focus_composer = false;
            editor.request_focus();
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
            send(text::Command::Request {
                epoch,
                request: TextRequest::Read {
                    channel_id: conversation.channel_id.clone(),
                    before: match page {
                        Page::Latest => None,
                        Page::Older(id) => Some(id),
                    },
                },
            });
        } else {
            send(text::Command::Request {
                epoch,
                request: TextRequest::ClearSelection,
            });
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
            send(text::Command::Request {
                epoch,
                request: TextRequest::Reconcile { send_ids },
            });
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
