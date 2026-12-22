//! GPUI shell: the migration-target UI (see `.scratch/gpui-migration`).
//! Ticket 01 scope: window, server rail, channel sidebar, placeholder
//! conversation pane, palette parity with the egui client, and the
//! worker-reply bridge. The egui UI remains the default entry point
//! until the final migration ticket.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    time::{Duration, Instant},
};

use futures_util::StreamExt as _;
use gpui::prelude::*;
use gpui::{
    App, Bounds, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, Hsla,
    KeyDownEvent, MouseButton, MouseDownEvent, QuitMode, ScrollHandle, TitlebarOptions, Window,
    WindowBounds, WindowOptions, div, px, rgb, size,
};
use gpui_platform::application;
use time::OffsetDateTime;
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;
use voice_protocol::{
    Channel, ChannelKind, Membership, ServerTheme, TextEvent, TextMessage, TextRequest,
    VoiceParticipant,
};

use crate::{
    api::Origin,
    audio::{self, AudioSettings, DeviceChoice, DeviceLists, LocalPlayback, MicTest, SampleState},
    call::VoiceBar,
    chat::VoiceChannel,
    profile::Profile,
    text, voice,
    worker::{Command, ReadyServer, Reply, Worker},
};

type Rgb = (u8, u8, u8);

fn col(c: Rgb) -> Hsla {
    rgb(((u32::from(c.0)) << 16) | ((u32::from(c.1)) << 8) | u32::from(c.2)).into()
}

fn mix(a: Rgb, b: Rgb, amount: f32) -> Rgb {
    let amount = amount.clamp(0.0, 1.0);
    let channel =
        |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * amount).round() as u8;
    (channel(a.0, b.0), channel(a.1, b.1), channel(a.2, b.2))
}

fn parse_hex_color(value: &str) -> Option<Rgb> {
    let hex = value.strip_prefix('#')?.as_bytes();
    if hex.len() != 6 {
        return None;
    }
    let nibble = |byte: u8| -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    };
    let byte = |pair: &[u8]| Some((nibble(pair[0])? << 4) | nibble(pair[1])?);
    Some((byte(&hex[0..2])?, byte(&hex[2..4])?, byte(&hex[4..6])?))
}

fn relative_luminance(c: Rgb) -> f32 {
    let linear = |channel: u8| {
        let srgb = f32::from(channel) / 255.0;
        if srgb <= 0.04045 {
            srgb / 12.92
        } else {
            ((srgb + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(c.0) + 0.7152 * linear(c.1) + 0.0722 * linear(c.2)
}

fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    let (light, dark) = {
        let (x, y) = (relative_luminance(a), relative_luminance(b));
        if x >= y { (x, y) } else { (y, x) }
    };
    (light + 0.05) / (dark + 0.05)
}

/// Four-color server theme plus derived shades — same semantics and
/// values as the egui client's `Palette` (ticket 0.5-02), ported to
/// RGB tuples for GPUI's `Hsla`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Palette {
    accent: Rgb,
    background: Rgb,
    surface: Rgb,
    text: Rgb,
}

// Some derivations are exercised only by tests until later migration
// tickets consume them in widgets.
#[allow(dead_code)]
impl Palette {
    const DEFAULT: Self = Self {
        accent: (150, 160, 255),
        background: (16, 18, 22),
        surface: (27, 31, 39),
        text: (232, 234, 240),
    };

    fn window_fill(&self) -> Rgb {
        mix(self.background, self.surface, 0.5)
    }

    fn extreme_bg(&self) -> Rgb {
        mix(self.background, (0, 0, 0), 0.35)
    }

    fn outline(&self) -> Rgb {
        mix(self.text, self.background, 0.7)
    }

    fn inactive_fill(&self) -> Rgb {
        mix(self.surface, (255, 255, 255), 0.07)
    }

    fn hover_fill(&self) -> Rgb {
        mix(self.surface, (255, 255, 255), 0.15)
    }

    fn selection_fill(&self) -> Rgb {
        let fill = mix(self.accent, self.surface, 0.55);
        if contrast_ratio(self.text, fill) < 3.0 {
            self.surface
        } else {
            fill
        }
    }

    fn call_fill(&self) -> Rgb {
        mix(self.surface, self.accent, 0.12)
    }

    fn muted(&self) -> Rgb {
        mix(self.text, self.background, 0.42)
    }
}

fn resolve_palette(theme: Option<&ServerTheme>) -> Palette {
    let Some(theme) = theme else {
        return Palette::DEFAULT;
    };
    let parsed = (
        parse_hex_color(&theme.accent),
        parse_hex_color(&theme.background),
        parse_hex_color(&theme.surface),
        parse_hex_color(&theme.text),
    );
    let (Some(accent), Some(background), Some(surface), Some(text)) = parsed else {
        return Palette::DEFAULT;
    };
    if contrast_ratio(text, background) < 3.0 || contrast_ratio(text, surface) < 3.0 {
        return Palette::DEFAULT;
    }
    Palette {
        accent,
        background,
        surface,
        text,
    }
}

struct Submit;

impl EventEmitter<Submit> for TextInput {}

/// Single-line composer input (GPUI port of the egui TextEdit usage:
/// typing, selection, Enter-to-send via [`Submit`], 8192-char limit).
struct TextInput {
    focus: FocusHandle,
    content: String,
    cursor: usize,
    anchor: Option<usize>,
    placeholder: String,
    surface: Rgb,
    text_rgb: Rgb,
    muted: Rgb,
    accent: Rgb,
    selection: Rgb,
    outline: Rgb,
    undo_stack: Vec<(String, usize)>,
    hscroll: ScrollHandle,
}

impl TextInput {
    fn new(cx: &mut App) -> Self {
        let default = Palette::DEFAULT;
        Self {
            focus: cx.focus_handle(),
            content: String::new(),
            cursor: 0,
            anchor: None,
            placeholder: String::new(),
            surface: default.surface,
            text_rgb: default.text,
            muted: default.muted(),
            accent: default.accent,
            selection: default.selection_fill(),
            outline: default.outline(),
            undo_stack: Vec::new(),
            hscroll: ScrollHandle::new(),
        }
    }

    fn apply_palette(&mut self, palette: Palette) {
        self.surface = palette.surface;
        self.text_rgb = palette.text;
        self.muted = palette.muted();
        self.accent = palette.accent;
        self.selection = palette.selection_fill();
        self.outline = palette.outline();
    }

    fn set_content(&mut self, content: String, placeholder: String, cx: &mut Context<Self>) {
        self.undo_stack.clear();
        self.content = content;
        self.cursor = self.content.len();
        self.anchor = None;
        self.placeholder = placeholder;
        cx.notify();
    }

    fn selected_range(&self) -> (usize, usize) {
        match self.anchor {
            Some(anchor) => (anchor.min(self.cursor), anchor.max(self.cursor)),
            None => (self.cursor, self.cursor),
        }
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content[..offset.min(self.content.len())]
            .char_indices()
            .last()
            .map(|(ix, _)| ix)
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content[offset.min(self.content.len())..]
            .char_indices()
            .nth(1)
            .map(|(ix, _)| offset + ix)
            .unwrap_or(self.content.len())
    }

    fn snapshot(&mut self) {
        self.undo_stack.push((self.content.clone(), self.cursor));
        if self.undo_stack.len() > 100 {
            self.undo_stack.remove(0);
        }
    }

    fn replace_selection(&mut self, text: &str) {
        self.snapshot();
        let (start, end) = self.selected_range();
        let room = 8192usize
            .saturating_sub(self.content.chars().count())
            .saturating_add(self.content[start..end].chars().count());
        let text: String = text.chars().take(room).collect();
        self.content.replace_range(start..end, &text);
        self.cursor = start + text.len();
        self.anchor = None;
    }

    fn move_cursor(&mut self, offset: usize, extend: bool) {
        if extend {
            if self.anchor.is_none() {
                let (start, end) = self.selected_range();
                self.anchor = Some(if offset >= end { end } else { start });
            }
        } else {
            self.anchor = None;
        }
        self.cursor = offset;
    }

    fn handle_key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let command = keystroke.modifiers.control || keystroke.modifiers.platform;
        let shift = keystroke.modifiers.shift;
        match key {
            "enter" => {
                if !self.content.trim().is_empty() {
                    cx.emit(Submit);
                }
            }
            "backspace" => {
                let (start, end) = self.selected_range();
                if start == end {
                    let prev = self.previous_boundary(self.cursor);
                    if prev != end {
                        self.snapshot();
                        self.anchor = None;
                        self.cursor = prev;
                        self.content.replace_range(prev..end, "");
                    }
                } else {
                    self.replace_selection("");
                }
            }
            "delete" => {
                let (start, end) = self.selected_range();
                if start == end {
                    let next = self.next_boundary(self.cursor);
                    if next != start {
                        self.snapshot();
                        self.content.replace_range(start..next, "");
                    }
                } else {
                    self.replace_selection("");
                }
            }
            "left" => {
                let (start, end) = self.selected_range();
                let target = if start != end && !shift {
                    start
                } else {
                    self.previous_boundary(self.cursor)
                };
                self.move_cursor(target, shift);
            }
            "right" => {
                let (start, end) = self.selected_range();
                let target = if start != end && !shift {
                    end
                } else {
                    self.next_boundary(self.cursor)
                };
                self.move_cursor(target, shift);
            }
            "home" => self.move_cursor(0, shift),
            "end" => self.move_cursor(self.content.len(), shift),
            "a" if command => {
                self.anchor = Some(0);
                self.cursor = self.content.len();
            }
            "c" if command => {
                let (start, end) = self.selected_range();
                if start != end {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.content[start..end].to_owned(),
                    ));
                }
            }
            "x" if command => {
                let (start, end) = self.selected_range();
                if start != end {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        self.content[start..end].to_owned(),
                    ));
                    self.replace_selection("");
                }
            }
            "v" if command => {
                if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                    self.replace_selection(&text);
                }
            }
            "z" if command && !keystroke.modifiers.shift => {
                if let Some((content, cursor)) = self.undo_stack.pop() {
                    self.content = content;
                    self.cursor = cursor.min(self.content.len());
                    self.anchor = None;
                }
            }
            _ => {
                // Printable input arrives via key_char (correct for
                // space, shift-letter case, Option/non-US layouts);
                // command chords report None there.
                if !command
                    && let Some(chars) = &keystroke.key_char
                    && !chars.chars().any(char::is_control)
                {
                    let owned = chars.clone();
                    self.replace_selection(&owned);
                }
            }
        }
        cx.notify();
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (sel_start, sel_end) = self.selected_range();
        let mut segments: Vec<gpui::AnyElement> = Vec::new();
        if self.content.is_empty() {
            segments.push(
                div()
                    .w(px(1.0))
                    .h(px(18.0))
                    .bg(col(self.accent))
                    .into_any_element(),
            );
            segments.push(
                div()
                    .text_color(col(self.muted))
                    .child(self.placeholder.clone())
                    .into_any_element(),
            );
        } else {
            let mut points = vec![0, self.content.len(), sel_start, sel_end, self.cursor];
            points.sort_unstable();
            points.dedup();
            for window in points.windows(2) {
                let (a, b) = (window[0], window[1]);
                if a == self.cursor {
                    segments.push(
                        div()
                            .w(px(1.0))
                            .h(px(18.0))
                            .bg(col(self.accent))
                            .into_any_element(),
                    );
                }
                if a < b {
                    let selected = a >= sel_start && a < sel_end;
                    let run = div()
                        .text_color(col(self.text_rgb))
                        .child(self.content[a..b].to_owned());
                    segments.push(if selected {
                        run.bg(col(self.selection)).into_any_element()
                    } else {
                        run.into_any_element()
                    });
                }
            }
            if self.cursor == self.content.len() {
                segments.push(
                    div()
                        .w(px(1.0))
                        .h(px(18.0))
                        .bg(col(self.accent))
                        .into_any_element(),
                );
            }
        }
        div()
            .id("composer-input")
            .track_focus(&self.focus)
            .on_key_down(
                cx.listener(|this, event: &KeyDownEvent, _window, cx| this.handle_key(event, cx)),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    cx.stop_propagation();
                }),
            )
            .flex()
            .flex_row()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(col(self.outline))
            .bg(col(self.surface))
            .px_3()
            .py_2()
            .track_scroll(&self.hscroll)
            .overflow_x_scroll()
            .text_size(px(15.0))
            .child(div().flex().flex_row().items_center().children(segments))
    }
}

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(15);
const RECONCILE_BATCH: usize = 256;

#[derive(Clone, PartialEq)]
enum Conn {
    Connecting,
    Online(u64),
    Offline(String),
}

enum Expected {
    History(u64),
    Reconcile,
}

enum SendStatus {
    Pending(Instant),
    Unconfirmed,
    Failed(String),
}

struct PendingSend {
    id: String,
    channel_id: String,
    body: String,
    status: SendStatus,
}

struct VisibleMessage {
    message: TextMessage,
    short_timestamp: Option<String>,
    expires_at: Option<Instant>,
}

impl From<TextMessage> for VisibleMessage {
    fn from(message: TextMessage) -> Self {
        let expires_at = message
            .expires_in_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms.max(0) as u64));
        let short_timestamp = message
            .sent_at_unix_ms
            .and_then(format_timestamp)
            .map(|t| t[11..16].to_owned());
        Self {
            message,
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

#[derive(Default)]
struct Conversation {
    channel_id: String,
    messages: BTreeMap<i64, VisibleMessage>,
    oldest: Option<i64>,
    has_more: bool,
    awaiting: Option<u64>,
    loaded: bool,
    timeline: u64,
}

struct ChatData {
    connection: Conn,
    scroll: ScrollHandle,
    expected: VecDeque<Expected>,
    next_read: u64,
    pending: Vec<PendingSend>,
    warning: Option<String>,
    notice: Option<String>,
    conversation: Option<Conversation>,
    voice_presence: Option<HashMap<String, Vec<VoiceParticipant>>>,
}

impl Default for Conn {
    fn default() -> Self {
        Conn::Connecting
    }
}

impl Default for ChatData {
    fn default() -> Self {
        Self {
            connection: Conn::Connecting,
            scroll: ScrollHandle::new(),
            expected: VecDeque::new(),
            next_read: 0,
            pending: Vec::new(),
            warning: None,
            notice: None,
            conversation: None,
            voice_presence: None,
        }
    }
}

fn avatar_color(member_id: &str) -> Rgb {
    const PALETTE: [Rgb; 8] = [
        (124, 92, 191),
        (46, 125, 107),
        (179, 86, 47),
        (58, 110, 165),
        (160, 61, 99),
        (91, 122, 58),
        (138, 109, 59),
        (74, 85, 104),
    ];
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in member_id.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    PALETTE[(hash % PALETTE.len() as u64) as usize]
}

struct ShellServer {
    origin: Origin,
    name: Option<String>,
    theme: Option<ServerTheme>,
    channels: Vec<Channel>,
    members: Vec<Membership>,
    self_id: String,
    generation: u64,
    signed_out: bool,
    failed: bool,
    chat: ChatData,
}

impl ShellServer {
    fn text_channels(&self) -> impl Iterator<Item = &Channel> {
        self.channels
            .iter()
            .filter(|c| c.kind == ChannelKind::Text && !c.archived)
    }

    fn archived_channels(&self) -> impl Iterator<Item = &Channel> {
        self.channels
            .iter()
            .filter(|c| c.kind == ChannelKind::Text && c.archived)
    }

    fn voice_channels(&self) -> impl Iterator<Item = &Channel> {
        self.channels
            .iter()
            .filter(|c| c.kind == ChannelKind::Voice && !c.archived)
    }

    fn channel_name(&self, id: &str) -> Option<&str> {
        self.channels
            .iter()
            .find(|c| c.id == id)
            .map(|c| c.name.as_str())
    }

    fn selected_channel_archived(&self) -> bool {
        self.chat
            .conversation
            .as_ref()
            .and_then(|conv| self.channels.iter().find(|c| c.id == conv.channel_id))
            .map(|c| c.archived)
            .unwrap_or(false)
    }
}

impl ShellServer {
    fn tile_label(&self) -> String {
        let source = self.name.as_deref().unwrap_or_else(|| self.origin.as_str());
        source
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_owned())
    }
}

struct ShellState {
    servers: Vec<ShellServer>,
    selected: Option<usize>,
    loaded: bool,
    profile_failed: bool,
    worker_stopped: bool,
    commands: UnboundedSender<Command>,
    composer: Entity<TextInput>,
    drafts: HashMap<String, String>,
    focus_composer: bool,
    voice: VoiceBar,
    call_devices: Option<(String, String)>,
    show_settings: bool,
    settings_audio_tab: bool,
    audio_settings: AudioSettings,
    audio_load_failed: bool,
    audio_save_failed: bool,
    device_lists: Option<DeviceLists>,
    mic_test: Option<MicTest>,
    mic_level_rx: Option<tokio::sync::watch::Receiver<f32>>,
    mic_level: f32,
    mic_error: Option<String>,
    test_playback: Option<LocalPlayback>,
    playback_error: Option<String>,
    mic_was_recording: bool,
    tick_count: u64,
}

impl ShellState {
    fn new(
        commands: UnboundedSender<Command>,
        audio_settings: AudioSettings,
        audio_load_failed: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| TextInput::new(cx));
        cx.subscribe(&composer, |this, _input, _event: &Submit, cx| {
            this.submit_composer(cx);
        })
        .detach();
        cx.observe(&composer, |_this, _input, cx| {
            cx.notify();
        })
        .detach();
        Self {
            servers: Vec::new(),
            selected: None,
            loaded: false,
            profile_failed: false,
            worker_stopped: false,
            commands,
            composer,
            drafts: HashMap::new(),
            focus_composer: false,
            voice: VoiceBar::default(),
            call_devices: None,
            // Smoke-test aid: VOICE_GPUI_OPEN_SETTINGS=1 opens Settings
            // at launch (device lists are still refreshed on toggle).
            show_settings: std::env::var_os("VOICE_GPUI_OPEN_SETTINGS").is_some(),
            settings_audio_tab: true,
            audio_settings,
            audio_load_failed,
            audio_save_failed: false,
            device_lists: if std::env::var_os("VOICE_GPUI_OPEN_SETTINGS").is_some() {
                Some(audio::list_devices())
            } else {
                None
            },
            mic_test: None,
            mic_level_rx: None,
            mic_level: 0.0,
            mic_error: None,
            test_playback: None,
            playback_error: None,
            mic_was_recording: false,
            tick_count: 0,
        }
    }

    fn draft_key(origin: &Origin, channel_id: &str) -> String {
        format!("{}|{}", origin.as_str(), channel_id)
    }

    fn read_page(&mut self, index: usize, older_than: Option<i64>) {
        let server = &mut self.servers[index];
        if !matches!(server.chat.connection, Conn::Online(_)) {
            return;
        }
        let Some(conversation) = &mut server.chat.conversation else {
            let epoch = match server.chat.connection {
                Conn::Online(epoch) => epoch,
                _ => unreachable!(),
            };
            let _ = self.commands.send(Command::Text(
                server.origin.clone(),
                server.generation,
                text::Command::Request {
                    epoch,
                    request: TextRequest::ClearSelection,
                },
            ));
            return;
        };
        server.chat.next_read += 1;
        let read_id = server.chat.next_read;
        conversation.awaiting = Some(read_id);
        if older_than.is_none() {
            conversation.timeline = read_id;
        }
        server.chat.expected.push_back(Expected::History(read_id));
        server.chat.warning = None;
        let channel_id = conversation.channel_id.clone();
        let origin = server.origin.clone();
        let generation = server.generation;
        let epoch = match server.chat.connection {
            Conn::Online(epoch) => epoch,
            _ => unreachable!(),
        };
        let _ = self.commands.send(Command::Text(
            origin,
            generation,
            text::Command::Request {
                epoch,
                request: TextRequest::Read {
                    channel_id,
                    before: older_than,
                },
            },
        ));
    }

    fn reconcile_server(&mut self, index: usize) {
        let server = &self.servers[index];
        let Conn::Online(epoch) = server.chat.connection else {
            return;
        };
        let ids: Vec<String> = server
            .chat
            .pending
            .iter()
            .filter(|item| !matches!(item.status, SendStatus::Pending(_)))
            .map(|item| item.id.clone())
            .collect();
        let origin = server.origin.clone();
        let generation = server.generation;
        for batch in ids.chunks(RECONCILE_BATCH) {
            self.servers[index]
                .chat
                .expected
                .push_back(Expected::Reconcile);
            let _ = self.commands.send(Command::Text(
                origin.clone(),
                generation,
                text::Command::Request {
                    epoch,
                    request: TextRequest::Reconcile {
                        send_ids: batch.to_vec(),
                    },
                },
            ));
        }
    }

    fn set_channels(
        &mut self,
        index: usize,
        channels: Vec<Channel>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.servers[index].channels = channels;
        let selected_id = self.servers[index]
            .chat
            .conversation
            .as_ref()
            .map(|c| c.channel_id.clone());
        if let Some(id) = &selected_id
            && self.servers[index].channels.iter().any(|c| &c.id == id)
        {
            return false;
        }
        let first_text = self.servers[index]
            .channels
            .iter()
            .find(|c| c.kind == ChannelKind::Text && !c.archived)
            .or_else(|| {
                self.servers[index]
                    .channels
                    .iter()
                    .find(|c| c.kind == ChannelKind::Text)
            })
            .map(|c| c.id.clone());
        let Some(channel_id) = first_text else {
            self.servers[index].chat.conversation = None;
            return true;
        };
        let origin = self.servers[index].origin.clone();
        let name = self.servers[index]
            .channel_name(&channel_id)
            .unwrap_or_default()
            .to_owned();
        let draft = self
            .drafts
            .remove(&Self::draft_key(&origin, &channel_id))
            .unwrap_or_default();
        self.servers[index].chat.conversation = Some(Conversation {
            channel_id,
            ..Conversation::default()
        });
        if self.selected == Some(index) {
            self.composer.update(cx, |input, cx| {
                input.set_content(draft, format!("Message #{name}"), cx)
            });
        }
        true
    }

    fn select_channel(&mut self, channel_id: String, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        let origin = self.servers[index].origin.clone();
        let current = self.composer.read(cx).content.clone();
        if let Some(conversation) = &self.servers[index].chat.conversation {
            if conversation.channel_id == channel_id {
                return;
            }
            if !current.is_empty() {
                self.drafts
                    .insert(Self::draft_key(&origin, &conversation.channel_id), current);
            }
        }
        let draft = self
            .drafts
            .remove(&Self::draft_key(&origin, &channel_id))
            .unwrap_or_default();
        let name = self.servers[index]
            .channel_name(&channel_id)
            .unwrap_or_default()
            .to_owned();
        self.servers[index].chat.conversation = Some(Conversation {
            channel_id: channel_id.clone(),
            ..Conversation::default()
        });
        self.servers[index].chat.warning = None;
        self.servers[index].chat.notice = None;
        self.composer.update(cx, |input, cx| {
            input.set_content(draft, format!("Message #{name}"), cx)
        });
        self.focus_composer = true;
        self.read_page(index, None);
        let palette = self.palette();
        self.composer
            .update(cx, |input, _cx| input.apply_palette(palette));
        cx.notify();
    }

    fn switch_server(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.selected == Some(index) {
            return;
        }
        let current = self.composer.read(cx).content.clone();
        if let Some(old_idx) = self.selected {
            let saved = self.servers[old_idx]
                .chat
                .conversation
                .as_ref()
                .map(|conv| {
                    (
                        Self::draft_key(&self.servers[old_idx].origin, &conv.channel_id),
                        current.clone(),
                    )
                });
            if let Some((key, draft)) = saved {
                if draft.is_empty() {
                    self.drafts.remove(&key);
                } else {
                    self.drafts.insert(key, draft);
                }
            }
        }
        self.selected = Some(index);
        let (draft, placeholder) = match &self.servers[index].chat.conversation {
            Some(conv) => {
                let channel_id = conv.channel_id.clone();
                let draft = self
                    .drafts
                    .remove(&Self::draft_key(&self.servers[index].origin, &channel_id))
                    .unwrap_or_default();
                let name = self.servers[index]
                    .channel_name(&channel_id)
                    .unwrap_or_default()
                    .to_owned();
                (draft, format!("Message #{name}"))
            }
            None => (String::new(), String::new()),
        };
        self.composer
            .update(cx, |input, cx| input.set_content(draft, placeholder, cx));
        let palette = self.palette();
        self.composer
            .update(cx, |input, _cx| input.apply_palette(palette));
        self.focus_composer = true;
        cx.notify();
    }

    fn submit_composer(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        let body = self.composer.read(cx).content.clone();
        if body.trim().is_empty() || self.servers[index].selected_channel_archived() {
            return;
        }
        let server = &self.servers[index];
        let Conn::Online(epoch) = server.chat.connection else {
            return;
        };
        let Some(conversation) = &server.chat.conversation else {
            return;
        };
        let item = PendingSend {
            id: Uuid::new_v4().to_string(),
            channel_id: conversation.channel_id.clone(),
            body,
            status: SendStatus::Pending(Instant::now() + CONFIRM_TIMEOUT),
        };
        let origin = server.origin.clone();
        let generation = server.generation;
        let _ = self.commands.send(Command::Text(
            origin,
            generation,
            text::Command::Request {
                epoch,
                request: TextRequest::Send {
                    channel_id: item.channel_id.clone(),
                    send_id: item.id.clone(),
                    body: item.body.clone(),
                },
            },
        ));
        self.servers[index].chat.pending.push(item);
        self.servers[index].chat.notice = None;
        self.servers[index].chat.scroll.scroll_to_bottom();
        let composer = self.composer.clone();
        composer.update(cx, |input, cx| {
            let placeholder = input.placeholder.clone();
            input.set_content(String::new(), placeholder, cx);
        });
        self.focus_composer = true;
        cx.notify();
    }

    fn retry_pending(&mut self, index: usize, send_id: &str) {
        let Conn::Online(epoch) = self.servers[index].chat.connection else {
            return;
        };
        let origin = self.servers[index].origin.clone();
        let generation = self.servers[index].generation;
        let (channel_id, body) = {
            let Some(item) = self.servers[index]
                .chat
                .pending
                .iter_mut()
                .find(|item| item.id == send_id)
            else {
                return;
            };
            item.status = SendStatus::Pending(Instant::now() + CONFIRM_TIMEOUT);
            (item.channel_id.clone(), item.body.clone())
        };
        let _ = self.commands.send(Command::Text(
            origin,
            generation,
            text::Command::Request {
                epoch,
                request: TextRequest::Send {
                    channel_id,
                    send_id: send_id.to_owned(),
                    body,
                },
            },
        ));
    }

    fn expire_pending_all(&mut self) -> bool {
        let now = Instant::now();
        let mut changed = false;
        for index in 0..self.servers.len() {
            let server = &mut self.servers[index];
            let mut expired = false;
            for item in &mut server.chat.pending {
                if let SendStatus::Pending(deadline) = item.status
                    && now >= deadline
                {
                    item.status = SendStatus::Unconfirmed;
                    expired = true;
                }
            }
            if let Some(conversation) = &mut server.chat.conversation {
                let before = conversation.messages.len();
                conversation
                    .messages
                    .retain(|_, visible| visible.expires_at.is_none_or(|e| e > now));
                if conversation.messages.len() != before {
                    expired = true;
                }
            }
            if expired {
                changed = true;
                self.reconcile_server(index);
            }
        }
        changed
    }

    fn at_bottom(&self, index: usize) -> bool {
        let scroll = &self.servers[index].chat.scroll;
        scroll.offset().y >= -scroll.max_offset().y - px(2.0)
    }

    fn insert_message(&mut self, index: usize, message: TextMessage) {
        let was_bottom = self.at_bottom(index);
        let own = self.servers[index].self_id == message.author_id;
        let server = &mut self.servers[index];
        let inserted = server
            .chat
            .conversation
            .as_mut()
            .filter(|c| c.channel_id == message.channel_id && c.loaded)
            .map(|c| {
                c.messages.insert(message.id, message.into());
            })
            .is_some();
        if inserted && (own || was_bottom) {
            self.servers[index].chat.scroll.scroll_to_bottom();
        }
    }

    fn apply_text_update(&mut self, index: usize, update: text::Update, cx: &mut Context<Self>) {
        match update {
            text::Update::Connected { epoch, channels } => {
                let server = &mut self.servers[index];
                server.chat.connection = Conn::Online(epoch);
                server.chat.warning = None;
                server.chat.voice_presence = None;
                if let Some(conversation) = &mut server.chat.conversation {
                    let channel_id = std::mem::take(&mut conversation.channel_id);
                    *conversation = Conversation {
                        channel_id,
                        ..Conversation::default()
                    };
                }
                self.set_channels(index, channels, cx);
                self.read_page(index, None);
                self.reconcile_server(index);
            }
            text::Update::Disconnected(message) => {
                let server = &mut self.servers[index];
                server.chat.connection = Conn::Offline(message.to_owned());
                server.chat.voice_presence = None;
                server.chat.expected.clear();
                if let Some(conversation) = &mut server.chat.conversation {
                    conversation.awaiting = None;
                }
                for item in &mut server.chat.pending {
                    if matches!(item.status, SendStatus::Pending(_)) {
                        item.status = SendStatus::Unconfirmed;
                    }
                }
            }
            text::Update::Event(event) => self.apply_text_event(index, event, cx),
            text::Update::MembershipLost | text::Update::MembershipUnknown => {}
        }
    }

    fn apply_text_event(&mut self, index: usize, event: TextEvent, cx: &mut Context<Self>) {
        match event {
            TextEvent::SelectionCleared => {}
            TextEvent::History {
                channel_id,
                before,
                messages,
                has_more,
            } => {
                let expected = self.servers[index].chat.expected.pop_front();
                let Some(Expected::History(read_id)) = expected else {
                    return;
                };
                let reveal_older = before.is_some();
                let matched = {
                    let server = &mut self.servers[index];
                    if let Some(conversation) = server
                        .chat
                        .conversation
                        .as_mut()
                        .filter(|c| c.channel_id == channel_id && c.awaiting == Some(read_id))
                    {
                        conversation.awaiting = None;
                        conversation.loaded = true;
                        conversation.has_more = has_more;
                        conversation.oldest = messages.first().map(|m| m.id);
                        conversation
                            .messages
                            .extend(messages.into_iter().map(|m| (m.id, m.into())));
                        true
                    } else {
                        false
                    }
                };
                if matched && !reveal_older {
                    self.servers[index].chat.scroll.scroll_to_bottom();
                }
            }
            TextEvent::Message { message } => self.insert_message(index, message),
            TextEvent::Accepted { send_id, message } => {
                let removed = self.servers[index]
                    .chat
                    .pending
                    .iter()
                    .position(|item| item.id == send_id)
                    .map(|pos| self.servers[index].chat.pending.remove(pos));
                if let Some(item) = removed
                    && message.is_none()
                    && self.servers[index]
                        .chat
                        .conversation
                        .as_ref()
                        .is_some_and(|c| c.channel_id == item.channel_id)
                {
                    self.servers[index].chat.notice =
                        Some("Send confirmed. The server no longer retains this message.".into());
                }
                if let Some(message) = message {
                    self.insert_message(index, message);
                }
            }
            TextEvent::Reconciled { confirmed } => {
                self.servers[index].chat.expected.pop_front();
                let confirmed: std::collections::HashSet<&str> =
                    confirmed.iter().map(String::as_str).collect();
                self.servers[index]
                    .chat
                    .pending
                    .retain(|item| !confirmed.contains(item.id.as_str()));
            }
            TextEvent::Rejected {
                send_id: Some(id),
                message,
            } => {
                if let Some(item) = self.servers[index]
                    .chat
                    .pending
                    .iter_mut()
                    .find(|item| item.id == id)
                {
                    item.status = SendStatus::Failed(message);
                }
            }
            TextEvent::Rejected {
                send_id: None,
                message,
            } => match self.servers[index].chat.expected.pop_front() {
                Some(Expected::History(read_id)) => {
                    let server = &mut self.servers[index];
                    if let Some(conversation) = server
                        .chat
                        .conversation
                        .as_mut()
                        .filter(|c| c.awaiting == Some(read_id))
                    {
                        conversation.awaiting = None;
                        server.chat.warning = Some(message);
                    }
                }
                Some(Expected::Reconcile) => {
                    self.servers[index].chat.warning = Some(message);
                }
                None => {}
            },
            TextEvent::Channels { channels } => {
                if self.set_channels(index, channels, cx) {
                    self.read_page(index, None);
                }
            }
            TextEvent::VoicePresence { rooms } => {
                self.servers[index].chat.voice_presence = Some(
                    rooms
                        .into_iter()
                        .map(|room| (room.channel_id, room.participants))
                        .collect(),
                );
            }
            TextEvent::MembershipRemoved => {}
        }
    }

    fn palette(&self) -> Palette {
        self.selected
            .and_then(|index| self.servers.get(index))
            .map(|server| resolve_palette(server.theme.as_ref()))
            .unwrap_or(Palette::DEFAULT)
    }

    fn upsert_home(&mut self, origin: Origin, ready: ReadyServer, cx: &mut Context<Self>) {
        let generation = ready.generation;
        let mut entry = ShellServer {
            origin: origin.clone(),
            name: Some(ready.home.server_name),
            theme: ready.home.theme,
            channels: ready.home.channels,
            members: ready.home.members,
            self_id: ready.home.membership.id,
            generation,
            signed_out: false,
            failed: false,
            chat: ChatData::default(),
        };
        let index = if let Some(index) = self.servers.iter().position(|s| s.origin == origin) {
            entry.chat = std::mem::take(&mut self.servers[index].chat);
            self.servers[index] = entry;
            index
        } else {
            self.servers.push(entry);
            let index = self.servers.len() - 1;
            if self.selected.is_none() {
                self.selected = Some(index);
            }
            index
        };
        if self.servers[index].chat.conversation.is_none() {
            let channels = self.servers[index].channels.clone();
            self.set_channels(index, channels, cx);
        }
        if self.selected == Some(index) {
            let palette = self.palette();
            self.composer
                .update(cx, |input, _cx| input.apply_palette(palette));
        }
        self.loaded = true;
    }

    fn resolve_call_devices(&self) -> (String, String) {
        let lists = audio::list_devices();
        let describe =
            |choice: &DeviceChoice, default_name: &Option<String>, available: &[String]| {
                match choice {
                    DeviceChoice::SystemDefault => match default_name {
                        Some(name) => format!("System default ({name})"),
                        None => "System default".to_owned(),
                    },
                    DeviceChoice::Named(name) => {
                        if available.contains(name) {
                            name.clone()
                        } else {
                            format!("{name} (not available)")
                        }
                    }
                }
            };
        (
            describe(
                &self.audio_settings.input,
                &lists.default_input,
                &lists.inputs,
            ),
            describe(
                &self.audio_settings.output,
                &lists.default_output,
                &lists.outputs,
            ),
        )
    }

    fn join_voice(&mut self, index: usize, channel: VoiceChannel, cx: &mut Context<Self>) {
        let server = &self.servers[index];
        if self
            .voice
            .target()
            .is_some_and(|(origin, id)| origin == &server.origin && id == channel.id)
        {
            return;
        }
        let origin = server.origin.clone();
        let generation = server.generation;
        let server_name = server.name.clone().unwrap_or_default();
        self.stop_device_tests();
        self.call_devices = Some(self.resolve_call_devices());
        let command = self.voice.join(origin, generation, server_name, channel);
        let _ = self.commands.send(command);
        cx.notify();
    }

    fn leave_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.voice.leave() {
            let _ = self.commands.send(command);
        }
        self.call_devices = None;
        cx.notify();
    }

    fn toggle_mute_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.voice.toggle_mute() {
            let _ = self.commands.send(command);
        }
        cx.notify();
    }

    fn stop_device_tests(&mut self) {
        self.mic_was_recording = false;
        self.mic_test = None;
        self.mic_level_rx = None;
        self.mic_level = 0.0;
        self.test_playback = None;
    }

    fn toggle_settings(&mut self, cx: &mut Context<Self>) {
        if self.show_settings {
            self.show_settings = false;
            self.stop_device_tests();
        } else {
            self.show_settings = true;
            self.settings_audio_tab = true;
            self.device_lists = Some(audio::list_devices());
        }
        cx.notify();
    }

    fn apply_audio_settings(&mut self, cx: &mut Context<Self>) {
        self.audio_save_failed = false;
        let _ = self
            .commands
            .send(Command::SetAudioDevices(self.audio_settings.clone()));
        cx.notify();
    }

    fn toggle_mic_test(&mut self, cx: &mut Context<Self>) {
        if self.voice.target().is_some() {
            return;
        }
        if self.mic_test.is_some() {
            self.stop_device_tests();
        } else {
            let (level_tx, level_rx) = tokio::sync::watch::channel(0.0_f32);
            match MicTest::start(&self.audio_settings.input, level_tx) {
                Ok(test) => {
                    self.mic_test = Some(test);
                    self.mic_level_rx = Some(level_rx);
                    self.mic_level = 0.0;
                    self.mic_error = None;
                }
                Err(error) => self.mic_error = Some(error),
            }
        }
        cx.notify();
    }

    /// Periodic work folded into one 100 ms tick: pending expiry,
    /// mic level meter, mic-test error, playback completion.
    fn periodic_tick(&mut self) -> bool {
        self.tick_count += 1;
        let mut changed = self.tick_count % 5 == 0 && self.expire_pending_all();
        let recording = self
            .mic_test
            .as_ref()
            .is_some_and(|test| test.sample_state() == SampleState::Recording);
        if recording != self.mic_was_recording {
            self.mic_was_recording = recording;
            changed = true;
        }
        if let Some(rx) = &self.mic_level_rx {
            let value = *rx.borrow();
            if (value - self.mic_level).abs() > 0.005 {
                self.mic_level = value;
                changed = true;
            }
        }
        if let Some(error) = self.mic_test.as_ref().and_then(MicTest::error) {
            self.stop_device_tests();
            self.mic_error = Some(error);
            changed = true;
        }
        if let Some(result) = self.test_playback.as_mut().and_then(LocalPlayback::poll) {
            self.test_playback = None;
            self.playback_error = result.err();
            changed = true;
        }
        changed
    }

    fn apply(&mut self, reply: Reply, cx: &mut Context<Self>) {
        match reply {
            Reply::ProfileOpened {
                origins,
                signed_out,
            } => {
                self.servers = origins
                    .into_iter()
                    .map(|origin| {
                        let signed_out = signed_out.contains(&origin);
                        ShellServer {
                            origin,
                            name: None,
                            theme: None,
                            channels: Vec::new(),
                            members: Vec::new(),
                            self_id: String::new(),
                            generation: 0,
                            signed_out,
                            failed: false,
                            chat: ChatData::default(),
                        }
                    })
                    .collect();
                self.selected = (!self.servers.is_empty()).then_some(0);
                self.loaded = true;
            }
            Reply::ProfileReadFailed(_) => {
                self.profile_failed = true;
                self.loaded = true;
            }
            Reply::Joined { origin, server } => self.upsert_home(origin, server, cx),
            Reply::AccountUpgraded { origin, server } => self.upsert_home(origin, server, cx),
            Reply::HomeLoaded {
                origin,
                result: Ok(server),
            } => self.upsert_home(origin, server, cx),
            Reply::Text { origin, update } => {
                if let Some(index) = self.servers.iter().position(|s| s.origin == origin) {
                    self.apply_text_update(index, update, cx);
                }
            }
            Reply::HomeLoaded {
                origin,
                result: Err(_),
            } => {
                if let Some(server) = self.servers.iter_mut().find(|s| s.origin == origin) {
                    server.failed = true;
                }
                self.loaded = true;
            }
            Reply::Voice { id, update } => {
                self.voice.update(id, update);
            }
            Reply::AudioSettingsSaveFailed => {
                self.audio_save_failed = true;
            }
            Reply::MembershipLost { origin, cleared } => {
                self.voice.membership_ended(&origin);
                if cleared {
                    let removed = self.servers.iter().position(|s| s.origin == origin);
                    if let Some(index) = removed {
                        self.servers.remove(index);
                        match self.selected {
                            Some(selected) if selected > index => {
                                self.selected = Some(selected - 1);
                            }
                            Some(selected) if selected == index => {
                                self.selected = if self.servers.is_empty() {
                                    None
                                } else {
                                    Some(selected.min(self.servers.len() - 1))
                                };
                            }
                            _ => {}
                        }
                    }
                } else if let Some(server) = self.servers.iter_mut().find(|s| s.origin == origin) {
                    server.signed_out = true;
                }
            }
            _ => {}
        }
        if self.voice.target().is_none() {
            self.call_devices = None;
        }
    }
}

fn device_rows(
    is_input: bool,
    current: &DeviceChoice,
    names: &[String],
    palette: Palette,
    cx: &mut Context<ShellState>,
) -> Vec<gpui::AnyElement> {
    let mut options: Vec<(String, DeviceChoice, bool)> = vec![(
        "System default".to_owned(),
        DeviceChoice::SystemDefault,
        matches!(current, DeviceChoice::SystemDefault),
    )];
    for name in names {
        options.push((
            name.clone(),
            DeviceChoice::Named(name.clone()),
            matches!(current, DeviceChoice::Named(n) if n == name),
        ));
    }
    if let DeviceChoice::Named(missing) = current
        && !names.contains(missing)
    {
        options.push((
            format!("{missing} (not available)"),
            DeviceChoice::Named(missing.clone()),
            true,
        ));
    }
    let mut rows = Vec::new();
    for (label, choice, selected) in options {
        let id = format!("device-{}-{label}", if is_input { "in" } else { "out" });
        rows.push(
            div()
                .id(id)
                .w_full()
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .when(selected, |this| this.bg(col(palette.selection_fill())))
                .text_color(col(palette.text))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    if is_input {
                        this.audio_settings.input = choice.clone();
                        this.stop_device_tests();
                    } else {
                        this.audio_settings.output = choice.clone();
                        this.test_playback = None;
                    }
                    this.apply_audio_settings(cx);
                }))
                .child(label)
                .into_any_element(),
        );
    }
    rows
}

fn participant_row(
    palette: Palette,
    member_id: &str,
    display_name: &str,
    speaking: bool,
    muted: bool,
) -> gpui::AnyElement {
    let initial = display_name
        .chars()
        .next()
        .unwrap_or('#')
        .to_uppercase()
        .collect::<String>();
    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .px_3()
        .py_1()
        .when(speaking, |this| {
            this.child(div().text_sm().text_color(col((34, 150, 84))).child("●"))
        })
        .child(
            div()
                .size(px(20.0))
                .rounded_full()
                .bg(col(avatar_color(member_id)))
                .flex()
                .items_center()
                .justify_center()
                .text_color(col((255, 255, 255)))
                .text_sm()
                .child(initial),
        )
        .child(
            div()
                .when(speaking, |this| this.font_weight(gpui::FontWeight::BOLD))
                .text_color(col(palette.text))
                .child(display_name.to_owned()),
        )
        .when(muted, |this| {
            this.child(
                div()
                    .text_xs()
                    .text_color(col(palette.muted()))
                    .child("muted"),
            )
        })
        .into_any_element()
}

impl Render for ShellState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_composer {
            self.focus_composer = false;
            let archived = self
                .selected
                .and_then(|index| self.servers.get(index))
                .map(|server| server.selected_channel_archived())
                .unwrap_or(true);
            if !archived {
                window.focus(&self.composer.read(cx).focus_handle(cx), cx);
            }
        }
        let palette = self.palette();
        let default = Palette::DEFAULT;
        let wide = window.bounds().size.width >= px(760.0);

        let tile = |state: &Self, index: usize, cx: &mut Context<Self>| {
            let server = &state.servers[index];
            let selected = state.selected == Some(index);
            div()
                .id(format!("gpui-tile-{index}"))
                .size(px(44.0))
                .rounded(px(12.0))
                .bg(col(default.surface))
                .when(selected, |this| {
                    this.border_2().border_color(col(default.accent))
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(col(if selected {
                    default.text
                } else {
                    default.muted()
                }))
                .text_lg()
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.switch_server(index, cx);
                }))
                .child(server.tile_label())
        };

        let pane = {
            let mut column = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .bg(col(palette.surface))
                .text_color(col(palette.text));
            if self.profile_failed {
                column = column.child(div().p_6().child("Your profile could not be read."));
            } else if self.worker_stopped {
                column = column.child(div().p_6().child("The background worker stopped."));
            } else if let Some(index) = self.selected {
                let server = &self.servers[index];
                if server.signed_out {
                    column = column.child(div().p_6().child("Signed out on this server."));
                } else if server.failed {
                    column = column.child(div().p_6().child("Couldn't load this server."));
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
                            .border_b_1()
                            .border_color(col(palette.outline()))
                            .child(div().text_lg().child(format!("# {channel_name}")))
                            .child(div().flex_1())
                            .child(div().text_sm().text_color(col(palette.muted())).child(
                                if archived {
                                    "Archived channel"
                                } else {
                                    "Text channel"
                                },
                            )),
                    );
                    match &server.chat.connection {
                        Conn::Connecting => {
                            column = column.child(
                                div()
                                    .px_4()
                                    .py_1()
                                    .text_sm()
                                    .text_color(col(palette.muted()))
                                    .child("Connecting to text…"),
                            );
                        }
                        Conn::Offline(reason) => {
                            let origin = server.origin.clone();
                            let generation = server.generation;
                            column = column.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
                                    .px_4()
                                    .py_1()
                                    .child(
                                        div().text_sm().text_color(col((219, 105, 105))).child(
                                            "Text disconnected — reconnecting automatically",
                                        ),
                                    )
                                    .child(
                                        div()
                                            .id("reconnect-btn")
                                            .cursor_pointer()
                                            .border_1()
                                            .border_color(col(palette.outline()))
                                            .rounded_md()
                                            .px_2()
                                            .py_1()
                                            .text_sm()
                                            .on_click(cx.listener(move |this, _ev, _w, _cx| {
                                                let _ = this.commands.send(Command::Text(
                                                    origin.clone(),
                                                    generation,
                                                    text::Command::Reconnect,
                                                ));
                                            }))
                                            .child("Reconnect now"),
                                    ),
                            );
                            if !reason.is_empty() {
                                column = column.child(
                                    div()
                                        .px_4()
                                        .pb_1()
                                        .text_sm()
                                        .text_color(col(palette.muted()))
                                        .child(reason.clone()),
                                );
                            }
                        }
                        Conn::Online(_) => {}
                    }
                    if archived {
                        column = column.child(
                            div()
                                .px_4()
                                .py_1()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("Archived — history is read-only."),
                        );
                    } else if matches!(server.chat.connection, Conn::Offline(_))
                        && (conversation.loaded || !conversation.messages.is_empty())
                    {
                        column = column.child(
                            div()
                                .px_4()
                                .py_1()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("Cached history — read-only while disconnected."),
                        );
                    }
                    if let Some(warning) = &server.chat.warning {
                        column = column.child(
                            div()
                                .px_4()
                                .py_1()
                                .text_sm()
                                .text_color(col((219, 105, 105)))
                                .child(warning.clone()),
                        );
                    }
                    if let Some(notice) = &server.chat.notice {
                        column = column.child(
                            div()
                                .px_4()
                                .py_1()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child(notice.clone()),
                        );
                    }

                    // Snapshot rows (owned) so listeners can borrow freely.
                    let visible: Vec<(String, String, String, Option<String>, bool)> = conversation
                        .messages
                        .values()
                        .map(|visible| {
                            (
                                visible.message.author_id.clone(),
                                visible.message.author_name.clone(),
                                visible.message.body.clone(),
                                visible.short_timestamp.clone(),
                                visible.message.author_id == server.self_id,
                            )
                        })
                        .collect();
                    let pending_rows: Vec<(String, String, String, bool)> = server
                        .chat
                        .pending
                        .iter()
                        .filter(|item| item.channel_id == channel_id)
                        .map(|item| {
                            let (text, retryable) = match &item.status {
                                SendStatus::Pending(_) => {
                                    ("Pending — waiting for confirmation".to_owned(), false)
                                }
                                SendStatus::Unconfirmed => {
                                    ("Unconfirmed — not yet confirmed".to_owned(), true)
                                }
                                SendStatus::Failed(message) => {
                                    (format!("Failed — {message}"), true)
                                }
                            };
                            (
                                item.id.clone(),
                                item.body.clone(),
                                text,
                                retryable && !archived,
                            )
                        })
                        .collect();
                    let online = matches!(server.chat.connection, Conn::Online(_));
                    let mut messages_column = div().flex().flex_col().gap_2().px_4().py_3();
                    if conversation.awaiting.is_some() {
                        messages_column = messages_column.child(
                            div()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("Loading history…"),
                        );
                    } else if conversation.has_more {
                        if let Some(oldest) = conversation.oldest {
                            let load_id = channel_id.clone();
                            messages_column = messages_column.child(
                                div()
                                    .id(format!("load-older-{load_id}"))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(col(palette.outline()))
                                    .rounded_md()
                                    .px_3()
                                    .py_1()
                                    .when(!online, |this| this.opacity(0.5))
                                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                                        if let Some(idx) = this.selected {
                                            this.read_page(idx, Some(oldest));
                                            this.reconcile_server(idx);
                                            cx.notify();
                                        }
                                    }))
                                    .child("Load older messages"),
                            );
                        }
                    } else if !conversation.loaded && server.chat.warning.is_some() {
                        let reload_id = channel_id.clone();
                        messages_column = messages_column.child(
                            div()
                                .id(format!("reload-{reload_id}"))
                                .cursor_pointer()
                                .border_1()
                                .border_color(col(palette.outline()))
                                .rounded_md()
                                .px_3()
                                .py_1()
                                .when(!online, |this| this.opacity(0.5))
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    if let Some(idx) = this.selected {
                                        this.read_page(idx, None);
                                        this.reconcile_server(idx);
                                        cx.notify();
                                    }
                                }))
                                .child("Reload history"),
                        );
                    }
                    if conversation.loaded && conversation.messages.is_empty() {
                        messages_column = messages_column.child(
                            div()
                                .text_color(col(palette.muted()))
                                .child("No messages yet."),
                        );
                    }
                    for (author_id, author_name, body, short_ts, is_you) in visible {
                        let initial = author_name
                            .chars()
                            .next()
                            .unwrap_or('#')
                            .to_uppercase()
                            .collect::<String>();
                        messages_column = messages_column.child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_3()
                                .py_1()
                                .child(
                                    div()
                                        .size(px(28.0))
                                        .rounded_full()
                                        .bg(col(avatar_color(&author_id)))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(col((255, 255, 255)))
                                        .child(initial),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap_1()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_row()
                                                .items_center()
                                                .gap_2()
                                                .child(div().child(author_name.clone()))
                                                .when(is_you, |this| {
                                                    this.child(
                                                        div()
                                                            .text_sm()
                                                            .text_color(col(palette.muted()))
                                                            .child("(You)"),
                                                    )
                                                })
                                                .when(short_ts.is_some(), |this| {
                                                    this.child(
                                                        div()
                                                            .text_sm()
                                                            .text_color(col(palette.muted()))
                                                            .child(short_ts.clone().unwrap()),
                                                    )
                                                }),
                                        )
                                        .child(div().child(body)),
                                ),
                        );
                    }
                    for (send_id, body, status_text, retryable) in pending_rows {
                        let mut row = div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .py_1()
                            .child(
                                div().child(
                                    server
                                        .members
                                        .iter()
                                        .find(|m| m.id == server.self_id)
                                        .map(|m| m.display_name.clone())
                                        .unwrap_or_default(),
                                ),
                            )
                            .child(div().child(body))
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(col(palette.muted()))
                                    .child(status_text),
                            );
                        if retryable {
                            let retry_id = send_id.clone();
                            row = row.child(
                                div()
                                    .id(format!("retry-{retry_id}"))
                                    .cursor_pointer()
                                    .border_1()
                                    .border_color(col(palette.outline()))
                                    .rounded_md()
                                    .px_2()
                                    .py_1()
                                    .when(!online, |this| this.opacity(0.5))
                                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                                        if let Some(idx) = this.selected {
                                            this.retry_pending(idx, &retry_id);
                                            cx.notify();
                                        }
                                    }))
                                    .child("Retry message"),
                            );
                        }
                        messages_column = messages_column.child(row);
                    }

                    column = column.child(
                        div()
                            .id(format!(
                                "chat-{}-{channel_id}-{}",
                                server.origin.as_str(),
                                conversation.timeline
                            ))
                            .track_scroll(&server.chat.scroll)
                            .overflow_y_scroll()
                            .flex_1()
                            .child(messages_column),
                    );

                    if !archived {
                        let sendable = online && !self.composer.read(cx).content.trim().is_empty();
                        column = column.child(
                            div()
                                .flex()
                                .flex_row()
                                .gap_2()
                                .px_4()
                                .py_3()
                                .border_t_1()
                                .border_color(col(palette.outline()))
                                .child(div().flex_1().child(self.composer.clone()))
                                .child(
                                    div()
                                        .id("send-btn")
                                        .cursor_pointer()
                                        .rounded_md()
                                        .px_3()
                                        .py_2()
                                        .bg(col(if sendable {
                                            palette.selection_fill()
                                        } else {
                                            palette.surface
                                        }))
                                        .border_1()
                                        .border_color(col(palette.outline()))
                                        .text_color(col(if sendable {
                                            palette.text
                                        } else {
                                            palette.muted()
                                        }))
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            this.submit_composer(cx);
                                        }))
                                        .child("Send"),
                                ),
                        );
                    }
                } else if server.text_channels().next().is_none()
                    && server.archived_channels().next().is_none()
                {
                    column = column.child(div().p_6().child("No active text channels."));
                } else {
                    column = column.child(div().p_6().child("Loading…"));
                }
            } else if self.loaded {
                column = column.child(
                    div()
                        .p_6()
                        .child("No servers yet. Join one from the egui client for now."),
                );
            } else {
                column = column.child(div().p_6().child("Loading…"));
            }
            column
        };

        let pane = if self.show_settings {
            let in_call = self.voice.target().is_some();
            let mut content = div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .max_w(px(560.0))
                .p_6();
            content = content.child(div().text_xl().child("Settings"));
            let tab = |label: &'static str, active: bool, cx: &mut Context<ShellState>| {
                div()
                    .id(format!("settings-tab-{label}"))
                    .cursor_pointer()
                    .border_1()
                    .border_color(col(palette.outline()))
                    .rounded_md()
                    .px_3()
                    .py_1()
                    .when(active, |this| this.bg(col(palette.selection_fill())))
                    .text_color(col(palette.text))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        let audio = label == "Audio";
                        if this.settings_audio_tab != audio {
                            this.settings_audio_tab = audio;
                            this.stop_device_tests();
                        }
                        cx.notify();
                    }))
                    .child(label)
            };
            content = content.child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(tab("Audio", self.settings_audio_tab, cx))
                    .child(tab("Account", !self.settings_audio_tab, cx)),
            );
            if self.settings_audio_tab {
                content = content
                    .child(div().text_lg().child("Audio settings"))
                    .child(div().text_sm().text_color(col(palette.muted())).child(
                    "Device selections apply on the next call. Settings are saved on this device.",
                ));
                if self.audio_load_failed {
                    content = content.child(
                        div()
                            .text_sm()
                            .text_color(col((219, 105, 105)))
                            .child("Saved audio settings could not be read; defaults are in use."),
                    );
                }
                if self.audio_save_failed {
                    content = content.child(
                        div()
                            .text_sm()
                            .text_color(col((219, 105, 105)))
                            .child("Could not save audio settings on this device."),
                    );
                }
                let lists = self.device_lists.clone().unwrap_or(DeviceLists {
                    inputs: Vec::new(),
                    outputs: Vec::new(),
                    default_input: None,
                    default_output: None,
                });
                content = content
                    .child(div().child("Microphone"))
                    .children(device_rows(
                        true,
                        &self.audio_settings.input,
                        &lists.inputs,
                        palette,
                        cx,
                    ))
                    .child(div().child("Playback device"))
                    .children(device_rows(
                        false,
                        &self.audio_settings.output,
                        &lists.outputs,
                        palette,
                        cx,
                    ));
                let noise_on = self.audio_settings.noise_suppression;
                content = content.child(
                    div()
                        .id("noise-toggle")
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .size(px(18.0))
                                .border_1()
                                .border_color(col(palette.outline()))
                                .rounded_md()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(col(palette.accent))
                                .when(noise_on, |this| this.child("✓")),
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.audio_settings.noise_suppression =
                                !this.audio_settings.noise_suppression;
                            this.apply_audio_settings(cx);
                        }))
                        .child(div().child("Noise suppression")),
                ).child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Reduce steady background noise in outgoing microphone audio. Applies immediately."),
                );
                content = content.child(div().h(px(1.0)).w_full().bg(col(palette.outline())));
                content = content.child(div().child("Device tests"));
                if in_call {
                    content = content.child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child("Available outside a call."),
                    );
                }
                let mic_on = self.mic_test.is_some();
                content = content.child(
                    div()
                        .id("mic-test-toggle")
                        .cursor_pointer()
                        .border_1()
                        .border_color(col(palette.outline()))
                        .rounded_md()
                        .px_3()
                        .py_1()
                        .when(in_call, |this| this.opacity(0.5))
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.toggle_mic_test(cx);
                        }))
                        .child(if mic_on {
                            "Stop microphone test"
                        } else {
                            "Test microphone"
                        }),
                );
                if self.mic_level_rx.is_some() {
                    let level = self.mic_level.clamp(0.0, 1.0);
                    content = content.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .relative()
                                    .w(px(240.0))
                                    .h(px(18.0))
                                    .border_1()
                                    .border_color(col(palette.outline()))
                                    .rounded_md()
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .absolute()
                                            .h_full()
                                            .w(px(240.0 * level))
                                            .bg(col(palette.accent)),
                                    ),
                            )
                            .child(div().text_sm().child(format!("{:.0}%", level * 100.0))),
                    );
                }
                if let Some(error) = &self.mic_error {
                    content = content.child(
                        div()
                            .text_sm()
                            .text_color(col((219, 105, 105)))
                            .child(error.clone()),
                    );
                }
                if !in_call {
                    if let Some(test_state) = self.mic_test.as_ref().map(|t| t.sample_state()) {
                        let recording = test_state == SampleState::Recording;
                        let playing = self.test_playback.is_some();
                        content = content.child(
                            div()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("Compare the same 3-second sample. It stays on this device and is discarded when the test closes."),
                        );
                        content = content.child(
                            div()
                                .id("record-sample-btn")
                                .cursor_pointer()
                                .border_1()
                                .border_color(col(palette.outline()))
                                .rounded_md()
                                .px_3()
                                .py_1()
                                .when(playing || recording, |this| this.opacity(0.5))
                                .on_click(cx.listener(|this, _ev, _w, cx| {
                                    if this.test_playback.is_none()
                                        && this.mic_test.as_ref().is_some_and(|t| {
                                            t.sample_state() != SampleState::Recording
                                        })
                                    {
                                        if let Some(test) = &this.mic_test {
                                            test.record();
                                        }
                                        cx.notify();
                                    }
                                }))
                                .child("Record sample"),
                        );
                        if recording {
                            content = content.child(div().child("Recording…"));
                        } else if test_state == SampleState::Ready {
                            content = content.child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .gap_2()
                                    .child(
                                        div()
                                            .id("play-raw-btn")
                                            .cursor_pointer()
                                            .border_1()
                                            .border_color(col(palette.outline()))
                                            .rounded_md()
                                            .px_3()
                                            .py_1()
                                            .when(playing, |this| this.opacity(0.5))
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                if this.test_playback.is_some() {
                                                    return;
                                                }
                                                this.playback_error = None;
                                                let result = this.mic_test.as_ref().map(|test| {
                                                    test.play_sample(
                                                        &this.audio_settings.output,
                                                        false,
                                                    )
                                                });
                                                match result {
                                                    Some(Ok(handle)) => {
                                                        this.test_playback = Some(handle)
                                                    }
                                                    Some(Err(error)) => {
                                                        this.playback_error = Some(error)
                                                    }
                                                    None => {}
                                                }
                                                cx.notify();
                                            }))
                                            .child("Play without suppression"),
                                    )
                                    .child(
                                        div()
                                            .id("play-suppressed-btn")
                                            .cursor_pointer()
                                            .border_1()
                                            .border_color(col(palette.outline()))
                                            .rounded_md()
                                            .px_3()
                                            .py_1()
                                            .when(playing, |this| this.opacity(0.5))
                                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                                if this.test_playback.is_some() {
                                                    return;
                                                }
                                                this.playback_error = None;
                                                let result = this.mic_test.as_ref().map(|test| {
                                                    test.play_sample(
                                                        &this.audio_settings.output,
                                                        true,
                                                    )
                                                });
                                                match result {
                                                    Some(Ok(handle)) => {
                                                        this.test_playback = Some(handle)
                                                    }
                                                    Some(Err(error)) => {
                                                        this.playback_error = Some(error)
                                                    }
                                                    None => {}
                                                }
                                                cx.notify();
                                            }))
                                            .child("Play with suppression"),
                                    ),
                            );
                        }
                    }
                    let playing = self.test_playback.is_some();
                    let recording = self
                        .mic_test
                        .as_ref()
                        .is_some_and(|t| t.sample_state() == SampleState::Recording);
                    content = content.child(
                        div()
                            .id("test-speakers-btn")
                            .cursor_pointer()
                            .border_1()
                            .border_color(col(palette.outline()))
                            .rounded_md()
                            .px_3()
                            .py_1()
                            .when(playing || recording, |this| this.opacity(0.5))
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                let recording = this
                                    .mic_test
                                    .as_ref()
                                    .is_some_and(|t| t.sample_state() == SampleState::Recording);
                                if this.test_playback.is_none() && !recording {
                                    this.playback_error = None;
                                    match audio::play_tone(&this.audio_settings.output) {
                                        Ok(handle) => this.test_playback = Some(handle),
                                        Err(error) => this.playback_error = Some(error),
                                    }
                                    cx.notify();
                                }
                            }))
                            .child("Test speakers"),
                    );
                    if playing {
                        content = content.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(div().child("Playing local audio…"))
                                .child(
                                    div()
                                        .id("stop-playback-btn")
                                        .cursor_pointer()
                                        .border_1()
                                        .border_color(col(palette.outline()))
                                        .rounded_md()
                                        .px_3()
                                        .py_1()
                                        .on_click(cx.listener(|this, _ev, _w, cx| {
                                            this.test_playback = None;
                                            cx.notify();
                                        }))
                                        .child("Stop playback"),
                                ),
                        );
                    }
                    if let Some(error) = &self.playback_error {
                        content = content.child(
                            div()
                                .text_sm()
                                .text_color(col((219, 105, 105)))
                                .child(error.clone()),
                        );
                    }
                }
                if in_call {
                    content = content
                        .child(div().h(px(1.0)).w_full().bg(col(palette.outline())))
                        .child(div().child("In use now"));
                    if let Some((input, output)) = &self.call_devices {
                        content = content
                            .child(format!("Microphone: {input}"))
                            .child(format!("Playback: {output}"));
                    }
                }
            } else {
                content = content.child(
                    div()
                        .text_color(col(palette.muted()))
                        .child("Account settings arrive in migration ticket 04."),
                );
            }
            content = content.child(
                div()
                    .id("settings-close")
                    .cursor_pointer()
                    .border_1()
                    .border_color(col(palette.outline()))
                    .rounded_md()
                    .px_3()
                    .py_1()
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.toggle_settings(cx);
                    }))
                    .child("Close"),
            );
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .bg(col(palette.surface))
                .text_color(col(palette.text))
                .child(
                    div()
                        .id("settings-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(div().flex().flex_col().items_center().child(content)),
                )
        } else {
            pane
        };

        let presence_rows: Vec<(String, Option<Vec<(String, String, bool, bool)>>)> =
            match self.selected.and_then(|index| self.servers.get(index)) {
                Some(server) => server
                    .voice_channels()
                    .map(|c| {
                        let entry = server.chat.voice_presence.as_ref().map(|map| {
                            map.get(&c.id)
                                .map(|parts| {
                                    parts
                                        .iter()
                                        .map(|p| {
                                            (
                                                p.member_id.clone(),
                                                p.display_name.clone(),
                                                p.speaking,
                                                p.muted,
                                            )
                                        })
                                        .collect()
                                })
                                .unwrap_or_default()
                        });
                        (c.id.clone(), entry)
                    })
                    .collect(),
                None => Vec::new(),
            };
        let presence_known = self
            .selected
            .and_then(|index| self.servers.get(index))
            .is_some_and(|server| server.chat.voice_presence.is_some());
        let active_voice_in_selected: Option<String> = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| {
                self.voice
                    .active()
                    .filter(|call| call.origin == server.origin)
                    .map(|call| call.channel.id.clone())
            });

        let body = if wide {
            let mut rail_children = vec![
                div()
                    .text_xl()
                    .text_color(col(default.accent))
                    .child("V")
                    .into_any_element(),
            ];
            for index in 0..self.servers.len() {
                rail_children.push(tile(self, index, cx).into_any_element());
            }
            rail_children.push(div().flex_1().into_any_element());
            rail_children.push(
                div()
                    .id("settings-open-rail")
                    .size(px(44.0))
                    .rounded(px(12.0))
                    .when(self.show_settings, |this| {
                        this.bg(col(default.selection_fill()))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(col(default.muted()))
                    .text_lg()
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.toggle_settings(cx);
                    }))
                    .child("\u{2699}")
                    .into_any_element(),
            );
            let rail = div()
                .w(px(64.0))
                .h_full()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .pt_4()
                .bg(col(default.window_fill()))
                .border_r_1()
                .border_color(col(default.outline()))
                .children(rail_children);

            let (text_rows, archived_rows, voice_rows): (
                Vec<(String, String)>,
                Vec<(String, String)>,
                Vec<(String, String)>,
            ) = match self.selected.and_then(|index| self.servers.get(index)) {
                Some(server) => (
                    server
                        .text_channels()
                        .map(|c| (c.id.clone(), c.name.clone()))
                        .collect(),
                    server
                        .archived_channels()
                        .map(|c| (c.id.clone(), c.name.clone()))
                        .collect(),
                    server
                        .voice_channels()
                        .map(|c| (c.id.clone(), c.name.clone()))
                        .collect(),
                ),
                None => (Vec::new(), Vec::new(), Vec::new()),
            };
            let selected_id_now = self
                .selected
                .and_then(|index| self.servers.get(index))
                .and_then(|server| server.chat.conversation.as_ref())
                .map(|c| c.channel_id.clone());

            let mut sidebar = div()
                .w(px(230.0))
                .h_full()
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .bg(col(palette.window_fill()))
                .border_r_1()
                .border_color(col(palette.outline()))
                .child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("TEXT CHANNELS"),
                );
            for (id, name) in &text_rows {
                let row_id = id.clone();
                let is_selected = selected_id_now.as_deref() == Some(id.as_str());
                sidebar = sidebar.child(
                    div()
                        .id(format!("channel-{row_id}"))
                        .w_full()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .when(is_selected, |this| this.bg(col(palette.selection_fill())))
                        .text_color(col(palette.text))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.select_channel(row_id.clone(), cx);
                        }))
                        .child(format!("# {name}")),
                );
            }
            if !archived_rows.is_empty() {
                sidebar = sidebar.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("ARCHIVED CHANNELS"),
                );
                for (id, name) in &archived_rows {
                    let row_id = id.clone();
                    let is_selected = selected_id_now.as_deref() == Some(id.as_str());
                    sidebar = sidebar.child(
                        div()
                            .id(format!("archived-channel-{row_id}"))
                            .w_full()
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .when(is_selected, |this| this.bg(col(palette.selection_fill())))
                            .text_color(col(palette.muted()))
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.select_channel(row_id.clone(), cx);
                            }))
                            .child(format!("# {name}")),
                    );
                }
            }
            sidebar = sidebar.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("VOICE CHANNELS"),
            );
            if voice_rows.is_empty() {
                sidebar = sidebar.child(
                    div()
                        .px_3()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("None"),
                );
            }
            if !presence_known && self.selected.is_some() {
                sidebar = sidebar.child(
                    div()
                        .px_3()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Presence unavailable"),
                );
            }
            let selected_index = self.selected.unwrap_or(0);
            for (id, name) in &voice_rows {
                let row_id = id.clone();
                let row_name = name.clone();
                let in_call = active_voice_in_selected.as_deref() == Some(id.as_str());
                sidebar = sidebar.child(
                    div()
                        .id(format!("voice-channel-{row_id}"))
                        .w_full()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_color(col(palette.text))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.join_voice(
                                selected_index,
                                VoiceChannel {
                                    id: row_id.clone(),
                                    name: row_name.clone(),
                                },
                                cx,
                            );
                        }))
                        .child(div().child(name.clone()))
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child(if in_call { "In call" } else { "Join" }),
                        ),
                );
                if let Some((_, Some(parts))) = presence_rows.iter().find(|(pid, _)| pid == id) {
                    if parts.is_empty() {
                        sidebar = sidebar.child(
                            div()
                                .px_3()
                                .py_1()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("Empty"),
                        );
                    }
                    for (member_id, display_name, speaking, muted) in parts {
                        let initial = display_name
                            .chars()
                            .next()
                            .unwrap_or('#')
                            .to_uppercase()
                            .collect::<String>();
                        sidebar = sidebar.child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .px_3()
                                .py_1()
                                .when(*speaking, |this| {
                                    this.child(
                                        div().text_sm().text_color(col((34, 150, 84))).child("●"),
                                    )
                                })
                                .child(
                                    div()
                                        .size(px(20.0))
                                        .rounded_full()
                                        .bg(col(avatar_color(member_id)))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(col((255, 255, 255)))
                                        .text_sm()
                                        .child(initial),
                                )
                                .child(
                                    div()
                                        .when(*speaking, |this| {
                                            this.font_weight(gpui::FontWeight::BOLD)
                                        })
                                        .text_color(col(palette.text))
                                        .child(display_name.clone()),
                                )
                                .when(*muted, |this| {
                                    this.child(
                                        div()
                                            .text_xs()
                                            .text_color(col(palette.muted()))
                                            .child("muted"),
                                    )
                                }),
                        );
                    }
                }
            }

            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h_0()
                .child(rail)
                .child(sidebar)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .h_full()
                        .min_h_0()
                        .child(pane),
                )
        } else {
            let mut top = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .bg(col(default.window_fill()))
                .border_b_1()
                .border_color(col(default.outline()))
                .child(div().text_lg().text_color(col(default.accent)).child("V"));
            for index in 0..self.servers.len() {
                top = top.child(tile(self, index, cx));
            }
            top = top.child(div().flex_1()).child(
                div()
                    .id("settings-open-narrow")
                    .cursor_pointer()
                    .border_1()
                    .border_color(col(default.outline()))
                    .rounded_md()
                    .px_3()
                    .py_1()
                    .when(self.show_settings, |this| {
                        this.bg(col(default.selection_fill()))
                    })
                    .text_color(col(default.text))
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.toggle_settings(cx);
                    }))
                    .child("Settings"),
            );
            let chip_rows: Vec<(String, String)> =
                match self.selected.and_then(|index| self.servers.get(index)) {
                    Some(server) => server
                        .text_channels()
                        .chain(server.archived_channels())
                        .map(|c| (c.id.clone(), c.name.clone()))
                        .collect(),
                    None => Vec::new(),
                };
            let selected_id_now = self
                .selected
                .and_then(|index| self.servers.get(index))
                .and_then(|server| server.chat.conversation.as_ref())
                .map(|c| c.channel_id.clone());
            let mut chips = div()
                .flex()
                .flex_row()
                .gap_2()
                .px_3()
                .py_2()
                .bg(col(palette.window_fill()))
                .border_b_1()
                .border_color(col(palette.outline()));
            for (id, name) in &chip_rows {
                let row_id = id.clone();
                let is_selected = selected_id_now.as_deref() == Some(id.as_str());
                chips = chips.child(
                    div()
                        .id(format!("chip-{row_id}"))
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .when(is_selected, |this| this.bg(col(palette.selection_fill())))
                        .text_color(col(palette.text))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.select_channel(row_id.clone(), cx);
                        }))
                        .child(format!("# {name}")),
                );
            }
            let mut voice_section = div()
                .flex()
                .flex_col()
                .gap_1()
                .px_3()
                .py_2()
                .bg(col(palette.window_fill()))
                .border_b_1()
                .border_color(col(palette.outline()))
                .child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("VOICE CHANNELS"),
                );
            let narrow_voice_rows: Vec<(String, String)> =
                match self.selected.and_then(|index| self.servers.get(index)) {
                    Some(server) => server
                        .voice_channels()
                        .map(|c| (c.id.clone(), c.name.clone()))
                        .collect(),
                    None => Vec::new(),
                };
            if narrow_voice_rows.is_empty() {
                voice_section = voice_section.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("None"),
                );
            } else {
                let mut voice_chips = div().flex().flex_row().flex_wrap().gap_2();
                let selected_index = self.selected.unwrap_or(0);
                for (id, name) in &narrow_voice_rows {
                    let row_id = id.clone();
                    let row_name = name.clone();
                    let in_call = active_voice_in_selected.as_deref() == Some(id.as_str());
                    voice_chips = voice_chips.child(
                        div()
                            .id(format!("voice-chip-{row_id}"))
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .cursor_pointer()
                            .when(in_call, |this| this.bg(col(palette.selection_fill())))
                            .border_1()
                            .border_color(col(palette.outline()))
                            .text_color(col(palette.text))
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.join_voice(
                                    selected_index,
                                    VoiceChannel {
                                        id: row_id.clone(),
                                        name: row_name.clone(),
                                    },
                                    cx,
                                );
                            }))
                            .child(if in_call {
                                format!("{name} · In call")
                            } else {
                                name.clone()
                            }),
                    );
                }
                voice_section = voice_section.child(voice_chips);
            }
            if !presence_known && self.selected.is_some() {
                voice_section = voice_section.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Presence unavailable"),
                );
            }
            for (_pid, entry) in &presence_rows {
                if let Some(parts) = entry {
                    for (member_id, display_name, speaking, muted) in parts {
                        voice_section = voice_section.child(participant_row(
                            palette,
                            member_id,
                            display_name,
                            *speaking,
                            *muted,
                        ));
                    }
                }
            }
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(top)
                .child(chips)
                .child(voice_section)
                .child(div().flex().flex_col().flex_1().min_h_0().child(pane))
        };

        let voice_bar = {
            let call_palette = self
                .voice
                .active()
                .map(|call| {
                    self.servers
                        .iter()
                        .find(|s| s.origin == call.origin)
                        .map(|s| resolve_palette(s.theme.as_ref()))
                        .unwrap_or(Palette::DEFAULT)
                })
                .unwrap_or(palette);
            let mut bar = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .bg(col(call_palette.call_fill()))
                .border_t_1()
                .border_color(col(call_palette.outline()))
                .text_color(col(call_palette.text));
            if let Some(call) = self.voice.active() {
                let other_server = self
                    .selected
                    .and_then(|index| self.servers.get(index))
                    .is_some_and(|s| s.origin != call.origin);
                let address = call.origin.as_str().trim_end_matches('/');
                let mic_line = format!(
                    "{address} · Microphone {}",
                    if call.muted { "muted" } else { "unmuted" }
                );
                let mut info = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .text_color(col((34, 150, 84)))
                                    .child(if call.connected {
                                        "VOICE CONNECTED"
                                    } else {
                                        "JOINING VOICE…"
                                    }),
                            )
                            .child(
                                div()
                                    .font_weight(gpui::FontWeight::BOLD)
                                    .child(format!("{} / {}", call.server_name, call.channel.name)),
                            ),
                    )
                    .child(div().text_sm().text_color(col(call_palette.muted())).child(
                        if other_server {
                            format!("{mic_line} · Other server")
                        } else {
                            mic_line
                        },
                    ));
                if !wide {
                    info = info.flex_shrink_0();
                }
                bar = bar
                    .child(info)
                    .child(
                        div()
                            .id("voice-mute-btn")
                            .cursor_pointer()
                            .border_1()
                            .border_color(col(call_palette.outline()))
                            .rounded_md()
                            .px_3()
                            .py_1()
                            .when(!call.connected, |this| this.opacity(0.5))
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.toggle_mute_voice(cx);
                            }))
                            .child(if call.muted {
                                "Unmute microphone"
                            } else {
                                "Mute microphone"
                            }),
                    )
                    .child(
                        div()
                            .id("voice-leave-btn")
                            .cursor_pointer()
                            .rounded_md()
                            .px_3()
                            .py_1()
                            .bg(col(mix((219, 105, 105), (0, 0, 0), 0.5)))
                            .text_color(col((255, 255, 255)))
                            .on_click(cx.listener(|this, _ev, _w, cx| {
                                this.leave_voice(cx);
                            }))
                            .child("Leave voice"),
                    );
            } else if let Some((origin, end)) = self.voice.notice() {
                match end {
                    voice::End::Unavailable(message) | voice::End::Server(message) => {
                        let title = if matches!(end, voice::End::Unavailable(_)) {
                            "Voice unavailable"
                        } else {
                            "Voice session ended"
                        };
                        bar = bar
                            .child(div().font_weight(gpui::FontWeight::BOLD).child(title))
                            .child(
                                div()
                                    .text_sm()
                                    .child(origin.as_str().trim_end_matches('/').to_owned()),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(col((219, 105, 105)))
                                    .child(message.clone()),
                            );
                    }
                    _ => {
                        bar = bar.child(
                            div()
                                .text_sm()
                                .text_color(col(call_palette.muted()))
                                .child("Not in a voice channel"),
                        );
                    }
                }
            } else {
                bar = bar.child(
                    div()
                        .text_sm()
                        .text_color(col(call_palette.muted()))
                        .child("Not in a voice channel"),
                );
            }
            bar
        };

        div()
            .font_family("Helvetica")
            .size_full()
            .flex()
            .flex_col()
            .bg(col(palette.background))
            .text_color(col(palette.text))
            .child(body)
            .child(voice_bar)
    }
}

pub fn run(profile: Profile) -> Result<(), String> {
    let (audio_settings, audio_load_failed) = match profile.load_audio_settings() {
        Ok(settings) => (settings, false),
        Err(_) => (AudioSettings::default(), true),
    };
    let worker = Worker::start(
        profile,
        audio_settings.clone(),
        eframe::egui::Context::default(),
    )
    .map_err(|error| error.to_string())?;
    let commands = worker.commands;
    let _ = commands.send(Command::OpenProfile);
    let replies = worker.replies;

    application().run(move |cx: &mut App| {
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        let bounds = Bounds::centered(None, size(px(1100.0), px(750.0)), cx);
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Voice".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |_window, cx| {
                cx.new(|cx| {
                    let state = ShellState::new(
                        commands.clone(),
                        audio_settings.clone(),
                        audio_load_failed,
                        cx,
                    );
                    // Event-driven bridge: a std thread forwards the
                    // worker's blocking mpsc replies into a futures
                    // channel the GPUI task awaits (no polling).
                    let (forward_tx, mut forward_rx) = futures_channel::mpsc::unbounded::<Reply>();
                    let _ = std::thread::Builder::new()
                        .name("gpui-reply-bridge".into())
                        .spawn(move || {
                            loop {
                                match replies.recv() {
                                    Ok(reply) => {
                                        if forward_tx.unbounded_send(reply).is_err() {
                                            break;
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                        });
                    cx.spawn(async move |this, cx| {
                        let _commands = commands;
                        while let Some(first) = forward_rx.next().await {
                            let mut batch = vec![first];
                            while batch.len() < 128 {
                                match forward_rx.try_recv() {
                                    Ok(reply) => batch.push(reply),
                                    Err(_) => break,
                                }
                            }
                            if this
                                .update(
                                    cx,
                                    |view: &mut ShellState, cx: &mut Context<ShellState>| {
                                        for reply in batch {
                                            view.apply(reply, cx);
                                        }
                                        cx.notify();
                                    },
                                )
                                .is_err()
                            {
                                return;
                            }
                        }
                        let _ = this.update(cx, |view, cx| {
                            view.worker_stopped = true;
                            cx.notify();
                        });
                    })
                    .detach();
                    cx.spawn(async move |this, cx| {
                        loop {
                            cx.background_executor()
                                .timer(Duration::from_millis(100))
                                .await;
                            if this
                                .update(
                                    cx,
                                    |view: &mut ShellState, cx: &mut Context<ShellState>| {
                                        if view.periodic_tick() {
                                            cx.notify();
                                        }
                                    },
                                )
                                .is_err()
                            {
                                break;
                            }
                        }
                    })
                    .detach();
                    state
                })
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme(accent: &str, background: &str, surface: &str, text: &str) -> ServerTheme {
        ServerTheme {
            accent: accent.to_owned(),
            background: background.to_owned(),
            surface: surface.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn hex_parsing() {
        assert_eq!(parse_hex_color("#FF8800"), Some((255, 136, 0)));
        assert_eq!(parse_hex_color("#ff8800"), Some((255, 136, 0)));
        assert_eq!(parse_hex_color("ff8800"), None);
        assert_eq!(parse_hex_color("#ff880"), None);
        assert_eq!(parse_hex_color("#gggggg"), None);
        assert_eq!(parse_hex_color(""), None);
        assert_eq!(parse_hex_color("#ééé"), None);
        assert_eq!(parse_hex_color("#aééa"), None);
    }

    #[test]
    fn contrast_known_values() {
        assert!((contrast_ratio((0, 0, 0), (255, 255, 255)) - 21.0).abs() < 0.01);
        assert!((contrast_ratio((255, 255, 255), (255, 255, 255)) - 1.0).abs() < 0.01);
        let grey = (0x76, 0x76, 0x76);
        assert!((contrast_ratio(grey, (255, 255, 255)) - 4.54).abs() < 0.02);
    }

    #[test]
    fn valid_theme_maps_to_palette() {
        let palette = resolve_palette(Some(&theme("#FF8800", "#101010", "#202020", "#EEEEEE")));
        assert_eq!(palette.accent, (255, 136, 0));
        assert_eq!(palette.background, (16, 16, 16));
        assert_eq!(palette.surface, (32, 32, 32));
        assert_eq!(palette.text, (238, 238, 238));
        assert_eq!(resolve_palette(None), Palette::DEFAULT);
    }

    #[test]
    fn low_contrast_theme_is_discarded_wholesale() {
        assert_eq!(
            resolve_palette(Some(&theme("#FF8800", "#888888", "#202020", "#777777"))),
            Palette::DEFAULT
        );
        assert_eq!(
            resolve_palette(Some(&theme("#FF8800", "#101010", "#DDDDDD", "#EEEEEE"))),
            Palette::DEFAULT
        );
        assert_eq!(
            resolve_palette(Some(&theme("orange", "#101010", "#202020", "#EEEEEE"))),
            Palette::DEFAULT
        );
    }

    #[test]
    fn contrast_boundary_at_three_to_one() {
        let above = resolve_palette(Some(&theme("#0000FF", "#FFFFFF", "#FFFFFF", "#949494")));
        assert_eq!(above.text, (0x94, 0x94, 0x94));
        let below = resolve_palette(Some(&theme("#0000FF", "#FFFFFF", "#FFFFFF", "#969696")));
        assert_eq!(below, Palette::DEFAULT);
    }

    #[test]
    fn selection_fill_guards_text_contrast() {
        let palette = Palette {
            accent: (238, 238, 238),
            background: (16, 16, 16),
            surface: (180, 180, 180),
            text: (238, 238, 238),
        };
        assert_eq!(palette.selection_fill(), palette.surface);
        let default = Palette::DEFAULT;
        assert!(contrast_ratio(default.text, default.selection_fill()) >= 4.5);
        assert!(contrast_ratio(default.accent, default.surface) >= 3.0);
    }

    fn key_event(key: &str, key_char: Option<&str>, control: bool, shift: bool) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers: gpui::Modifiers {
                    control,
                    shift,
                    ..Default::default()
                },
                key: key.into(),
                key_char: key_char.map(Into::into),
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[gpui::test]
    fn typing_inserts_key_characters(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInput::new(cx));
        input.update(cx, |input, cx| {
            input.handle_key(&key_event("a", Some("a"), false, false), cx);
            input.handle_key(&key_event("space", Some(" "), false, false), cx);
            input.handle_key(&key_event("a", Some("A"), false, true), cx);
            assert_eq!(input.content, "a A");
        });
    }

    #[gpui::test]
    fn backspace_selection_and_undo(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInput::new(cx));
        input.update(cx, |input, cx| {
            input.set_content("hello".into(), String::new(), cx);
            input.handle_key(&key_event("backspace", None, false, false), cx);
            assert_eq!(input.content, "hell");
            input.handle_key(&key_event("a", None, true, false), cx);
            input.handle_key(&key_event("x", Some("x"), false, false), cx);
            assert_eq!(input.content, "x");
            input.handle_key(&key_event("z", None, true, false), cx);
            assert_eq!(input.content, "hell");
        });
    }

    #[test]
    fn derived_shades_stay_between_endpoints() {
        let palette = Palette::DEFAULT;
        assert_eq!(mix((0, 0, 0), (255, 255, 255), 0.0), (0, 0, 0));
        assert_eq!(mix((0, 0, 0), (255, 255, 255), 1.0), (255, 255, 255));
        assert_eq!(mix((0, 0, 0), (100, 200, 50), 0.5), (50, 100, 25));
        let luminance = relative_luminance;
        assert!(luminance(palette.extreme_bg()) < luminance(palette.background));
        assert!(luminance(palette.background) < luminance(palette.window_fill()));
        assert!(luminance(palette.window_fill()) < luminance(palette.surface));
        assert!(luminance(palette.surface) < luminance(palette.hover_fill()));
        assert!(
            (contrast_ratio(palette.text, palette.background)
                - contrast_ratio(palette.background, palette.text))
            .abs()
                < 0.001
        );
        assert!(contrast_ratio(palette.text, palette.background) > 7.0);
    }
}
