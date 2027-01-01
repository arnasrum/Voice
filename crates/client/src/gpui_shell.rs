//! Desktop client UI built on GPUI: server rail, channel sidebar, chat
//! and direct voice/settings surfaces, palette theming, and the
//! worker-reply bridge.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};

use futures_util::StreamExt as _;
use gpui::prelude::*;
use gpui::{
    App, Bounds, ClipboardItem, Context, Div, Entity, ExternalPaths, FileDropEvent, FocusHandle,
    Focusable, Hsla, Image, ImageFormat, InteractiveText, KeyDownEvent, KeyUpEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, ObjectFit, PathPromptOptions, Pixels, Point, QuitMode,
    RenderImage, ScrollAnchor, ScrollEvent, ScrollHandle, StyledImage, Task, TitlebarOptions,
    UnderlineStyle, Window, WindowAppearance, WindowBounds, WindowOptions, anchored, canvas,
    deferred, div, img, point, px, quad, rgb, size,
};
use gpui_platform::application;
use time::{Date, OffsetDateTime, UtcOffset};
use tokio::sync::mpsc::UnboundedSender;
use unicode_normalization::UnicodeNormalization;
use uuid::Uuid;
use voice_protocol::{
    Attachment, AttachmentDraft, AttachmentKind, AttachmentSettings, Channel, ChannelKind,
    ChannelSummary, CompatibilityAction, CreatedInvite, DirectConversation, DirectMessage, Emote,
    Home, JoinRequest, LinkPreview, Membership, MessageSearchHit, ReplyPreview,
    ResetPasswordRequest, ServerTheme, ServerVersion, SignInRequest, TextEvent, TextMessage,
    TextRequest, UpgradeRequest, VoiceParticipant,
};

use crate::{
    api::{ApiError, AttachmentError, ChannelError, ORIGIN_ERROR, Origin, UploadTarget},
    audio::{
        self, AudioSettings, DeviceChoice, DeviceLists, LocalPlayback, MicTest,
        NoiseSuppressionModel, SampleState,
    },
    call::{Microphone, VoiceBar, VoiceChannel},
    media,
    notifications::{
        BadgeState, ConversationTarget as NotificationTarget, FocusRequest, IncomingNotification,
        NotificationContext, NotificationLevel, NotificationManager, NotificationPermission,
        UnreadCounts, apply_badge_state, focus_request_from_response,
    },
    profile::{Profile, ProfileError, save_default_theme_in, save_notification_preferences_in},
    text, update, video, voice,
    worker::{
        AdminAction, AdminData, AppearanceAction, AppearanceKind, AppearanceResult, Command,
        JoinFailure, ReadyServer, Reply, ResetPasswordFailure, SignInFailure, Worker,
    },
};

mod camera_viewer;
mod composer;
mod conversation_view;
mod conversation_visit;
mod emotes;
mod markdown;
mod media_viewer;
mod message_actions;
mod message_updates;
mod pending_send;
mod profile;
mod quick_switcher;
mod screen_viewer;
mod server_layout;
mod settings;
mod text_input;
mod ui;
mod voice_bar;

use ui::FocusRing as _;

use composer::{
    DRAFT_SAVE_DEBOUNCE, DraftTarget, InlineEmoteOption, InlineTrigger, InlineTriggerKind,
    detect_inline_trigger, inline_emote_options, load_drafts, mention_options, parse_draft_key,
    save_drafts,
};
use conversation_visit::{ConversationVisit, VisitTarget};
use emotes::{
    emote_picker_element, filter_builtin_emoji, filter_custom_emotes, valid_emote_asset_url,
    valid_emote_name,
};
use markdown::{MessageTextContext, message_body_element};
use media_viewer::{ImageModal, download_error_element};
use message_actions::{MessageDelete, MessageEdit, MessageMenu, MessageThread};
use pending_send::PendingSend;
use profile::ProfilePopup;
use quick_switcher::{PendingSearchJump, QuickSearchState, QuickSwitcher, SearchJumpTarget};
use server_layout::ServerLayout;
use text_input::{Dismiss, EditLast, Edited, PasteFiles, PasteImage, Submit, TextInput};

#[derive(Clone, Copy, PartialEq, Eq)]
enum JoinMode {
    Join,
    SignIn,
    ResetPassword,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JoinField {
    Origin,
    Invite,
    DisplayName,
    Username,
    ResetToken,
    Password,
    Submit,
}

impl JoinMode {
    fn fields(self) -> &'static [JoinField] {
        use JoinField::*;
        match self {
            Self::Join => &[Origin, Invite, DisplayName, Username, Password, Submit],
            Self::SignIn => &[Origin, Username, Password, Submit],
            Self::ResetPassword => &[Origin, ResetToken, Username, Password, Submit],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum UpgradeField {
    Username,
    Password,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SettingsSection {
    Account,
    Audio,
    Notifications,
    Shortcuts,
    Server,
}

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

const DARK_INK: Rgb = (11, 13, 18);
const LIGHT_INK: Rgb = (248, 250, 255);

fn minimum_contrast(foreground: Rgb, backgrounds: &[Rgb]) -> f32 {
    backgrounds
        .iter()
        .map(|background| contrast_ratio(foreground, *background))
        .fold(f32::INFINITY, f32::min)
}

/// Move `foreground` toward black or white until it reaches `minimum`
/// contrast against every background, preserving the hue as far as possible.
fn ensure_contrast_on(foreground: Rgb, backgrounds: &[Rgb], minimum: f32) -> Rgb {
    if minimum_contrast(foreground, backgrounds) >= minimum {
        return foreground;
    }
    let mut best = foreground;
    let mut best_score = minimum_contrast(foreground, backgrounds);
    for step in 1..=20 {
        for target in [(0, 0, 0), (255, 255, 255)] {
            let candidate = mix(foreground, target, step as f32 / 20.0);
            let score = minimum_contrast(candidate, backgrounds);
            if score >= minimum {
                return candidate;
            }
            if score > best_score {
                best = candidate;
                best_score = score;
            }
        }
    }
    best
}

fn ink_on(background: Rgb) -> Rgb {
    if contrast_ratio(DARK_INK, background) >= contrast_ratio(LIGHT_INK, background) {
        DARK_INK
    } else {
        LIGHT_INK
    }
}

fn code_font_family() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(target_os = "windows") {
        "Consolas"
    } else {
        "DejaVu Sans Mono"
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum DefaultTheme {
    #[default]
    System,
    Light,
    Dark,
}

impl DefaultTheme {
    fn resolved_palette(self, system_palette: Palette) -> Palette {
        match self {
            Self::System => system_palette,
            Self::Light => Palette::LIGHT,
            Self::Dark => Palette::DARK,
        }
    }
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

impl Palette {
    const DARK: Self = Self {
        accent: (150, 160, 255),
        background: (12, 14, 19),
        surface: (22, 26, 35),
        text: (236, 240, 248),
    };

    const LIGHT: Self = Self {
        accent: (79, 93, 230),
        background: (246, 248, 252),
        surface: (255, 255, 255),
        text: (22, 26, 38),
    };

    const DEFAULT: Self = Self::DARK;

    fn window_fill(&self) -> Rgb {
        mix(self.background, self.surface, 0.5)
    }

    fn outline(&self) -> Rgb {
        ensure_contrast_on(
            mix(self.text, self.background, 0.7),
            &self.chrome_backgrounds(),
            3.0,
        )
    }

    fn selection_fill(&self) -> Rgb {
        let fill = mix(self.accent, self.surface, 0.55);
        if contrast_ratio(self.text, fill) < 4.5 {
            self.surface
        } else {
            fill
        }
    }

    fn call_fill(&self) -> Rgb {
        mix(self.surface, self.accent, 0.12)
    }

    fn muted(&self) -> Rgb {
        ensure_contrast_on(
            mix(self.text, self.background, 0.42),
            &self.chrome_backgrounds(),
            4.5,
        )
    }

    fn is_light(&self) -> bool {
        relative_luminance(self.background) > 0.45
    }

    fn canvas(&self) -> Rgb {
        self.background
    }

    fn chrome_backgrounds(&self) -> [Rgb; 8] {
        [
            self.canvas(),
            self.window_fill(),
            self.surface,
            self.raised(),
            self.input_bg(),
            self.hover(),
            self.row_hover(),
            self.call_fill(),
        ]
    }

    fn raised(&self) -> Rgb {
        if self.is_light() {
            self.surface
        } else {
            mix(self.surface, self.text, 0.055)
        }
    }

    fn input_bg(&self) -> Rgb {
        mix(self.background, self.surface, 0.4)
    }

    fn hover(&self) -> Rgb {
        mix(
            self.window_fill(),
            self.text,
            if self.is_light() { 0.055 } else { 0.07 },
        )
    }

    fn row_hover(&self) -> Rgb {
        mix(
            self.background,
            self.text,
            if self.is_light() { 0.04 } else { 0.05 },
        )
    }

    fn hairline(&self) -> Rgb {
        mix(self.text, self.background, 0.82)
    }

    fn secondary_text(&self) -> Rgb {
        ensure_contrast_on(
            mix(self.text, self.background, 0.16),
            &self.chrome_backgrounds(),
            4.5,
        )
    }

    fn accent_text(&self) -> Rgb {
        ensure_contrast_on(self.accent, &self.chrome_backgrounds(), 4.5)
    }

    fn accent_ink(&self) -> Rgb {
        ink_on(self.accent)
    }

    fn danger(&self) -> Rgb {
        ensure_contrast_on((225, 96, 106), &self.chrome_backgrounds(), 4.5)
    }

    fn success(&self) -> Rgb {
        ensure_contrast_on((86, 198, 132), &self.chrome_backgrounds(), 4.5)
    }

    fn warning(&self) -> Rgb {
        ensure_contrast_on((232, 176, 84), &self.chrome_backgrounds(), 4.5)
    }
}

#[cfg(test)]
fn resolve_palette(theme: Option<&ServerTheme>) -> Palette {
    resolve_palette_with_fallback(theme, Palette::DEFAULT)
}

fn resolve_server_theme(theme: &ServerTheme) -> Option<Palette> {
    let accent = parse_hex_color(&theme.accent)?;
    let background = parse_hex_color(&theme.background)?;
    let surface = parse_hex_color(&theme.surface)?;
    let text = parse_hex_color(&theme.text)?;
    if contrast_ratio(text, background) < 3.0 || contrast_ratio(text, surface) < 3.0 {
        return None;
    }
    Some(Palette {
        accent,
        background,
        surface,
        text,
    })
}

fn resolve_palette_with_fallback(theme: Option<&ServerTheme>, fallback: Palette) -> Palette {
    theme.and_then(resolve_server_theme).unwrap_or(fallback)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct InlineAutocomplete {
    kind: InlineTriggerKind,
    start: usize,
    end: usize,
    query: String,
    selected: usize,
}

impl InlineAutocomplete {
    fn from_trigger(trigger: InlineTrigger, selected: usize) -> Self {
        Self {
            kind: trigger.kind,
            start: trigger.start,
            end: trigger.end,
            query: trigger.query,
            selected,
        }
    }
}

const CONFIRM_TIMEOUT: Duration = Duration::from_secs(15);
const RECONCILE_BATCH: usize = 256;
const HIGHLIGHT_FADE: Duration = Duration::from_millis(1600);

#[derive(Clone, PartialEq)]
enum Conn {
    Connecting,
    Online(u64),
    Offline(String),
}

enum Expected {
    History(u64),
    Reconcile,
    DirectOpen,
    DirectList,
    DirectHistory {
        conversation_id: String,
        read_id: u64,
    },
    MigrationHistory {
        conversation_id: String,
    },
    Search(String),
}

const MAX_MESSAGE_ATTACHMENTS: usize = 4;
const MAX_ATTACHMENT_FETCHES: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
struct StagedAttachment {
    id: String,
    name: String,
    content_type: String,
    bytes: Vec<u8>,
}

struct PendingAttachment {
    id: String,
    name: String,
    content_type: String,
    bytes: Vec<u8>,
    uploading: bool,
    uploaded: Option<AttachmentDraft>,
    failed: Option<String>,
}

impl PendingAttachment {
    fn from_staged(staged: StagedAttachment) -> Self {
        Self {
            id: staged.id,
            name: staged.name,
            content_type: staged.content_type,
            bytes: staged.bytes,
            uploading: false,
            uploaded: None,
            failed: None,
        }
    }

    fn size_bytes(&self) -> u64 {
        self.uploaded
            .as_ref()
            .map_or(self.bytes.len() as u64, |draft| draft.size_bytes)
    }

    fn display_state(&self) -> (String, bool) {
        if let Some(error) = &self.failed {
            (format!("Failed — {error}"), true)
        } else if self.uploaded.is_some() {
            ("Ready".to_owned(), false)
        } else if self.uploading {
            ("Uploading…".to_owned(), false)
        } else {
            ("Queued".to_owned(), false)
        }
    }
}

enum SendStatus {
    Uploading,
    Pending(Instant),
    Unconfirmed,
    Failed(String),
}

struct ActiveAudio {
    key: String,
    paused: bool,
    control: Box<dyn media::AudioControl>,
}

struct VideoPlayback {
    temp: Arc<media::TempVideoFile>,
    launch: media::OpenVideo,
}

struct InlineVideo {
    temp: Arc<media::TempVideoFile>,
    frame: Option<Arc<RenderImage>>,
    playing: Option<std::sync::mpsc::Sender<video::Command>>,
    paused: bool,
    position: f64,
    duration: Option<f64>,
    volume: f32,
    error: Option<String>,
    task: Task<()>,
}

const MAX_MENTIONS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingReply {
    id: i64,
    author_name: String,
    excerpt: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MentionChip {
    id: String,
    display_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChannelMarker {
    Unread,
    Mention,
}

#[derive(Clone)]
struct AttachmentRow {
    attachment: Attachment,
    image: Option<Arc<Image>>,
    download_error: Option<String>,
    image_failed: bool,
    audio_busy: bool,
    audio_playing: bool,
    audio_paused: bool,
    audio_position_ms: Option<u64>,
    audio_duration_ms: Option<u64>,
    audio_volume: f32,
    video_busy: bool,
    video_ready: bool,
    inline_video: Option<Entity<InlineVideo>>,
    error: Option<String>,
}

fn current_local_offset() -> UtcOffset {
    UtcOffset::current_local_offset().unwrap_or(UtcOffset::UTC)
}

fn local_offset_at(ms: i64) -> UtcOffset {
    OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
        .ok()
        .and_then(|time| UtcOffset::local_offset_at(time).ok())
        .unwrap_or(UtcOffset::UTC)
}

fn local_today() -> Date {
    OffsetDateTime::now_utc()
        .to_offset(current_local_offset())
        .date()
}

fn local_datetime(ms: i64, offset: UtcOffset) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp(ms.div_euclid(1000))
        .ok()
        .map(|time| time.to_offset(offset))
}

fn local_date(ms: i64, offset: UtcOffset) -> Option<Date> {
    local_datetime(ms, offset).map(OffsetDateTime::date)
}

fn short_local_timestamp(ms: i64, offset: UtcOffset) -> Option<String> {
    let time = local_datetime(ms, offset)?;
    let (hour, minute, _) = time.to_hms();
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let hour = match hour % 12 {
        0 => 12,
        hour => hour,
    };
    Some(format!("{hour}:{minute:02} {suffix}"))
}

fn full_local_timestamp(ms: i64, offset: UtcOffset) -> Option<String> {
    let time = local_datetime(ms, offset)?;
    let date = time.date();
    let (hour, minute, second) = time.to_hms();
    let suffix = if hour < 12 { "AM" } else { "PM" };
    let hour = match hour % 12 {
        0 => 12,
        hour => hour,
    };
    let (offset_hour, offset_minute, _) = offset.as_hms();
    let zone = if offset_hour == 0 && offset_minute == 0 {
        "UTC".to_owned()
    } else {
        format!(
            "UTC{}{:02}:{:02}",
            if offset.is_negative() { '-' } else { '+' },
            offset_hour.abs(),
            offset_minute.abs()
        )
    };
    Some(format!(
        "{}, {} {}, {} at {hour}:{minute:02}:{second:02} {suffix} {zone}",
        date.weekday(),
        date.month(),
        date.day(),
        date.year()
    ))
}

fn day_separator_label(date: Date, today: Date) -> String {
    if date == today {
        "Today".to_owned()
    } else if today.previous_day() == Some(date) {
        "Yesterday".to_owned()
    } else {
        format!("{} {}, {}", date.month(), date.day(), date.year())
    }
}

fn reply_excerpt(body: &str) -> String {
    body.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(160)
        .collect()
}

struct DirectVisible {
    message: DirectMessage,
    expires_at: Option<Instant>,
}

impl From<DirectMessage> for DirectVisible {
    fn from(message: DirectMessage) -> Self {
        let expires_at = message
            .expires_in_ms
            .map(|ms| Instant::now() + Duration::from_millis(ms.max(0) as u64));
        Self {
            message,
            expires_at,
        }
    }
}

/// One open direct-message conversation's loaded history.
struct DirectChat {
    conversation_id: String,
    messages: BTreeMap<i64, DirectVisible>,
    oldest: Option<i64>,
    has_more: bool,
    awaiting: Option<u64>,
    loaded: bool,
    timeline: u64,
    scroll: ScrollHandle,
    viewport: message_updates::TimelineViewport,
    visit: ConversationVisit,
}

impl DirectChat {
    fn new(conversation_id: String) -> Self {
        Self {
            conversation_id,
            messages: BTreeMap::new(),
            oldest: None,
            has_more: false,
            awaiting: None,
            loaded: false,
            timeline: 1,
            scroll: ScrollHandle::new(),
            viewport: Default::default(),
            visit: ConversationVisit::default(),
        }
    }
}

struct DirectData {
    conversations: Vec<DirectConversation>,
    last_deadlines: HashMap<i64, Instant>,
    list_loaded: bool,
    list_awaiting: bool,
    list_error: Option<String>,
    opening: Option<String>,
    open: Option<DirectChat>,
    warning: Option<String>,
    next_read: u64,
}

impl Default for DirectData {
    fn default() -> Self {
        Self {
            conversations: Vec::new(),
            last_deadlines: HashMap::new(),
            list_loaded: false,
            list_awaiting: false,
            list_error: None,
            opening: None,
            open: None,
            warning: None,
            next_read: 0,
        }
    }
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

#[derive(Default)]
struct Conversation {
    channel_id: String,
    messages: BTreeMap<i64, VisibleMessage>,
    oldest: Option<i64>,
    has_more: bool,
    awaiting: Option<u64>,
    loaded: bool,
    timeline: u64,
    visit: ConversationVisit,
}

const TYPING_SEND_INTERVAL: Duration = Duration::from_secs(2);
const TYPING_PEER_TTL: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
enum TypingContext {
    Channel(String),
    Direct(String),
}

#[derive(Clone, Debug)]
struct TypingPeer {
    display_name: String,
    expires_at: Instant,
}

struct ChatData {
    connection: Conn,
    scroll: ScrollHandle,
    viewport: message_updates::TimelineViewport,
    expected: VecDeque<Expected>,
    next_read: u64,
    pending: Vec<PendingSend>,
    warning: Option<String>,
    notice: Option<String>,
    conversation: Option<Conversation>,
    channel_summaries: HashMap<String, ChannelSummary>,
    voice_presence: Option<HashMap<String, Vec<VoiceParticipant>>>,
    online_members: Option<HashSet<String>>,
    typing_peers: HashMap<String, TypingPeer>,
    typing_sent: Option<(TypingContext, Instant)>,
    direct: DirectData,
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
            viewport: Default::default(),
            expected: VecDeque::new(),
            next_read: 0,
            pending: Vec::new(),
            warning: None,
            notice: None,
            conversation: None,
            channel_summaries: HashMap::new(),
            voice_presence: None,
            online_members: None,
            typing_peers: HashMap::new(),
            typing_sent: None,
            direct: DirectData::default(),
        }
    }
}

fn attachment_media_key(origin: &Origin, id: &str) -> String {
    format!("{}|{id}", origin.as_str())
}

fn attachment_display_name(raw: &str) -> String {
    let name = raw
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .chars()
        .filter(|character| !character.is_control())
        .take(200)
        .collect::<String>();
    let trimmed = name.trim();
    if trimmed.is_empty() {
        "attachment".to_owned()
    } else {
        trimmed.to_owned()
    }
}

const MAX_PREVIEW_DOMAIN_CHARS: usize = 120;
const MAX_PREVIEW_TITLE_CHARS: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
struct LinkSpan {
    range: Range<usize>,
    url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PreviewCardData {
    domain: String,
    title: String,
    url: String,
}

fn safe_http_url(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(|character| {
            character.is_control()
                || character.is_whitespace()
                || matches!(character, '<' | '>' | '"' | '`')
        })
    {
        return None;
    }
    let parsed = reqwest::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed.host_str()?.to_owned();
    Some((trimmed.to_owned(), host))
}

fn external_http_url(raw: &str) -> Option<String> {
    safe_http_url(raw).map(|(url, _host)| url)
}

fn open_external_url(cx: &mut App, raw: &str) {
    if let Some(url) = external_http_url(raw) {
        cx.open_url(&url);
    }
}

fn find_http_scheme(body: &str, from: usize) -> Option<usize> {
    let bytes = body.as_bytes();
    for index in from..bytes.len() {
        let rest = &bytes[index..];
        if rest.len() >= 7 && rest[..7].eq_ignore_ascii_case(b"http://") {
            return Some(index);
        }
        if rest.len() >= 8 && rest[..8].eq_ignore_ascii_case(b"https://") {
            return Some(index);
        }
    }
    None
}

fn html_like_spans(body: &str) -> Vec<Range<usize>> {
    let bytes = body.as_bytes();
    let mut ranges = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let tag_like = bytes[index] == b'<'
            && bytes.get(index + 1).is_some_and(|byte| {
                byte.is_ascii_alphabetic() || matches!(byte, b'/' | b'!' | b'?')
            });
        if tag_like {
            let end = if body[index..].starts_with("<!--") {
                body[index + 4..]
                    .find("-->")
                    .map(|offset| index + 4 + offset + 3)
                    .unwrap_or(bytes.len())
            } else {
                let mut cursor = index + 1;
                let mut quote = None;
                let mut closing = None;
                while cursor < bytes.len() {
                    let byte = bytes[cursor];
                    if let Some(expected) = quote {
                        if byte == expected {
                            quote = None;
                        }
                    } else if byte == b'"' || byte == b'\'' {
                        quote = Some(byte);
                    } else if byte == b'>' {
                        closing = Some(cursor + 1);
                        break;
                    }
                    cursor += 1;
                }
                closing.unwrap_or(bytes.len())
            };
            ranges.push(index..end);
            index = end;
            continue;
        }
        index += 1;
    }
    ranges
}

fn link_spans(body: &str) -> Vec<LinkSpan> {
    let protected = html_like_spans(body);
    let mut spans = Vec::new();
    let mut search = 0;
    while let Some(start) = find_http_scheme(body, search) {
        if let Some(range) = protected.iter().find(|range| range.contains(&start)) {
            search = range.end;
            continue;
        }
        if start > 0
            && let Some(previous) = body[..start].chars().next_back()
            && (previous.is_ascii_alphanumeric() || previous == '_')
        {
            search = start + 1;
            continue;
        }
        let mut end = start;
        for (offset, character) in body[start..].char_indices() {
            if character.is_whitespace()
                || character.is_control()
                || matches!(character, '<' | '>' | '"' | '`')
            {
                break;
            }
            end = start + offset + character.len_utf8();
        }
        if end <= start {
            search = start + 1;
            continue;
        }
        let mut candidate = &body[start..end];
        loop {
            let Some(last) = candidate.chars().next_back() else {
                break;
            };
            let trim = match last {
                '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '"' | '`' => true,
                ')' => candidate.matches(')').count() > candidate.matches('(').count(),
                ']' => candidate.matches(']').count() > candidate.matches('[').count(),
                '}' => candidate.matches('}').count() > candidate.matches('{').count(),
                _ => false,
            };
            if !trim {
                break;
            }
            candidate = &candidate[..candidate.len() - last.len_utf8()];
        }
        if let Some((url, _host)) = safe_http_url(candidate) {
            let length = candidate.len();
            spans.push(LinkSpan {
                range: start..start + length,
                url,
            });
            search = start + length;
        } else {
            search = start + 1;
        }
    }
    spans
}

fn bounded_display_text(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let cleaned: String = raw
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut shortened: String = collapsed
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect();
    shortened.push('…');
    shortened
}

fn preview_card_data(preview: &LinkPreview) -> Option<PreviewCardData> {
    let (url, host) = safe_http_url(&preview.url)?;
    let domain = bounded_display_text(&preview.domain, MAX_PREVIEW_DOMAIN_CHARS);
    let domain = if domain.is_empty() {
        bounded_display_text(&host, MAX_PREVIEW_DOMAIN_CHARS)
    } else {
        domain
    };
    if domain.is_empty() {
        return None;
    }
    Some(PreviewCardData {
        domain,
        title: bounded_display_text(&preview.title, MAX_PREVIEW_TITLE_CHARS),
        url,
    })
}

fn preview_card_element(
    palette: Palette,
    element_id: String,
    card: PreviewCardData,
) -> gpui::AnyElement {
    let url = card.url.clone();
    let mut element = div()
        .id(element_id)
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .max_w(px(520.0))
        .rounded(px(10.0))
        .border_1()
        .border_color(col(palette.hairline()))
        .bg(col(palette.surface))
        .px_3()
        .py_2()
        .cursor_pointer()
        .hover(|style| {
            style
                .bg(col(palette.raised()))
                .border_color(col(palette.outline()))
        })
        .on_click(move |_event, _window, cx| {
            open_external_url(cx, &url);
        })
        .child(
            div()
                .text_xs()
                .text_color(col(palette.muted()))
                .child(card.domain),
        );
    if !card.title.is_empty() {
        element = element.child(
            div()
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(col(palette.text))
                .child(card.title),
        );
    }
    element.into_any_element()
}

fn direct_list_preview(last: Option<&DirectMessage>) -> String {
    let Some(message) = last else {
        return "No messages yet".to_owned();
    };
    if let Some(preview) = &message.preview
        && let Some(card) = preview_card_data(preview)
    {
        let title = if card.title.is_empty() {
            card.domain.clone()
        } else {
            card.title
        };
        return format!("{} · {}", card.domain, title);
    }
    if message.body.trim().is_empty() && !message.attachments.is_empty() {
        match message.attachments.len() {
            1 => "1 attachment".to_owned(),
            count => format!("{count} attachments"),
        }
    } else {
        message.body.clone()
    }
}

const MAX_UPLOAD_BYTES: u64 = 2 * 1024 * 1024;
const MIB: u64 = 1024 * 1024;
const MIN_ADMIN_UPLOAD_BYTES: u64 = 1024;
const MAX_ADMIN_UPLOAD_BYTES: u64 = 256 * MIB;
const MAX_ADMIN_STORAGE_BYTES: u64 = 1024 * 1024 * MIB;
const MIN_MESSAGE_MAX_BYTES: u64 = 256;
const MAX_MESSAGE_MAX_BYTES: u64 = MIB;

fn parse_limit_mib(raw: &str) -> Result<u64, String> {
    let value: f64 = raw
        .trim()
        .parse()
        .map_err(|_| "Enter a limit in MiB.".to_owned())?;
    if !value.is_finite() || value < 0.0 {
        return Err("Enter a non-negative limit in MiB.".to_owned());
    }
    let bytes = value * MIB as f64;
    if bytes > u64::MAX as f64 {
        return Err("That limit is too large.".to_owned());
    }
    Ok(bytes.round() as u64)
}

fn format_limit_mib(bytes: u64) -> String {
    let mib = bytes as f64 / MIB as f64;
    if (mib - mib.round()).abs() < 0.0000005 {
        return format!("{:.0}", mib.round());
    }
    let mut formatted = format!("{mib:.6}");
    while formatted.ends_with('0') {
        formatted.pop();
    }
    if formatted.ends_with('.') {
        formatted.pop();
    }
    formatted
}

/// Read a picked image on a background executor with the same 2 MiB cap
/// the server enforces. Regular files only, and the read itself is
/// bounded so a growing or special file cannot freeze or exhaust us.
fn read_upload_file(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let not_file = || "Choose an image file.".to_owned();
    let unreadable = || "Could not read the selected file.".to_owned();
    let too_large = || "That image is too large (2 MiB limit).".to_owned();
    let metadata = std::fs::metadata(path).map_err(|_| unreadable())?;
    if !metadata.is_file() {
        return Err(not_file());
    }
    if metadata.len() > MAX_UPLOAD_BYTES {
        return Err(too_large());
    }
    let file = std::fs::File::open(path).map_err(|_| unreadable())?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_UPLOAD_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unreadable())?;
    if bytes.len() as u64 > MAX_UPLOAD_BYTES {
        return Err(too_large());
    }
    if bytes.is_empty() {
        return Err("The selected file is empty.".to_owned());
    }
    Ok(bytes)
}

fn rgb_hex(color: Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", color.0, color.1, color.2)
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
    server_icon: Option<String>,
    emotes: Vec<Emote>,
    channels: Vec<Channel>,
    members: Vec<Membership>,
    membership: Option<Membership>,
    self_id: String,
    generation: u64,
    upload_max_bytes: u64,
    message_max_bytes: u64,
    signed_out: bool,
    removed: Option<bool>,
    unavailable: Option<String>,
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

    fn direct_conversation(&self, id: &str) -> Option<&DirectConversation> {
        self.chat
            .direct
            .conversations
            .iter()
            .find(|conversation| conversation.id == id)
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
    fn address(&self) -> &str {
        self.origin.as_str().trim_end_matches('/')
    }

    fn status(&self) -> Option<&'static str> {
        if self.removed.is_some() {
            Some("Removed")
        } else if self.signed_out {
            Some("Signed out")
        } else if self.unavailable.is_some() {
            Some("Offline")
        } else if self.membership.is_none() {
            Some("Loading")
        } else if matches!(self.chat.connection, Conn::Offline(_)) {
            Some("Text offline")
        } else {
            None
        }
    }

    fn tile_label(&self) -> String {
        let source = self.name.as_deref().unwrap_or_else(|| self.origin.as_str());
        source
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "?".to_owned())
    }
}

const MAX_THUMBNAIL_INFLIGHT: usize = 4;

enum UpdateUi {
    Disabled,
    Idle,
    Checking,
    Downloading(update::AvailableUpdate),
    Ready {
        update: update::AvailableUpdate,
        staged: PathBuf,
    },
    UpToDate,
    Restarting,
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FocusedMessage {
    index: usize,
    id: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallDeviceKind {
    Input,
    Output,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlatformShortcut {
    Quit,
    CloseWindow,
    Minimize,
    Hide,
    Fullscreen,
}

fn platform_shortcut(key: &str, modifiers: &gpui::Modifiers) -> Option<PlatformShortcut> {
    let primary = if cfg!(target_os = "macos") {
        modifiers.platform
    } else {
        modifiers.control
    };
    let opposing = if cfg!(target_os = "macos") {
        modifiers.control
    } else {
        modifiers.platform
    };
    let plain_primary = primary && !opposing && !modifiers.alt && !modifiers.shift;
    if plain_primary {
        match key {
            "q" => return Some(PlatformShortcut::Quit),
            "w" => return Some(PlatformShortcut::CloseWindow),
            "m" => return Some(PlatformShortcut::Minimize),
            "h" if cfg!(target_os = "macos") => return Some(PlatformShortcut::Hide),
            _ => {}
        }
    }
    if cfg!(target_os = "macos")
        && primary
        && modifiers.control
        && !modifiers.alt
        && !modifiers.shift
        && key == "f"
    {
        return Some(PlatformShortcut::Fullscreen);
    }
    if !modifiers.control
        && !modifiers.platform
        && !modifiers.alt
        && !modifiers.shift
        && key == "f11"
    {
        return Some(PlatformShortcut::Fullscreen);
    }
    if modifiers.alt && !modifiers.control && !modifiers.platform && !modifiers.shift && key == "f4"
    {
        return Some(PlatformShortcut::CloseWindow);
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VoiceShortcutAction {
    ToggleMute,
    ToggleDeafen,
    PushToTalk,
}

impl VoiceShortcutAction {
    fn label(self) -> &'static str {
        match self {
            Self::ToggleMute => "Toggle mute",
            Self::ToggleDeafen => "Toggle deafen",
            Self::PushToTalk => "Push-to-talk",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ChannelAdminRequest {
    Create,
    Rename,
    Archive,
    Restore,
}

#[derive(Clone)]
struct MemberVolumeMenu {
    origin: Origin,
    member_id: String,
    display_name: String,
    position: Point<Pixels>,
}

struct ShellState {
    servers: Vec<ShellServer>,
    server_versions: HashMap<Origin, ServerVersion>,
    selected: Option<usize>,
    loaded: bool,
    profile_error: Option<ProfileError>,
    worker_stopped: bool,
    show_join: bool,
    joining: bool,
    join_mode: JoinMode,
    join_error: Option<(JoinField, String)>,
    focus_join: Option<JoinField>,
    join_submit_focus: FocusHandle,
    join_tab_focuses: [FocusHandle; 3],
    join_remember_focus: FocusHandle,
    join_scroll: gpui::ScrollHandle,
    server_tile_focus: Vec<FocusHandle>,
    server_rail_scroll: [gpui::ScrollHandle; 2],
    server_layout: ServerLayout,
    server_menu: Option<ServerMenu>,
    folder_dialog: Option<FolderDialog>,
    folder_error: Option<String>,
    folder_name_input: Entity<TextInput>,
    focus_upgrade: Option<UpgradeField>,
    join_origin: Entity<TextInput>,
    join_invite: Entity<TextInput>,
    join_display_name: Entity<TextInput>,
    join_username: Entity<TextInput>,
    join_reset_token: Entity<TextInput>,
    join_password: Entity<TextInput>,
    remember_me: bool,
    plaintext_credentials: Vec<Origin>,
    unlocking: Option<Origin>,
    unlock_failed: Option<Origin>,
    account_checked_origin: Option<Origin>,
    upgrade_origin: Option<Origin>,
    upgrade_error: Option<String>,
    upgrade_username: Entity<TextInput>,
    upgrade_password: Entity<TextInput>,
    display_name_input: Entity<TextInput>,
    display_name_origin: Option<Origin>,
    display_name_error: Option<String>,
    focus_display_name: bool,
    server_address_input: Entity<TextInput>,
    server_address_origin: Option<Origin>,
    server_address_busy: Option<Origin>,
    server_address_error: Option<(Origin, String)>,
    admin_origin: Option<Origin>,
    admin_members: Vec<Membership>,
    admin_token: Option<String>,
    admin_invite_hours: i32,
    admin_invite_busy: Option<Origin>,
    admin_invite_error: Option<String>,
    admin_invite: Option<CreatedInvite>,
    admin_error: Option<String>,
    admin_attachment_error: Option<String>,
    admin_attachment_notice: Option<String>,
    admin_attachment_limits_for: Option<Origin>,
    admin_attachment_saved_request: bool,
    attachment_upload_limit: Entity<TextInput>,
    attachment_storage_limit: Entity<TextInput>,
    attachment_message_limit: Entity<TextInput>,
    admin_emote_name: Entity<TextInput>,
    admin_emote_file: Option<(String, Vec<u8>)>,
    admin_emote_picking: bool,
    admin_emote_busy: Option<Origin>,
    admin_emote_error: Option<String>,
    admin_emote_notice: Option<String>,
    admin_emote_delete_confirm: Option<String>,
    admin_channels: Vec<Channel>,
    admin_channels_loaded: bool,
    admin_channel_create_name: Entity<TextInput>,
    admin_channel_create_kind: ChannelKind,
    admin_channel_rename_input: Entity<TextInput>,
    admin_channel_renaming: Option<String>,
    admin_channel_archive_confirm: Option<String>,
    admin_channel_busy: Option<Origin>,
    admin_channel_pending: Option<ChannelAdminRequest>,
    admin_channel_error: Option<String>,
    admin_channel_notice: Option<String>,
    focus_admin_channel_rename: bool,
    admin_denied_origin: Option<Origin>,
    default_theme: DefaultTheme,
    system_palette: Palette,
    applied_window_appearance: Option<Option<WindowAppearance>>,
    system_appearance_observer: Option<gpui::Subscription>,
    theme_save_error: Option<&'static str>,
    form_palette: Palette,
    commands: UnboundedSender<Command>,
    composer: Entity<TextInput>,
    editing: Option<MessageEdit>,
    deleting: Option<MessageDelete>,
    message_menu: Option<MessageMenu>,
    profile_popup: Option<ProfilePopup>,
    image_modal: Option<ImageModal>,
    image_modal_focus: FocusHandle,
    image_modal_focused: bool,
    message_focus: FocusHandle,
    message_text_context: MessageTextContext,
    message_menu_focus: FocusHandle,
    message_menu_item_focuses: Vec<FocusHandle>,
    message_menu_item_count: usize,
    message_bounds: Rc<RefCell<HashMap<(usize, i64), Bounds<Pixels>>>>,
    focused_message: Option<FocusedMessage>,
    focus_message_row: bool,
    focus_message_menu: bool,
    download_pending: HashSet<String>,
    download_paths: HashMap<String, PathBuf>,
    download_errors: HashMap<String, String>,
    quick_switcher: QuickSwitcher,
    quick_search: Option<QuickSearchState>,
    pending_search_jump: Option<PendingSearchJump>,
    next_search_request: u64,
    read_marker_rollbacks: HashMap<String, ReadMarkerRollback>,
    conversation_menu: Option<ConversationMenu>,
    focus_conversation_menu: bool,
    conversation_mark_focus: FocusHandle,
    drafts: HashMap<String, String>,
    draft_save_due: Option<Instant>,
    draft_observed: Option<(Option<String>, String)>,
    pending_drafts: HashMap<String, (String, String)>,
    inline_autocomplete: Option<InlineAutocomplete>,
    focus_composer: bool,
    voice: VoiceBar,
    screen_watch_focus: FocusHandle,
    screen_stop_focus: FocusHandle,
    screen_return_to: Option<(Uuid, String)>,
    screen_picker: Option<screen_viewer::ScreenPicker>,
    native_screen_picker: bool,
    restore_screen_share_focus: bool,
    screen_share_focus: FocusHandle,
    screen_picker_focus: FocusHandle,
    focus_screen_picker: bool,
    screen_zoom: screen_viewer::ScreenZoom,
    screen_scroll: ScrollHandle,
    screen_viewer_fullscreen: bool,
    settings_button_focus: FocusHandle,
    call_devices: Option<(String, String)>,
    device_rejoin_warning: Option<String>,
    call_device_menu: Option<CallDeviceKind>,
    focus_call_device_button: Option<CallDeviceKind>,
    voice_input_device_focus: FocusHandle,
    voice_output_device_focus: FocusHandle,
    capture_voice_shortcut: Option<VoiceShortcutAction>,
    shortcut_error: Option<String>,
    show_settings: bool,
    settings_section: SettingsSection,
    settings_focus: FocusHandle,
    settings_return_focus: Option<FocusHandle>,
    settings_scroll: ScrollHandle,
    focus_settings: bool,
    sign_out_confirm: Option<Origin>,
    sign_out_pending: Option<Origin>,
    sign_out_error: Option<(Origin, String)>,
    leave_confirm: Option<Origin>,
    leave_pending: Option<Origin>,
    leave_error: Option<(Origin, String)>,
    admin_remove_confirm: Option<String>,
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
    thumbnails: HashMap<String, Arc<Image>>,
    thumbnail_pending: HashSet<String>,
    thumbnail_failed: HashSet<String>,
    appearance_error: Option<(Origin, AppearanceKind, String)>,
    appearance_notice: Option<(Origin, AppearanceKind, String)>,
    appearance_success: Option<String>,
    appearance_busy: Option<Origin>,
    appearance_picking: Option<Origin>,
    theme_accent: Entity<TextInput>,
    theme_background: Entity<TextInput>,
    theme_surface: Entity<TextInput>,
    theme_text: Entity<TextInput>,
    notifications: NotificationManager,
    last_notification_permission: NotificationPermission,
    dm_notification_last: HashMap<(Origin, String), i64>,
    app_active: bool,
    last_badge_state: Option<BadgeState>,
    notification_save_error: Option<String>,
    profile_dir: PathBuf,
    legacy_dm_reads: HashMap<String, i64>,
    legacy_channel_reads: HashMap<String, i64>,
    read_migrations_sent: HashSet<String>,
    pending_reply: Option<PendingReply>,
    pending_mentions: Vec<MentionChip>,
    mention_picker_open: bool,
    emote_picker_open: bool,
    emote_search: Entity<TextInput>,
    focus_emote_search: bool,
    staged_attachments: Vec<StagedAttachment>,
    attachment_error: Option<String>,
    attachment_picking: bool,
    attachment_pick_serial: u64,
    attachment_ingest_serial: u64,
    attachment_drop_hovered: bool,
    media_images: HashMap<String, Arc<Image>>,
    media_image_failed: HashSet<String>,
    media_audio_bytes: HashMap<String, Vec<u8>>,
    media_audio_volumes: HashMap<String, f32>,
    media_pending: HashSet<String>,
    media_errors: HashMap<String, String>,
    audio_playback: Option<ActiveAudio>,
    audio_requested: Option<String>,
    video_playbacks: HashMap<String, VideoPlayback>,
    inline_video: Option<(String, Entity<InlineVideo>)>,
    video_requested: Option<String>,
    audio_starter: fn(Vec<u8>, f32) -> Result<Box<dyn media::AudioControl>, String>,
    video_opener:
        fn(&std::path::Path, Arc<media::TempVideoFile>) -> Result<media::OpenVideo, String>,
    highlight_message: Option<i64>,
    highlight_since: Instant,
    dm_filter: Option<Origin>,
    dm_view: bool,
    dm_picker_open: bool,
    member_gains: HashMap<String, f32>,
    gain_menu: Option<MemberVolumeMenu>,
    gain_error: Option<Origin>,
    update_config: Option<update::UpdateConfig>,
    update_status: UpdateUi,
    update_auto_checked: bool,
    update_serial: u64,
    release_config: Option<update::ReleaseConfig>,
    release_manifest: Option<update::ReleaseManifest>,
    release_manifest_error: Option<String>,
    release_manifest_loading: bool,
    release_manifest_auto_checked: bool,
    release_manifest_serial: u64,
    compatibility_actions: HashMap<Origin, CompatibilityAction>,
    composer_non_empty: bool,
}

impl ShellState {
    fn new(
        commands: UnboundedSender<Command>,
        audio_settings: AudioSettings,
        audio_load_failed: bool,
        profile_dir: PathBuf,
        legacy_dm_reads: HashMap<String, i64>,
        cx: &mut Context<Self>,
    ) -> Self {
        let open_settings = std::env::var("VOICE_GPUI_OPEN_SETTINGS").ok();
        let open_dms = std::env::var_os("VOICE_GPUI_OPEN_DMS").is_some();
        let legacy_channel_reads = load_channel_reads(&profile_dir);
        let drafts = load_drafts(&profile_dir);
        let notification_preferences = if profile_dir.as_os_str().is_empty() {
            Default::default()
        } else {
            Profile::new(profile_dir.clone())
                .load_notification_preferences()
                .unwrap_or_default()
        };
        let default_theme = if profile_dir.as_os_str().is_empty() {
            DefaultTheme::default()
        } else {
            Profile::new(profile_dir.clone())
                .load_default_theme()
                .unwrap_or_default()
        };
        let notifications = NotificationManager::new(notification_preferences);
        notifications.refresh_permission();
        let last_notification_permission = notifications.permission();
        let member_gains = Profile::new(profile_dir.clone())
            .load_member_gains()
            .unwrap_or_default();
        let (update_config, update_status) = match update::config() {
            Ok(Some(config)) => (Some(config), UpdateUi::Idle),
            Ok(None) => (None, UpdateUi::Disabled),
            Err(error) => (None, UpdateUi::Failed(error)),
        };
        let (release_config, release_manifest_error) = match update::release_config() {
            Ok(Some(config)) => (Some(config), None),
            Ok(None) => (None, None),
            Err(error) => (None, Some(error)),
        };
        let release_manifest = update::load_cached_release_manifest(&profile_dir);
        let composer = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.set_frameless();
            input.set_multiline();
            input.set_accepts_file_paste();
            input
        });
        cx.subscribe(&composer, |this, _input, _event: &Submit, cx| {
            if this.editing.is_none() {
                this.submit_composer(cx);
            }
        })
        .detach();
        cx.subscribe(&composer, |this, _input, _event: &EditLast, cx| {
            this.edit_last_message(cx);
        })
        .detach();
        cx.subscribe(&composer, |this, _input, _event: &Edited, cx| {
            this.refresh_inline_autocomplete(cx);
        })
        .detach();
        cx.subscribe(&composer, |this, _input, event: &PasteImage, cx| {
            this.paste_image(event.0.clone(), cx);
        })
        .detach();
        cx.subscribe(&composer, |this, _input, event: &PasteFiles, cx| {
            this.ingest_attachment_paths(event.0.paths().to_vec(), cx);
        })
        .detach();
        cx.observe(&composer, |this, input, cx| {
            let content = input.read(cx).content.clone();
            this.composer_non_empty = !content.trim().is_empty();
            this.refresh_typing();
            this.note_draft_content(content);
            cx.notify();
        })
        .detach();
        let input = |cx: &mut Context<Self>, id, label, masked, placeholder: &str| {
            cx.new(|cx| {
                let mut input = TextInput::new(cx);
                input.set_element_id(id);
                input.set_label(label);
                input.masked = masked;
                input.placeholder = placeholder.to_owned();
                input
            })
        };
        let join_origin = input(
            cx,
            "join-address-input",
            "Server address",
            false,
            "https://voice.example.com",
        );
        let join_invite = input(cx, "join-invite-input", "Invite code", true, "");
        let join_display_name = input(cx, "join-name-input", "Display name", false, "");
        let join_username = input(cx, "join-username-input", "Username", false, "");
        let join_reset_token = input(cx, "join-reset-token-input", "Reset token", true, "");
        let join_password = input(cx, "join-password-input", "Password", true, "");
        let upgrade_username = input(cx, "upgrade-username-input", "Username", false, "");
        let upgrade_password = input(cx, "upgrade-password-input", "New password", true, "");
        let display_name_input = input(
            cx,
            "display-name-input",
            "Display name",
            false,
            "Display name",
        );
        let server_address_input = input(
            cx,
            "server-address-input",
            "Server URL",
            false,
            "https://voice.example.com",
        );
        let theme_accent = input(cx, "theme-accent-input", "Accent color", false, "#rrggbb");
        let theme_background = input(
            cx,
            "theme-background-input",
            "Background color",
            false,
            "#rrggbb",
        );
        let theme_surface = input(cx, "theme-surface-input", "Surface color", false, "#rrggbb");
        let theme_text = input(cx, "theme-text-input", "Text color", false, "#rrggbb");
        let attachment_upload_limit = input(
            cx,
            "attachment-upload-limit-input",
            "Upload limit (MiB)",
            false,
            "",
        );
        let attachment_storage_limit = input(
            cx,
            "attachment-storage-limit-input",
            "Storage limit (MiB)",
            false,
            "",
        );
        let attachment_message_limit = input(
            cx,
            "attachment-message-limit-input",
            "Message limit (bytes)",
            false,
            "",
        );
        let admin_emote_name = input(
            cx,
            "admin-emote-name-input",
            "Emote name",
            false,
            "e.g. party",
        );
        let admin_channel_create_name = input(
            cx,
            "admin-channel-name-input",
            "New channel name",
            false,
            "",
        );
        let admin_channel_rename_input =
            input(cx, "admin-channel-rename-input", "Channel name", false, "");
        let folder_name_input = input(cx, "folder-name-input", "Folder name", false, "Folder name");
        let emote_search = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.set_frameless();
            input.set_element_id("emote-search-input");
            input.set_label("Search emotes");
            input.placeholder = "Search emotes".into();
            input
        });
        let quick_switcher = QuickSwitcher::new(cx);
        for entity in [
            &join_origin,
            &join_invite,
            &join_display_name,
            &join_username,
            &join_reset_token,
            &join_password,
        ] {
            cx.subscribe(entity, |this, _input, _event: &Submit, cx| {
                this.submit_join(cx);
            })
            .detach();
            cx.observe(entity, |_this, _input, cx| {
                cx.notify();
            })
            .detach();
        }
        for entity in [&upgrade_username, &upgrade_password] {
            cx.subscribe(entity, |this, _input, _event: &Submit, cx| {
                this.submit_upgrade(cx);
            })
            .detach();
            cx.observe(entity, |_this, _input, cx| {
                cx.notify();
            })
            .detach();
        }
        cx.subscribe(&display_name_input, |this, _input, _event: &Submit, cx| {
            this.submit_display_name(cx);
        })
        .detach();
        cx.observe(&display_name_input, |_this, _input, cx| {
            cx.notify();
        })
        .detach();
        cx.subscribe(
            &server_address_input,
            |this, _input, _event: &Submit, cx| {
                this.submit_selected_server_address(cx);
            },
        )
        .detach();
        cx.observe(&server_address_input, |_this, _input, cx| {
            cx.notify();
        })
        .detach();
        cx.observe(&admin_emote_name, |_this, _input, cx| {
            cx.notify();
        })
        .detach();
        cx.subscribe(
            &admin_channel_create_name,
            |this, _input, _event: &Submit, cx| {
                this.submit_admin_channel_create(cx);
            },
        )
        .detach();
        cx.observe(&admin_channel_create_name, |_this, _input, cx| {
            cx.notify();
        })
        .detach();
        cx.subscribe(
            &admin_channel_rename_input,
            |this, _input, _event: &Submit, cx| {
                this.submit_admin_channel_rename(cx);
            },
        )
        .detach();
        cx.observe(&admin_channel_rename_input, |_this, _input, cx| {
            cx.notify();
        })
        .detach();
        cx.subscribe(&emote_search, |this, _input, _event: &Submit, cx| {
            this.choose_first_emote_match(cx);
        })
        .detach();
        cx.subscribe(&emote_search, |this, _input, _event: &Dismiss, cx| {
            this.close_emote_picker(cx);
        })
        .detach();
        cx.observe(&emote_search, |_this, _input, cx| {
            cx.notify();
        })
        .detach();
        cx.subscribe(&folder_name_input, |this, _input, _event: &Submit, cx| {
            this.submit_folder_dialog(cx);
        })
        .detach();
        let server_layout = ServerLayout::load(&profile_dir);
        let mut state = Self {
            servers: Vec::new(),
            server_versions: HashMap::new(),
            selected: None,
            loaded: false,
            profile_error: None,
            worker_stopped: false,
            show_join: false,
            joining: false,
            join_mode: JoinMode::Join,
            join_error: None,
            focus_join: None,
            join_submit_focus: cx.focus_handle().tab_stop(true),
            join_tab_focuses: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            join_remember_focus: cx.focus_handle().tab_stop(true),
            join_scroll: gpui::ScrollHandle::new(),
            server_tile_focus: Vec::new(),
            server_rail_scroll: std::array::from_fn(|_| gpui::ScrollHandle::new()),
            server_layout,
            server_menu: None,
            folder_dialog: None,
            folder_error: None,
            folder_name_input,
            focus_upgrade: None,
            join_origin,
            join_invite,
            join_display_name,
            join_username,
            join_reset_token,
            join_password,
            remember_me: true,
            plaintext_credentials: Vec::new(),
            unlocking: None,
            unlock_failed: None,
            account_checked_origin: None,
            upgrade_origin: None,
            upgrade_error: None,
            upgrade_username,
            upgrade_password,
            display_name_input,
            display_name_origin: None,
            display_name_error: None,
            focus_display_name: false,
            server_address_input,
            server_address_origin: None,
            server_address_busy: None,
            server_address_error: None,
            admin_origin: None,
            admin_members: Vec::new(),
            admin_token: None,
            admin_invite_hours: 24,
            admin_invite_busy: None,
            admin_invite_error: None,
            admin_invite: None,
            admin_error: None,
            admin_attachment_error: None,
            admin_attachment_notice: None,
            admin_attachment_limits_for: None,
            admin_attachment_saved_request: false,
            attachment_upload_limit,
            attachment_storage_limit,
            attachment_message_limit,
            admin_emote_name,
            admin_emote_file: None,
            admin_emote_picking: false,
            admin_emote_busy: None,
            admin_emote_error: None,
            admin_emote_notice: None,
            admin_emote_delete_confirm: None,
            admin_channels: Vec::new(),
            admin_channels_loaded: false,
            admin_channel_create_name,
            admin_channel_create_kind: ChannelKind::Text,
            admin_channel_rename_input,
            admin_channel_renaming: None,
            admin_channel_archive_confirm: None,
            admin_channel_busy: None,
            admin_channel_pending: None,
            admin_channel_error: None,
            admin_channel_notice: None,
            focus_admin_channel_rename: false,
            admin_denied_origin: None,
            default_theme,
            system_palette: Palette::DARK,
            applied_window_appearance: None,
            system_appearance_observer: None,
            theme_save_error: None,
            form_palette: default_theme.resolved_palette(Palette::DARK),
            commands,
            composer,
            editing: None,
            deleting: None,
            message_menu: None,
            profile_popup: None,
            image_modal: None,
            image_modal_focus: cx.focus_handle(),
            image_modal_focused: false,
            message_focus: cx.focus_handle().tab_stop(true),
            message_text_context: MessageTextContext::new(cx.focus_handle()),
            message_menu_focus: cx.focus_handle(),
            message_menu_item_focuses: (0..16).map(|_| cx.focus_handle().tab_stop(true)).collect(),
            message_menu_item_count: 0,
            message_bounds: Rc::new(RefCell::new(HashMap::new())),
            focused_message: None,
            focus_message_row: false,
            focus_message_menu: false,
            download_pending: HashSet::new(),
            download_paths: HashMap::new(),
            download_errors: HashMap::new(),
            quick_switcher,
            quick_search: None,
            pending_search_jump: None,
            next_search_request: 0,
            read_marker_rollbacks: HashMap::new(),
            conversation_menu: None,
            focus_conversation_menu: false,
            conversation_mark_focus: cx.focus_handle(),
            drafts,
            draft_save_due: None,
            draft_observed: None,
            pending_drafts: HashMap::new(),
            inline_autocomplete: None,
            focus_composer: false,
            voice: VoiceBar::new(audio_settings.push_to_talk),
            screen_watch_focus: cx.focus_handle().tab_stop(true),
            screen_stop_focus: cx.focus_handle().tab_stop(true),
            screen_return_to: None,
            screen_picker: None,
            native_screen_picker: crate::screen_capture::uses_native_picker(),
            restore_screen_share_focus: false,
            screen_share_focus: cx.focus_handle().tab_stop(true),
            screen_picker_focus: cx.focus_handle().tab_stop(true),
            focus_screen_picker: false,
            screen_zoom: screen_viewer::ScreenZoom::Fit,
            screen_scroll: ScrollHandle::new(),
            screen_viewer_fullscreen: false,
            settings_button_focus: cx.focus_handle().tab_stop(true),
            call_devices: None,
            device_rejoin_warning: None,
            call_device_menu: None,
            focus_call_device_button: None,
            voice_input_device_focus: cx.focus_handle().tab_stop(true),
            voice_output_device_focus: cx.focus_handle().tab_stop(true),
            capture_voice_shortcut: None,
            shortcut_error: None,
            // Smoke-test aid: VOICE_GPUI_OPEN_SETTINGS=1 opens Settings
            // (Audio tab); =account, =notifications or =server opens that
            // section; VOICE_GPUI_OPEN_DMS=1 opens the top-level DM view.
            show_settings: open_settings.is_some(),
            settings_section: match open_settings.as_deref() {
                Some("account") => SettingsSection::Account,
                Some("notifications") => SettingsSection::Notifications,
                Some("shortcuts") => SettingsSection::Shortcuts,
                Some("server") => SettingsSection::Server,
                _ => SettingsSection::Audio,
            },
            settings_focus: cx.focus_handle(),
            settings_return_focus: None,
            settings_scroll: ScrollHandle::new(),
            focus_settings: open_settings.is_some(),
            sign_out_confirm: None,
            sign_out_pending: None,
            sign_out_error: None,
            leave_confirm: None,
            leave_pending: None,
            leave_error: None,
            admin_remove_confirm: None,
            audio_settings,
            audio_load_failed,
            audio_save_failed: false,
            device_lists: if open_settings.is_some() {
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
            thumbnails: HashMap::new(),
            thumbnail_pending: HashSet::new(),
            thumbnail_failed: HashSet::new(),
            appearance_error: None,
            appearance_notice: None,
            appearance_success: None,
            appearance_busy: None,
            appearance_picking: None,
            theme_accent,
            theme_background,
            theme_surface,
            theme_text,
            notifications,
            last_notification_permission,
            dm_notification_last: HashMap::new(),
            app_active: true,
            last_badge_state: None,
            notification_save_error: None,
            profile_dir,
            legacy_dm_reads,
            legacy_channel_reads,
            read_migrations_sent: HashSet::new(),
            pending_reply: None,
            pending_mentions: Vec::new(),
            mention_picker_open: false,
            emote_picker_open: false,
            emote_search,
            focus_emote_search: false,
            staged_attachments: Vec::new(),
            attachment_error: None,
            attachment_picking: false,
            attachment_pick_serial: 0,
            attachment_ingest_serial: 0,
            attachment_drop_hovered: false,
            media_images: HashMap::new(),
            media_image_failed: HashSet::new(),
            media_audio_bytes: HashMap::new(),
            media_audio_volumes: HashMap::new(),
            media_pending: HashSet::new(),
            media_errors: HashMap::new(),
            audio_playback: None,
            audio_requested: None,
            video_playbacks: HashMap::new(),
            inline_video: None,
            video_requested: None,
            audio_starter: media::start_inline_audio,
            video_opener: media::open_video_file,
            highlight_message: None,
            highlight_since: Instant::now(),
            dm_filter: None,
            dm_view: open_dms,
            dm_picker_open: false,
            member_gains,
            gain_menu: None,
            gain_error: None,
            update_config,
            update_status,
            update_auto_checked: false,
            update_serial: 0,
            release_config,
            release_manifest,
            release_manifest_error,
            release_manifest_loading: false,
            release_manifest_auto_checked: false,
            release_manifest_serial: 0,
            compatibility_actions: HashMap::new(),
            composer_non_empty: false,
        };
        state.sync_theme_form(cx);
        cx.on_release(Self::clear_screen_session).detach();
        let entity = cx.entity();
        cx.on_system_notification_response(move |response, app| {
            if let Some(request) = focus_request_from_response(&response) {
                app.activate(true);
                let _ = entity.update(app, |state, cx| {
                    state.navigate_to_notification(request, cx);
                });
            }
        });
        state
    }

    fn maybe_auto_check_release_manifest(&mut self, cx: &mut Context<Self>) {
        if self.release_manifest_auto_checked {
            return;
        }
        self.release_manifest_auto_checked = true;
        if self.release_config.is_some() {
            self.start_release_manifest_check(cx);
        }
    }

    fn start_release_manifest_check(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.release_config.clone() else {
            return;
        };
        if self.release_manifest_loading {
            return;
        }
        self.release_manifest_serial += 1;
        let serial = self.release_manifest_serial;
        self.release_manifest_loading = true;
        self.release_manifest_error = None;
        cx.notify();
        let (sender, receiver) = futures_channel::oneshot::channel();
        let _ = std::thread::Builder::new()
            .name("voice-release-manifest".into())
            .spawn(move || {
                let _ = sender.send(update::fetch_release_manifest(
                    &config,
                    update::RELEASE_MANIFEST_TIMEOUT,
                ));
            });
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .unwrap_or_else(|_| Err("The release manifest check stopped.".to_owned()));
            let _ = this.update(cx, |state, cx| {
                if state.release_manifest_serial != serial {
                    return;
                }
                state.release_manifest_loading = false;
                match result {
                    Ok(manifest) => {
                        let _ = update::save_cached_release_manifest(&state.profile_dir, &manifest);
                        state.release_manifest = Some(manifest);
                        state.release_manifest_error = None;
                    }
                    Err(error) => {
                        state.release_manifest_error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn maybe_auto_check_update(&mut self, cx: &mut Context<Self>) {
        if self.update_auto_checked {
            return;
        }
        self.update_auto_checked = true;
        if matches!(self.update_status, UpdateUi::Idle) {
            self.start_update_check(cx);
        }
    }

    fn start_update_check(&mut self, cx: &mut Context<Self>) {
        let Some(config) = self.update_config.clone() else {
            return;
        };
        if matches!(
            self.update_status,
            UpdateUi::Checking
                | UpdateUi::Downloading(_)
                | UpdateUi::Ready { .. }
                | UpdateUi::Restarting
        ) {
            return;
        }
        self.update_serial += 1;
        let serial = self.update_serial;
        self.update_status = UpdateUi::Checking;
        cx.notify();
        let current = update::current_version().to_owned();
        let (sender, receiver) = futures_channel::oneshot::channel();
        let _ = std::thread::Builder::new()
            .name("voice-update-check".into())
            .spawn(move || {
                let _ = sender.send(update::check_for_update(&config, &current));
            });
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .unwrap_or_else(|_| Err("The update check stopped.".to_owned()));
            let _ = this.update(cx, |state, cx| {
                if state.update_serial != serial {
                    return;
                }
                match result {
                    Ok(None) => {
                        state.update_status = UpdateUi::UpToDate;
                        cx.notify();
                    }
                    Ok(Some(available)) => {
                        state.update_status = UpdateUi::Downloading(available.clone());
                        state.start_update_download(available, serial, cx);
                    }
                    Err(error) => {
                        state.update_status = UpdateUi::Failed(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn start_update_download(
        &mut self,
        available: update::AvailableUpdate,
        serial: u64,
        cx: &mut Context<Self>,
    ) {
        let staging_dir = self.profile_dir.join("updates");
        let download = available.clone();
        let (sender, receiver) = futures_channel::oneshot::channel();
        let _ = std::thread::Builder::new()
            .name("voice-update-download".into())
            .spawn(move || {
                let _ = sender.send(update::download_update(&download, &staging_dir));
            });
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .unwrap_or_else(|_| Err("The update download stopped.".to_owned()));
            let _ = this.update(cx, |state, cx| {
                if state.update_serial != serial {
                    return;
                }
                match result {
                    Ok(staged) => {
                        state.update_status = UpdateUi::Ready {
                            update: available,
                            staged,
                        };
                    }
                    Err(error) => state.update_status = UpdateUi::Failed(error),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn begin_update_restart(&mut self, cx: &mut Context<Self>) -> bool {
        if self.voice.target().is_some() || !matches!(self.update_status, UpdateUi::Ready { .. }) {
            return false;
        }
        self.update_status = UpdateUi::Restarting;
        cx.notify();
        true
    }

    fn apply_update_and_restart(
        &mut self,
        available: update::AvailableUpdate,
        staged: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if !self.begin_update_restart(cx) {
            return;
        }
        let Ok(executable) = std::env::current_exe() else {
            self.update_status =
                UpdateUi::Failed("Could not locate the running client to update it.".to_owned());
            cx.notify();
            return;
        };
        let target = update::detect_target(&executable);
        let serial = self.update_serial;
        let asset = available.asset.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let installed = update::install_staged(&target, &asset, &staged)?;
                    update::schedule_relaunch(&installed)?;
                    Ok::<(), String>(())
                })
                .await;
            let _ = this.update(cx, |state, cx| {
                if state.update_serial != serial {
                    return;
                }
                match result {
                    Ok(()) => {
                        state.update_status = UpdateUi::Restarting;
                        cx.notify();
                        cx.quit();
                    }
                    Err(error) => {
                        state.update_status = UpdateUi::Failed(error);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn draft_key(origin: &Origin, channel_id: &str) -> String {
        format!("{}|{}", origin.as_str(), channel_id)
    }

    fn dm_draft_key(origin: &Origin, conversation_id: &str) -> String {
        format!("{}|dm|{}", origin.as_str(), conversation_id)
    }

    fn draft_key_for_active(&self) -> Option<String> {
        let index = self.selected?;
        let server = self.servers.get(index)?;
        if let Some(open) = server.chat.direct.open.as_ref() {
            if server.chat.direct.list_loaded
                && !server
                    .chat
                    .direct
                    .conversations
                    .iter()
                    .any(|conversation| conversation.id == open.conversation_id)
            {
                return None;
            }
            return Some(Self::dm_draft_key(&server.origin, &open.conversation_id));
        }
        if self.dm_view {
            return None;
        }
        let conversation = server.chat.conversation.as_ref()?;
        if !server.channels.is_empty()
            && !server
                .channels
                .iter()
                .any(|channel| channel.id == conversation.channel_id)
        {
            return None;
        }
        Some(Self::draft_key(&server.origin, &conversation.channel_id))
    }

    fn schedule_draft_save(&mut self) {
        if !self.profile_dir.as_os_str().is_empty() {
            self.draft_save_due = Some(Instant::now() + DRAFT_SAVE_DEBOUNCE);
        }
    }

    fn note_draft_content(&mut self, content: String) {
        if self.profile_dir.as_os_str().is_empty() {
            return;
        }
        if !content.is_empty()
            && let Some(key) = self.draft_key_for_active()
        {
            self.pending_drafts.remove(&key);
        }
        let state = (self.draft_key_for_active(), content);
        if self.draft_observed.as_ref() != Some(&state) {
            self.draft_observed = Some(state);
            self.schedule_draft_save();
        }
    }

    fn draft_snapshot(&self, current: &str) -> HashMap<String, String> {
        let mut snapshot = self.drafts.clone();
        if let Some(key) = self.draft_key_for_active() {
            if current.is_empty() {
                snapshot.remove(&key);
            } else {
                snapshot.insert(key, current.to_owned());
            }
        }
        for (key, (_, body)) in &self.pending_drafts {
            snapshot.entry(key.clone()).or_insert_with(|| body.clone());
        }
        snapshot.retain(|_, value| !value.is_empty());
        snapshot
    }

    fn flush_drafts(&mut self, cx: &mut Context<Self>) {
        if self.profile_dir.as_os_str().is_empty() {
            self.draft_save_due = None;
            return;
        }
        let current = self.composer.read(cx).content.clone();
        let snapshot = self.draft_snapshot(&current);
        if save_drafts(&self.profile_dir, &snapshot).is_ok() {
            self.draft_save_due = None;
        } else {
            self.draft_save_due = Some(Instant::now() + DRAFT_SAVE_DEBOUNCE);
        }
    }

    fn prune_channel_drafts(&mut self, origin: &Origin, channels: &[Channel]) {
        let origin = origin.as_str();
        let valid: HashSet<&str> = channels.iter().map(|channel| channel.id.as_str()).collect();
        let before_drafts = self.drafts.len();
        let before_pending = self.pending_drafts.len();
        self.drafts.retain(|key, _| {
            let Some((key_origin, DraftTarget::Channel(channel_id))) = parse_draft_key(key) else {
                return true;
            };
            key_origin != origin || valid.contains(channel_id)
        });
        self.pending_drafts.retain(|key, _| {
            let Some((key_origin, DraftTarget::Channel(channel_id))) = parse_draft_key(key) else {
                return true;
            };
            key_origin != origin || valid.contains(channel_id)
        });
        if self.drafts.len() != before_drafts || self.pending_drafts.len() != before_pending {
            self.schedule_draft_save();
        }
    }

    fn prune_direct_drafts(&mut self, origin: &Origin, conversations: &[DirectConversation]) {
        let origin = origin.as_str();
        let valid: HashSet<&str> = conversations
            .iter()
            .map(|conversation| conversation.id.as_str())
            .collect();
        let before_drafts = self.drafts.len();
        let before_pending = self.pending_drafts.len();
        self.drafts.retain(|key, _| {
            let Some((key_origin, DraftTarget::Direct(conversation_id))) = parse_draft_key(key)
            else {
                return true;
            };
            key_origin != origin || valid.contains(conversation_id)
        });
        self.pending_drafts.retain(|key, _| {
            let Some((key_origin, DraftTarget::Direct(conversation_id))) = parse_draft_key(key)
            else {
                return true;
            };
            key_origin != origin || valid.contains(conversation_id)
        });
        if self.drafts.len() != before_drafts || self.pending_drafts.len() != before_pending {
            self.schedule_draft_save();
        }
    }

    fn prune_origin_drafts(&mut self, origin: &Origin) {
        let origin = origin.as_str();
        let before_drafts = self.drafts.len();
        let before_pending = self.pending_drafts.len();
        self.drafts.retain(|key, _| {
            parse_draft_key(key).is_some_and(|(key_origin, _)| key_origin != origin)
        });
        self.pending_drafts.retain(|key, _| {
            parse_draft_key(key).is_some_and(|(key_origin, _)| key_origin != origin)
        });
        if self.drafts.len() != before_drafts || self.pending_drafts.len() != before_pending {
            self.schedule_draft_save();
        }
    }

    fn prune_missing_server_drafts(&mut self, origins: &[Origin]) {
        let known: HashSet<&str> = origins.iter().map(|origin| origin.as_str()).collect();
        let before_drafts = self.drafts.len();
        let before_pending = self.pending_drafts.len();
        self.drafts.retain(|key, _| {
            parse_draft_key(key).is_some_and(|(origin, _)| known.contains(origin))
        });
        self.pending_drafts.retain(|key, _| {
            parse_draft_key(key).is_some_and(|(origin, _)| known.contains(origin))
        });
        if self.drafts.len() != before_drafts || self.pending_drafts.len() != before_pending {
            self.schedule_draft_save();
        }
    }

    fn dm_read_key(origin: &Origin, conversation_id: &str) -> String {
        format!("{}|dm|{}", origin.as_str(), conversation_id)
    }

    fn channel_read_key(origin: &Origin, channel_id: &str) -> String {
        format!("{}|channel|{}", origin.as_str(), channel_id)
    }

    fn migration_key(origin: &Origin, kind: &str, id: &str) -> String {
        format!("{kind}|{}|{id}", origin.as_str())
    }

    fn clear_legacy_channel_read(&mut self, key: &str) {
        if self.legacy_channel_reads.remove(key).is_none() {
            return;
        }
        if self.profile_dir.as_os_str().is_empty() {
            return;
        }
        let path = self.profile_dir.join("channel-reads.json");
        if self.legacy_channel_reads.is_empty() {
            let _ = std::fs::remove_file(path);
        } else if let Ok(bytes) = serde_json::to_vec(&self.legacy_channel_reads) {
            let _ = std::fs::write(path, bytes);
        }
    }

    fn clear_legacy_dm_read(&mut self, key: &str) {
        if self.legacy_dm_reads.remove(key).is_none() {
            return;
        }
        if self.profile_dir.as_os_str().is_empty() {
            return;
        }
        let path = self.profile_dir.join("dm-reads.json");
        if self.legacy_dm_reads.is_empty() {
            let _ = std::fs::remove_file(path);
        } else if let Ok(bytes) = serde_json::to_vec(&self.legacy_dm_reads) {
            let _ = std::fs::write(path, bytes);
        }
    }

    fn send_channel_mark_read(
        &mut self,
        index: usize,
        channel_id: &str,
        message_id: Option<i64>,
    ) -> bool {
        let Some(server) = self.servers.get_mut(index) else {
            return false;
        };
        let Conn::Online(epoch) = server.chat.connection else {
            return false;
        };
        let _ = self.commands.send(Command::Text(
            server.origin.clone(),
            server.generation,
            text::Command::Request {
                epoch,
                request: TextRequest::MarkRead {
                    channel_id: channel_id.to_owned(),
                    message_id,
                },
            },
        ));
        true
    }

    fn send_direct_mark_read(
        &mut self,
        index: usize,
        conversation_id: &str,
        message_id: Option<i64>,
    ) -> bool {
        let Some(server) = self.servers.get_mut(index) else {
            return false;
        };
        let Conn::Online(epoch) = server.chat.connection else {
            return false;
        };
        let _ = self.commands.send(Command::Text(
            server.origin.clone(),
            server.generation,
            text::Command::Request {
                epoch,
                request: TextRequest::DirectMarkRead {
                    conversation_id: conversation_id.to_owned(),
                    message_id,
                },
            },
        ));
        true
    }

    fn send_channel_mark_unread(
        &mut self,
        index: usize,
        channel_id: &str,
        message_id: i64,
    ) -> bool {
        let Some(server) = self.servers.get_mut(index) else {
            return false;
        };
        let Conn::Online(epoch) = server.chat.connection else {
            return false;
        };
        let _ = self.commands.send(Command::Text(
            server.origin.clone(),
            server.generation,
            text::Command::Request {
                epoch,
                request: TextRequest::MarkUnread {
                    channel_id: channel_id.to_owned(),
                    message_id,
                },
            },
        ));
        true
    }

    fn send_direct_mark_unread(
        &mut self,
        index: usize,
        conversation_id: &str,
        message_id: i64,
    ) -> bool {
        let Some(server) = self.servers.get_mut(index) else {
            return false;
        };
        let Conn::Online(epoch) = server.chat.connection else {
            return false;
        };
        let _ = self.commands.send(Command::Text(
            server.origin.clone(),
            server.generation,
            text::Command::Request {
                epoch,
                request: TextRequest::DirectMarkUnread {
                    conversation_id: conversation_id.to_owned(),
                    message_id,
                },
            },
        ));
        true
    }

    fn read_rollback_key(origin: &Origin, kind: &str, id: &str) -> String {
        format!("{}|{kind}|{id}", origin.as_str())
    }

    fn mark_channel_conversation_read(
        &mut self,
        index: usize,
        channel_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(server) = self.servers.get(index) else {
            return false;
        };
        let Some(summary) = server.chat.channel_summaries.get(channel_id).cloned() else {
            return false;
        };
        let message_id = summary.latest_message_id.or(summary.last_read_message_id);
        if !self.send_channel_mark_read(index, channel_id, message_id) {
            return false;
        }
        let key = Self::read_rollback_key(&self.servers[index].origin, "channel", channel_id);
        self.read_marker_rollbacks
            .insert(key, ReadMarkerRollback::Channel(summary));
        if let Some(summary) = self.servers[index]
            .chat
            .channel_summaries
            .get_mut(channel_id)
        {
            if let Some(message_id) = message_id {
                summary.last_read_message_id = Some(message_id);
            }
            summary.unread_count = 0;
            summary.mention_count = 0;
            summary.latest_mention_id = None;
        }
        cx.notify();
        true
    }

    fn mark_channel_conversation_unread(
        &mut self,
        index: usize,
        channel_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(summary) = self
            .servers
            .get(index)
            .and_then(|server| server.chat.channel_summaries.get(channel_id))
            .cloned()
        else {
            return false;
        };
        let Some(message_id) = summary.latest_message_id else {
            return false;
        };
        if !self.send_channel_mark_unread(index, channel_id, message_id) {
            return false;
        }
        let key = Self::read_rollback_key(&self.servers[index].origin, "channel", channel_id);
        self.read_marker_rollbacks
            .insert(key, ReadMarkerRollback::Channel(summary));
        if let Some(summary) = self.servers[index]
            .chat
            .channel_summaries
            .get_mut(channel_id)
        {
            summary.unread_count = summary.unread_count.max(1);
        }
        cx.notify();
        true
    }

    fn mark_direct_conversation_read(
        &mut self,
        index: usize,
        conversation_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(server) = self.servers.get(index) else {
            return false;
        };
        if !matches!(server.chat.connection, Conn::Online(_)) {
            return false;
        }
        let Some(conversation) = server
            .chat
            .direct
            .conversations
            .iter()
            .find(|conversation| conversation.id == conversation_id)
            .cloned()
        else {
            return false;
        };
        if !conversation.available {
            return false;
        }
        let message_id = conversation.last_message.as_ref().map(|message| message.id);
        if !self.send_direct_mark_read(index, conversation_id, message_id) {
            return false;
        }
        let key = Self::read_rollback_key(&self.servers[index].origin, "direct", conversation_id);
        self.read_marker_rollbacks
            .insert(key, ReadMarkerRollback::Direct(conversation));
        if let Some(conversation) = self.servers[index]
            .chat
            .direct
            .conversations
            .iter_mut()
            .find(|conversation| conversation.id == conversation_id)
        {
            if message_id.is_some() {
                conversation.last_read_message_id = message_id;
            }
            conversation.unread_count = 0;
            conversation.mention_count = 0;
        }
        cx.notify();
        true
    }

    fn mark_direct_conversation_unread(
        &mut self,
        index: usize,
        conversation_id: &str,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(conversation) = self
            .servers
            .get(index)
            .and_then(|server| {
                server
                    .chat
                    .direct
                    .conversations
                    .iter()
                    .find(|conversation| conversation.id == conversation_id)
            })
            .cloned()
        else {
            return false;
        };
        if !conversation.available {
            return false;
        }
        let Some(message_id) = conversation.last_message.as_ref().map(|message| message.id) else {
            return false;
        };
        if !self.send_direct_mark_unread(index, conversation_id, message_id) {
            return false;
        }
        let key = Self::read_rollback_key(&self.servers[index].origin, "direct", conversation_id);
        self.read_marker_rollbacks
            .insert(key, ReadMarkerRollback::Direct(conversation));
        if let Some(conversation) = self.servers[index]
            .chat
            .direct
            .conversations
            .iter_mut()
            .find(|conversation| conversation.id == conversation_id)
        {
            conversation.unread_count = conversation.unread_count.max(1);
        }
        cx.notify();
        true
    }

    fn migrate_channel_reads(&mut self, index: usize) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        let origin = server.origin.clone();
        let settled: Vec<String> = server
            .chat
            .channel_summaries
            .iter()
            .filter(|(_, summary)| summary.last_read_message_id.is_some())
            .map(|(channel_id, _)| channel_id.clone())
            .collect();
        let pending: Vec<(String, i64)> = server
            .chat
            .channel_summaries
            .iter()
            .filter(|(_, summary)| summary.last_read_message_id.is_none())
            .filter_map(|(channel_id, _)| {
                self.legacy_channel_reads
                    .get(&Self::channel_read_key(&origin, channel_id))
                    .filter(|&&message_id| message_id > 0)
                    .map(|&message_id| (channel_id.clone(), message_id))
            })
            .collect();
        for channel_id in settled {
            self.clear_legacy_channel_read(&Self::channel_read_key(&origin, &channel_id));
            self.read_migrations_sent
                .remove(&Self::migration_key(&origin, "channel", &channel_id));
        }
        for (channel_id, message_id) in pending {
            let key = Self::migration_key(&origin, "channel", &channel_id);
            if self.read_migrations_sent.contains(&key) {
                continue;
            }
            if self.send_channel_mark_read(index, &channel_id, Some(message_id)) {
                self.read_migrations_sent.insert(key);
            }
        }
    }

    fn migrate_dm_reads(&mut self, index: usize) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        let origin = server.origin.clone();
        let settled: Vec<String> = server
            .chat
            .direct
            .conversations
            .iter()
            .filter(|conversation| conversation.last_read_message_id.is_some())
            .map(|conversation| conversation.id.clone())
            .collect();
        let pending: Vec<(String, Option<(i64, Option<i64>)>)> = server
            .chat
            .direct
            .conversations
            .iter()
            .filter(|conversation| conversation.last_read_message_id.is_none())
            .filter_map(|conversation| {
                self.legacy_dm_reads
                    .get(&Self::dm_read_key(&origin, &conversation.id))?;
                let last = conversation.last_message.as_ref();
                Some((
                    conversation.id.clone(),
                    last.map(|message| (message.id, message.sent_at_unix_ms)),
                ))
            })
            .collect();
        for conversation_id in settled {
            self.clear_legacy_dm_read(&Self::dm_read_key(&origin, &conversation_id));
            self.read_migrations_sent
                .remove(&Self::migration_key(&origin, "dm", &conversation_id));
        }
        for (conversation_id, last) in pending {
            let key = Self::migration_key(&origin, "dm", &conversation_id);
            if self.read_migrations_sent.contains(&key) {
                continue;
            }
            let Some((message_id, sent_at)) = last else {
                self.clear_legacy_dm_read(&Self::dm_read_key(&origin, &conversation_id));
                continue;
            };
            let local = self
                .legacy_dm_reads
                .get(&Self::dm_read_key(&origin, &conversation_id))
                .copied()
                .unwrap_or(i64::MIN);
            if sent_at.is_some_and(|sent_at| local >= sent_at) {
                if self.send_direct_mark_read(index, &conversation_id, Some(message_id)) {
                    self.read_migrations_sent.insert(key);
                }
            } else if let Some(server) = self.servers.get_mut(index) {
                let Conn::Online(epoch) = server.chat.connection else {
                    continue;
                };
                server.chat.expected.push_back(Expected::MigrationHistory {
                    conversation_id: conversation_id.clone(),
                });
                let _ = self.commands.send(Command::Text(
                    server.origin.clone(),
                    server.generation,
                    text::Command::Request {
                        epoch,
                        request: TextRequest::DirectRead {
                            conversation_id,
                            before: None,
                        },
                    },
                ));
                self.read_migrations_sent.insert(key);
            }
        }
    }

    fn migrate_dm_messages(
        &mut self,
        index: usize,
        conversation_id: &str,
        messages: &[DirectMessage],
        has_more: bool,
    ) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        let origin = server.origin.clone();
        let key = Self::dm_read_key(&origin, conversation_id);
        let Some(&local) = self.legacy_dm_reads.get(&key) else {
            return;
        };
        if server
            .chat
            .direct
            .conversations
            .iter()
            .find(|conversation| conversation.id == conversation_id)
            .is_some_and(|conversation| conversation.last_read_message_id.is_some())
        {
            self.clear_legacy_dm_read(&key);
            return;
        }
        let read_through = messages
            .iter()
            .filter(|message| message.sent_at_unix_ms.is_some_and(|sent| sent <= local))
            .map(|message| message.id)
            .max();
        if let Some(message_id) = read_through {
            if self.send_direct_mark_read(index, conversation_id, Some(message_id)) {
                self.read_migrations_sent.insert(Self::migration_key(
                    &origin,
                    "dm",
                    conversation_id,
                ));
            }
            return;
        }
        let oldest = messages.first().map(|message| message.id);
        if has_more
            && let Some(server) = self.servers.get_mut(index)
            && let Conn::Online(epoch) = server.chat.connection
        {
            server.chat.expected.push_back(Expected::MigrationHistory {
                conversation_id: conversation_id.to_owned(),
            });
            let _ = self.commands.send(Command::Text(
                server.origin.clone(),
                server.generation,
                text::Command::Request {
                    epoch,
                    request: TextRequest::DirectRead {
                        conversation_id: conversation_id.to_owned(),
                        before: oldest,
                    },
                },
            ));
        } else {
            self.clear_legacy_dm_read(&key);
            self.read_migrations_sent
                .remove(&Self::migration_key(&origin, "dm", conversation_id));
        }
    }

    fn migrate_dm_from_open_history(&mut self, index: usize, conversation_id: &str) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        let Some(open) = server.chat.direct.open.as_ref() else {
            return;
        };
        if !open.loaded || open.conversation_id != conversation_id {
            return;
        }
        let messages: Vec<DirectMessage> = open
            .messages
            .values()
            .map(|visible| visible.message.clone())
            .collect();
        self.migrate_dm_messages(index, conversation_id, &messages, open.has_more);
    }

    fn channel_marker(&self, index: usize, channel_id: &str) -> Option<ChannelMarker> {
        let server = self.servers.get(index)?;
        let summary = server.chat.channel_summaries.get(channel_id)?;
        if summary.mention_count > 0 {
            Some(ChannelMarker::Mention)
        } else if summary.unread_count > 0 {
            Some(ChannelMarker::Unread)
        } else {
            None
        }
    }

    fn current_attachment_target(&self) -> Option<(usize, Origin, UploadTarget)> {
        if self.editing.is_some() {
            return None;
        }
        let index = self.selected?;
        let server = self.servers.get(index)?;
        if server.signed_out
            || server.removed.is_some()
            || server.unavailable.is_some()
            || server.membership.is_none()
        {
            return None;
        }
        if let Some(open) = server.chat.direct.open.as_ref() {
            if !self.direct_available(index) {
                return None;
            }
            return Some((
                index,
                server.origin.clone(),
                UploadTarget::Direct(open.conversation_id.clone()),
            ));
        }
        let channel_id = server.chat.conversation.as_ref()?.channel_id.clone();
        if server
            .channels
            .iter()
            .find(|channel| channel.id == channel_id)
            .is_none_or(|channel| channel.archived)
        {
            return None;
        }
        Some((
            index,
            server.origin.clone(),
            UploadTarget::Channel(channel_id),
        ))
    }

    fn attachment_unavailable_message(&self) -> &'static str {
        if self
            .selected
            .and_then(|index| self.servers.get(index))
            .is_some_and(|server| {
                server.chat.direct.open.is_none() && server.selected_channel_archived()
            })
        {
            "Archived channels are read-only."
        } else {
            "Attachments are unavailable here."
        }
    }

    fn stage_attachment(&mut self, name: String, bytes: Vec<u8>) -> bool {
        let Some((index, _, _)) = self.current_attachment_target() else {
            self.attachment_error = Some(self.attachment_unavailable_message().to_owned());
            return false;
        };
        if self.staged_attachments.len() >= MAX_MESSAGE_ATTACHMENTS {
            self.attachment_error = Some("Attach at most four files per message.".to_owned());
            return false;
        }
        if bytes.is_empty() {
            self.attachment_error = Some("The selected file is empty.".to_owned());
            return false;
        }
        let limit = self.servers[index].upload_max_bytes;
        if bytes.len() as u64 > limit {
            self.attachment_error = Some(format!(
                "That file is too large ({} limit).",
                media::format_size(limit)
            ));
            return false;
        }
        let name = attachment_display_name(&name);
        let content_type = media::attachment_content_type(&name, &bytes).to_owned();
        self.staged_attachments.push(StagedAttachment {
            id: Uuid::new_v4().to_string(),
            name,
            content_type,
            bytes,
        });
        self.attachment_error = None;
        true
    }

    fn remove_staged_attachment(&mut self, id: &str) {
        self.staged_attachments.retain(|staged| staged.id != id);
        if self.staged_attachments.is_empty() {
            self.attachment_error = None;
        }
    }

    fn paste_image(&mut self, image: Image, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            if self.reject_attachment_paste() {
                cx.notify();
            }
            return;
        }
        let extension = match image.format {
            ImageFormat::Png => "png",
            ImageFormat::Jpeg => "jpg",
            ImageFormat::Webp => "webp",
            _ => {
                self.attachment_error =
                    Some("Clipboard image format is not supported. Use PNG, JPEG or WebP.".into());
                cx.notify();
                return;
            }
        };
        self.stage_attachment(format!("pasted-image.{extension}"), image.bytes);
        cx.notify();
    }

    fn ingest_attachment_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        if self.editing.is_some() {
            if self.reject_attachment_paste() {
                cx.notify();
            }
            return;
        }
        let Some((index, origin, target)) = self.current_attachment_target() else {
            self.attachment_error = Some(self.attachment_unavailable_message().to_owned());
            cx.notify();
            return;
        };
        if self.staged_attachments.len() >= MAX_MESSAGE_ATTACHMENTS {
            self.attachment_error = Some("Attach at most four files per message.".to_owned());
            cx.notify();
            return;
        }
        let capacity = MAX_MESSAGE_ATTACHMENTS - self.staged_attachments.len();
        let too_many = paths.len() > capacity;
        let paths: Vec<PathBuf> = paths.into_iter().take(capacity).collect();
        let max_bytes = self.servers[index].upload_max_bytes;
        let serial = self.attachment_ingest_serial.wrapping_add(1);
        self.attachment_ingest_serial = serial;
        self.attachment_error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let outcomes = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| {
                            let name = media::attachment_file_name(&path);
                            media::read_attachment_file(&path, max_bytes).map(|bytes| (name, bytes))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |state, cx| {
                if state.attachment_ingest_serial != serial {
                    return;
                }
                if state.current_attachment_target().is_none_or(
                    |(_, current_origin, current_target)| {
                        current_origin != origin || current_target != target
                    },
                ) {
                    state.attachment_error =
                        Some(state.attachment_unavailable_message().to_owned());
                    cx.notify();
                    return;
                }
                for outcome in outcomes {
                    match outcome {
                        Ok((name, bytes)) => {
                            if !state.stage_attachment(name, bytes) {
                                break;
                            }
                        }
                        Err(message) => {
                            state.attachment_error = Some(message);
                            break;
                        }
                    }
                }
                if too_many && state.attachment_error.is_none() {
                    state.attachment_error =
                        Some("Attach at most four files per message.".to_owned());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pick_attachments(&mut self, cx: &mut Context<Self>) {
        if self.attachment_picking {
            return;
        }
        let Some((index, origin, target)) = self.current_attachment_target() else {
            self.attachment_error = Some("Attachments are unavailable here.".to_owned());
            cx.notify();
            return;
        };
        if self.staged_attachments.len() >= MAX_MESSAGE_ATTACHMENTS {
            self.attachment_error = Some("Attach at most four files per message.".to_owned());
            cx.notify();
            return;
        }
        let capacity = MAX_MESSAGE_ATTACHMENTS - self.staged_attachments.len();
        let max_bytes = self.servers[index].upload_max_bytes;
        let serial = self.attachment_pick_serial;
        self.attachment_picking = true;
        self.attachment_error = None;
        cx.notify();
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        cx.spawn(async move |this, cx| {
            let selected = match receiver.await {
                Ok(Ok(Some(paths))) => paths,
                _ => Vec::new(),
            };
            if selected.is_empty() {
                let _ = this.update(cx, |state, cx| {
                    if state.attachment_pick_serial == serial {
                        state.attachment_picking = false;
                        cx.notify();
                    }
                });
                return;
            }
            let too_many = selected.len() > capacity;
            let paths: Vec<PathBuf> = selected.into_iter().take(capacity).collect();
            let outcomes = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| {
                            let name = media::attachment_file_name(&path);
                            media::read_attachment_file(&path, max_bytes).map(|bytes| (name, bytes))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |state, cx| {
                if state.attachment_pick_serial != serial {
                    return;
                }
                state.attachment_picking = false;
                if state.current_attachment_target().is_none_or(
                    |(_, current_origin, current_target)| {
                        current_origin != origin || current_target != target
                    },
                ) {
                    state.attachment_error = Some("Attachments are unavailable here.".to_owned());
                    cx.notify();
                    return;
                }
                for outcome in outcomes {
                    match outcome {
                        Ok((name, bytes)) => {
                            if !state.stage_attachment(name, bytes) {
                                break;
                            }
                        }
                        Err(message) => {
                            state.attachment_error = Some(message);
                            break;
                        }
                    }
                }
                if too_many && state.attachment_error.is_none() {
                    state.attachment_error =
                        Some("Attach at most four files per message.".to_owned());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn attachment_is_live(&self, origin: &Origin, id: &str) -> bool {
        self.live_attachment_keys()
            .contains(&attachment_media_key(origin, id))
    }

    fn live_attachment_keys(&self) -> HashSet<String> {
        let mut keys = HashSet::new();
        let Some(server) = self.selected.and_then(|index| self.servers.get(index)) else {
            return keys;
        };
        let mut collect = |attachments: &[Attachment]| {
            for attachment in attachments {
                keys.insert(attachment_media_key(&server.origin, &attachment.id));
            }
        };
        if self.dm_view {
            if let Some(open) = &server.chat.direct.open {
                for visible in open.messages.values() {
                    collect(&visible.message.attachments);
                }
            }
        } else {
            if let Some(conversation) = &server.chat.conversation {
                for visible in conversation.messages.values() {
                    collect(&visible.message.attachments);
                }
            }
            if let Some(open) = &server.chat.direct.open {
                for visible in open.messages.values() {
                    collect(&visible.message.attachments);
                }
            }
        }
        keys
    }

    fn live_attachment(&self, origin: &Origin, id: &str) -> Option<Attachment> {
        for server in &self.servers {
            if &server.origin != origin {
                continue;
            }
            if let Some(conversation) = &server.chat.conversation {
                for visible in conversation.messages.values() {
                    if let Some(attachment) = visible
                        .message
                        .attachments
                        .iter()
                        .find(|attachment| attachment.id == id)
                    {
                        return Some(attachment.clone());
                    }
                }
            }
            if let Some(open) = &server.chat.direct.open {
                for visible in open.messages.values() {
                    if let Some(attachment) = visible
                        .message
                        .attachments
                        .iter()
                        .find(|attachment| attachment.id == id)
                    {
                        return Some(attachment.clone());
                    }
                }
            }
        }
        None
    }

    fn prune_media_state(&mut self) {
        let live = self.live_attachment_keys();
        self.media_images.retain(|key, _| live.contains(key));
        self.media_image_failed.retain(|key| live.contains(key));
        self.media_audio_bytes.retain(|key, _| live.contains(key));
        self.media_audio_volumes.retain(|key, _| live.contains(key));
        self.media_pending.retain(|key| live.contains(key));
        self.media_errors.retain(|key, _| live.contains(key));
        if self
            .audio_playback
            .as_ref()
            .is_some_and(|active| !live.contains(&active.key))
        {
            if let Some(active) = self.audio_playback.as_ref() {
                active.control.stop();
            }
            self.audio_playback = None;
        }
        if self
            .audio_requested
            .as_ref()
            .is_some_and(|key| !live.contains(key))
        {
            self.audio_requested = None;
        }
        if self.image_modal.as_ref().is_some_and(|modal| {
            !live.contains(&attachment_media_key(&modal.origin, &modal.attachment.id))
        }) {
            self.image_modal = None;
            self.focus_composer = true;
        }
        self.video_playbacks.retain(|key, _| live.contains(key));
        if self
            .inline_video
            .as_ref()
            .is_some_and(|(key, _)| !live.contains(key))
        {
            self.inline_video = None;
        }
        if self
            .video_requested
            .as_ref()
            .is_some_and(|key| !live.contains(key))
        {
            self.video_requested = None;
        }
    }

    fn attachment_rows(&self, origin: &Origin, attachments: &[Attachment]) -> Vec<AttachmentRow> {
        attachments
            .iter()
            .map(|attachment| {
                let key = attachment_media_key(origin, &attachment.id);
                let (audio_playing, audio_paused, audio_position_ms, audio_duration_ms) =
                    match &self.audio_playback {
                        Some(active) if active.key == key => (
                            true,
                            active.paused,
                            Some(active.control.position().as_millis() as u64),
                            active.control.duration().map(|d| d.as_millis() as u64),
                        ),
                        _ => (false, false, None, None),
                    };
                let busy = self.media_pending.contains(&key);
                AttachmentRow {
                    attachment: attachment.clone(),
                    image: self.media_images.get(&key).cloned(),
                    image_failed: self.media_image_failed.contains(&key),
                    download_error: self.download_errors.get(&key).cloned(),
                    audio_busy: busy && attachment.kind == AttachmentKind::Audio,
                    audio_playing,
                    audio_paused,
                    audio_position_ms,
                    audio_duration_ms,
                    audio_volume: self.media_audio_volumes.get(&key).copied().unwrap_or(1.0),
                    video_busy: busy && attachment.kind == AttachmentKind::Video,
                    video_ready: self.video_playbacks.contains_key(&key),
                    inline_video: self
                        .inline_video
                        .as_ref()
                        .filter(|(playing, _)| playing == &key)
                        .map(|(_, view)| view.clone()),
                    error: self.media_errors.get(&key).cloned(),
                }
            })
            .collect()
    }

    fn ensure_attachment_images(&mut self) {
        let mut candidates: Vec<(Origin, Attachment)> = Vec::new();
        let mut seen = HashSet::new();
        if let Some(server) = self.selected.and_then(|index| self.servers.get(index)) {
            let mut collect = |attachment: &Attachment| {
                if attachment.kind == AttachmentKind::Image {
                    let key = attachment_media_key(&server.origin, &attachment.id);
                    if seen.insert(key) {
                        candidates.push((server.origin.clone(), attachment.clone()));
                    }
                }
            };
            if self.dm_view {
                if let Some(open) = &server.chat.direct.open {
                    for visible in open.messages.values() {
                        for attachment in &visible.message.attachments {
                            collect(attachment);
                        }
                    }
                }
            } else {
                if let Some(conversation) = &server.chat.conversation {
                    for visible in conversation.messages.values() {
                        for attachment in &visible.message.attachments {
                            collect(attachment);
                        }
                    }
                }
                if let Some(open) = &server.chat.direct.open {
                    for visible in open.messages.values() {
                        for attachment in &visible.message.attachments {
                            collect(attachment);
                        }
                    }
                }
            }
        }
        for (origin, attachment) in candidates {
            let key = attachment_media_key(&origin, &attachment.id);
            if self.media_images.contains_key(&key)
                || self.media_image_failed.contains(&key)
                || self.media_pending.contains(&key)
            {
                continue;
            }
            if self.media_pending.len() >= MAX_ATTACHMENT_FETCHES {
                break;
            }
            if origin.asset_endpoint(&attachment.url).is_none() {
                self.media_image_failed.insert(key);
                continue;
            }
            self.media_pending.insert(key.clone());
            if self
                .commands
                .send(Command::FetchAttachment {
                    origin,
                    attachment_id: attachment.id,
                    kind: AttachmentKind::Image,
                    url: attachment.url,
                })
                .is_err()
            {
                self.media_pending.remove(&key);
                self.media_image_failed.insert(key);
            }
        }
    }

    fn start_audio_playback(&mut self, key: &str) {
        let Some(bytes) = self.media_audio_bytes.get(key).cloned() else {
            return;
        };
        let volume = self.media_audio_volumes.get(key).copied().unwrap_or(1.0);
        match (self.audio_starter)(bytes, volume) {
            Ok(control) => {
                self.audio_playback = Some(ActiveAudio {
                    key: key.to_owned(),
                    paused: false,
                    control,
                });
                self.media_errors.remove(key);
            }
            Err(message) => {
                self.audio_playback = None;
                self.media_errors.insert(key.to_owned(), message);
            }
        }
    }

    fn toggle_attachment_audio(
        &mut self,
        origin: Origin,
        attachment: Attachment,
        cx: &mut Context<Self>,
    ) {
        if !self.attachment_is_live(&origin, &attachment.id) {
            return;
        }
        let key = attachment_media_key(&origin, &attachment.id);
        self.inline_video = None;
        self.video_requested = None;
        if self
            .audio_playback
            .as_ref()
            .is_some_and(|active| active.key == key && active.control.finished())
        {
            self.audio_playback = None;
        }
        if let Some(active) = self.audio_playback.as_mut() {
            if active.key == key {
                if active.paused {
                    active.control.resume();
                    active.paused = false;
                } else {
                    active.control.pause();
                    active.paused = true;
                }
                cx.notify();
                return;
            }
            active.control.stop();
            self.audio_playback = None;
            self.audio_requested = None;
        }
        self.audio_requested = None;
        if self.media_audio_bytes.contains_key(&key) {
            self.media_errors.remove(&key);
            self.start_audio_playback(&key);
            cx.notify();
            return;
        }
        if self.media_pending.contains(&key) {
            self.audio_requested = Some(key);
            cx.notify();
            return;
        }
        if origin.asset_endpoint(&attachment.url).is_none() {
            self.media_errors
                .insert(key, "That audio URL is not on this server.".to_owned());
            cx.notify();
            return;
        }
        self.media_errors.remove(&key);
        self.audio_requested = Some(key.clone());
        self.media_pending.insert(key.clone());
        if self
            .commands
            .send(Command::FetchAttachment {
                origin,
                attachment_id: attachment.id,
                kind: AttachmentKind::Audio,
                url: attachment.url,
            })
            .is_err()
        {
            self.media_pending.remove(&key);
            self.audio_requested = None;
            self.media_errors
                .insert(key, "The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn seek_attachment_audio(
        &mut self,
        origin: &Origin,
        attachment_id: &str,
        fraction: f32,
        cx: &mut Context<Self>,
    ) {
        let key = attachment_media_key(origin, attachment_id);
        let Some(active) = self.audio_playback.as_mut() else {
            return;
        };
        if active.key != key {
            return;
        }
        let Some(duration) = active.control.duration() else {
            return;
        };
        let millis = duration.as_millis() as f64 * f64::from(fraction.clamp(0.0, 1.0));
        active
            .control
            .seek(Duration::from_millis(millis.round() as u64));
        cx.notify();
    }

    fn set_attachment_audio_volume(
        &mut self,
        origin: &Origin,
        attachment_id: &str,
        fraction: f32,
        cx: &mut Context<Self>,
    ) {
        if !self.attachment_is_live(origin, attachment_id) {
            return;
        }
        let key = attachment_media_key(origin, attachment_id);
        let volume = fraction.clamp(0.0, 1.0);
        if let Some(active) = self
            .audio_playback
            .as_ref()
            .filter(|active| active.key == key)
        {
            active.control.set_volume(volume);
        }
        self.media_audio_volumes.insert(key, volume);
        cx.notify();
    }

    fn play_attachment_video(
        &mut self,
        origin: Origin,
        attachment: Attachment,
        cx: &mut Context<Self>,
    ) {
        if !self.attachment_is_live(&origin, &attachment.id) {
            return;
        }
        let key = attachment_media_key(&origin, &attachment.id);
        self.inline_video = None;
        if let Some(active) = self.audio_playback.take() {
            active.control.stop();
        }
        self.audio_requested = None;
        self.video_requested = (attachment.media_type == "video/mp4").then(|| key.clone());
        if let Some(playback) = self.video_playbacks.get(&key) {
            let path = playback.temp.path().to_path_buf();
            let temp = Arc::clone(&playback.temp);
            match (self.video_opener)(&path, temp) {
                Ok(launch) => {
                    if let Some(playback) = self.video_playbacks.get_mut(&key) {
                        playback.launch = launch;
                    }
                    self.media_errors.remove(&key);
                }
                Err(message) => {
                    self.media_errors.insert(key, message);
                }
            }
            cx.notify();
            return;
        }
        if self.media_pending.contains(&key) {
            cx.notify();
            return;
        }
        if origin.asset_endpoint(&attachment.url).is_none() {
            self.video_requested = None;
            self.media_errors
                .insert(key, "That video URL is not on this server.".to_owned());
            cx.notify();
            return;
        }
        self.media_errors.remove(&key);
        self.media_pending.insert(key.clone());
        if self
            .commands
            .send(Command::FetchAttachment {
                origin,
                attachment_id: attachment.id,
                kind: AttachmentKind::Video,
                url: attachment.url,
            })
            .is_err()
        {
            self.media_pending.remove(&key);
            self.video_requested = None;
            self.media_errors
                .insert(key, "The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn active_typing_context(&self, index: usize) -> Option<TypingContext> {
        if self.selected != Some(index) || self.editing.is_some() {
            return None;
        }
        let server = self.servers.get(index)?;
        if server.signed_out || server.removed.is_some() || server.membership.is_none() {
            return None;
        }
        if let Some(open) = server.chat.direct.open.as_ref() {
            if self.dm_view && self.direct_available(index) {
                Some(TypingContext::Direct(open.conversation_id.clone()))
            } else {
                None
            }
        } else if !self.dm_view
            && server.chat.conversation.is_some()
            && !server.selected_channel_archived()
        {
            server
                .chat
                .conversation
                .as_ref()
                .map(|conversation| TypingContext::Channel(conversation.channel_id.clone()))
        } else {
            None
        }
    }

    fn send_typing_request(&mut self, index: usize, target: &TypingContext, typing: bool) {
        let (origin, generation, epoch) = {
            let server = &self.servers[index];
            let Conn::Online(epoch) = server.chat.connection else {
                return;
            };
            (server.origin.clone(), server.generation, epoch)
        };
        let request = match target {
            TypingContext::Channel(channel_id) => TextRequest::Typing {
                channel_id: channel_id.clone(),
                typing,
            },
            TypingContext::Direct(conversation_id) => TextRequest::DirectTyping {
                conversation_id: conversation_id.clone(),
                typing,
            },
        };
        let _ = self.commands.send(Command::Text(
            origin,
            generation,
            text::Command::Request { epoch, request },
        ));
    }

    fn stop_typing_for_selected(&mut self) {
        let Some(index) = self.selected else {
            return;
        };
        if let Some((target, _)) = self.servers[index].chat.typing_sent.take() {
            self.send_typing_request(index, &target, false);
        }
    }

    fn refresh_typing(&mut self) {
        let Some(index) = self.selected else {
            return;
        };
        let target = self.active_typing_context(index);
        let now = Instant::now();
        if let Some((sent_target, sent_at)) = self.servers[index].chat.typing_sent.clone() {
            let same_target = target.as_ref() == Some(&sent_target);
            if !self.composer_non_empty || !same_target {
                self.servers[index].chat.typing_sent = None;
                self.send_typing_request(index, &sent_target, false);
            } else if matches!(self.servers[index].chat.connection, Conn::Online(_))
                && now.duration_since(sent_at) >= TYPING_SEND_INTERVAL
            {
                self.send_typing_request(index, &sent_target, true);
                self.servers[index].chat.typing_sent = Some((sent_target, now));
            }
        } else if self.composer_non_empty
            && let Some(target) = target
            && matches!(self.servers[index].chat.connection, Conn::Online(_))
        {
            self.send_typing_request(index, &target, true);
            self.servers[index].chat.typing_sent = Some((target, now));
        }
    }

    fn set_typing_peer(
        &mut self,
        index: usize,
        member_id: String,
        member_name: String,
        typing: bool,
    ) {
        let now = Instant::now();
        let peers = &mut self.servers[index].chat.typing_peers;
        peers.retain(|_, peer| peer.expires_at > now);
        if typing {
            peers.insert(
                member_id,
                TypingPeer {
                    display_name: if member_name.is_empty() {
                        "Someone".to_owned()
                    } else {
                        member_name
                    },
                    expires_at: now + TYPING_PEER_TTL,
                },
            );
        } else {
            peers.remove(&member_id);
        }
    }

    fn clear_composer_context(&mut self) {
        self.stop_typing_for_selected();
        self.composer_non_empty = false;
        for server in &mut self.servers {
            server.chat.typing_peers.clear();
        }
        self.editing = None;
        self.deleting = None;
        self.message_menu = None;
        self.conversation_menu = None;
        self.profile_popup = None;
        self.image_modal = None;
        self.pending_reply = None;
        self.inline_video = None;
        self.video_requested = None;
        self.pending_mentions.clear();
        self.mention_picker_open = false;
        self.emote_picker_open = false;
        self.inline_autocomplete = None;
        self.staged_attachments.clear();
        self.attachment_error = None;
        self.attachment_picking = false;
        self.attachment_pick_serial = self.attachment_pick_serial.wrapping_add(1);
        self.attachment_ingest_serial = self.attachment_ingest_serial.wrapping_add(1);
        self.attachment_drop_hovered = false;
        self.highlight_message = None;
        self.focused_message = None;
        self.focus_message_row = false;
        self.focus_message_menu = false;
    }

    fn message_is_loaded(&self, index: usize, message_id: i64) -> bool {
        self.servers.get(index).is_some_and(|server| {
            if let Some(open) = &server.chat.direct.open {
                open.messages.contains_key(&message_id)
            } else {
                server
                    .chat
                    .conversation
                    .as_ref()
                    .is_some_and(|conversation| conversation.messages.contains_key(&message_id))
            }
        })
    }

    fn start_reply(
        &mut self,
        index: usize,
        target_id: i64,
        author_name: String,
        body: &str,
    ) -> bool {
        if self.editing.is_some() || !self.message_is_loaded(index, target_id) {
            return false;
        }
        self.pending_reply = Some(PendingReply {
            id: target_id,
            author_name,
            excerpt: reply_excerpt(body),
        });
        self.mention_picker_open = false;
        self.emote_picker_open = false;
        self.inline_autocomplete = None;
        true
    }

    fn cancel_reply(&mut self) {
        self.pending_reply = None;
    }

    fn set_highlight_message(&mut self, id: i64) {
        self.highlight_message = Some(id);
        self.highlight_since = Instant::now();
    }

    fn highlight_strength(&self, id: i64) -> f32 {
        if self.highlight_message != Some(id) {
            return 0.0;
        }
        let elapsed = self.highlight_since.elapsed().as_secs_f32();
        let progress = (elapsed / HIGHLIGHT_FADE.as_secs_f32()).clamp(0.0, 1.0);
        (1.0 - progress).powi(2)
    }

    fn jump_to_reply(&mut self, index: usize, target_id: i64) -> bool {
        if !self.message_is_loaded(index, target_id) {
            return false;
        }
        self.set_highlight_message(target_id);
        true
    }

    fn toggle_mention_picker(&mut self, index: usize) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        if !matches!(server.chat.connection, Conn::Online(_))
            || server.chat.direct.open.is_some()
            || server.selected_channel_archived()
            || server.chat.conversation.is_none()
        {
            return;
        }
        self.inline_autocomplete = None;
        self.mention_picker_open = !self.mention_picker_open;
        if self.mention_picker_open {
            self.emote_picker_open = false;
        }
    }

    fn composer_supports_emotes(&self, index: usize) -> bool {
        let Some(server) = self.servers.get(index) else {
            return false;
        };
        if !matches!(server.chat.connection, Conn::Online(_)) {
            return false;
        }
        if server.chat.direct.open.is_some() {
            return self.direct_available(index);
        }
        !server.selected_channel_archived() && server.chat.conversation.is_some()
    }

    fn composer_inline_editable(&self, index: usize) -> bool {
        let Some(server) = self.servers.get(index) else {
            return false;
        };
        if !matches!(server.chat.connection, Conn::Online(_)) {
            return false;
        }
        if server.chat.direct.open.is_some() {
            return self.direct_available(index);
        }
        !self.dm_view && server.chat.conversation.is_some() && !server.selected_channel_archived()
    }

    fn toggle_emote_picker(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.composer_supports_emotes(index) {
            return;
        }
        self.inline_autocomplete = None;
        self.emote_picker_open = !self.emote_picker_open;
        self.mention_picker_open = false;
        if self.emote_picker_open {
            self.emote_search.update(cx, |input, cx| input.clear(cx));
            self.focus_emote_search = true;
        } else {
            self.focus_composer = true;
        }
        cx.notify();
    }

    fn close_emote_picker(&mut self, cx: &mut Context<Self>) {
        if self.emote_picker_open {
            self.emote_picker_open = false;
            self.emote_search.update(cx, |input, cx| input.clear(cx));
            self.focus_composer = true;
            cx.notify();
        }
    }

    fn insert_emote_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.insert_emote_text_at(text, None, cx);
    }

    fn insert_emote_text_at(
        &mut self,
        text: &str,
        replace: Option<(usize, usize)>,
        cx: &mut Context<Self>,
    ) {
        if let Some(index) = self.selected
            && !self.composer_supports_emotes(index)
        {
            self.inline_autocomplete = None;
            cx.notify();
            return;
        }
        self.composer_input().update(cx, |input, cx| {
            if let Some((start, end)) = replace {
                input.replace_range(start, end, text, cx);
            } else {
                input.insert_text(text, cx);
            }
        });
        self.emote_picker_open = false;
        self.emote_search.update(cx, |input, cx| input.clear(cx));
        self.inline_autocomplete = None;
        self.focus_composer = true;
        cx.notify();
    }

    fn choose_builtin_emoji(&mut self, glyph: &str, cx: &mut Context<Self>) {
        self.insert_emote_text(glyph, cx);
    }

    fn choose_custom_emote(&mut self, name: String, cx: &mut Context<Self>) {
        self.insert_emote_text(&format!(":{name}: "), cx);
    }

    fn choose_first_emote_match(&mut self, cx: &mut Context<Self>) {
        if !self.emote_picker_open {
            return;
        }
        let Some(index) = self.selected else {
            return;
        };
        let query = self.emote_search.read(cx).value().to_owned();
        if let Some(emoji) = filter_builtin_emoji(&query).first() {
            self.choose_builtin_emoji(emoji.glyph, cx);
            return;
        }
        let Some(server) = self.servers.get(index) else {
            return;
        };
        if let Some(emote) = filter_custom_emotes(&server.emotes, &query).first() {
            let name = emote.name.clone();
            self.choose_custom_emote(name, cx);
        }
    }

    fn add_mention(&mut self, index: usize, member_id: String, cx: &mut Context<Self>) {
        self.add_mention_replacing(index, member_id, None, cx);
    }

    fn add_mention_replacing(
        &mut self,
        index: usize,
        member_id: String,
        replace: Option<(usize, usize)>,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        if !matches!(server.chat.connection, Conn::Online(_))
            || server.chat.direct.open.is_some()
            || server.selected_channel_archived()
        {
            return;
        }
        let Some(member) = server
            .members
            .iter()
            .find(|member| member.id == member_id && member.id != server.self_id)
        else {
            return;
        };
        if self.edit_in_flight() {
            return;
        }
        let (replaced_text, suffix_space) = if let Some((start, end)) = replace {
            let input = self.composer_input().clone();
            let content = input.read(cx).content.clone();
            let old = content.get(start..end).unwrap_or("").to_owned();
            let suffix_space = content
                .get(end..)
                .and_then(|rest| rest.chars().next())
                .is_some_and(char::is_whitespace);
            (Some(old), suffix_space)
        } else {
            (None, false)
        };
        let leaving: Vec<String> = replaced_text
            .as_deref()
            .and_then(|old| old.strip_prefix('@'))
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| {
                self.active_mentions()
                    .iter()
                    .filter(|chip| chip.display_name.starts_with(name))
                    .map(|chip| chip.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let already = self
            .active_mentions()
            .iter()
            .any(|chip| chip.id == member.id);
        if (already && !leaving.contains(&member.id))
            || (!already && self.active_mentions().len() >= MAX_MENTIONS)
        {
            return;
        }
        if !leaving.is_empty() {
            if let Some(edit) = self.editing.as_mut() {
                edit.mentions.retain(|chip| !leaving.contains(&chip.id));
            } else {
                self.pending_mentions
                    .retain(|chip| !leaving.contains(&chip.id));
            }
        }
        let chip = MentionChip {
            id: member.id.clone(),
            display_name: member.display_name.clone(),
        };
        let text = if suffix_space {
            format!("@{}", chip.display_name)
        } else {
            format!("@{} ", chip.display_name)
        };
        if let Some(edit) = self.editing.as_mut() {
            edit.mentions.push(chip);
        } else {
            self.pending_mentions.push(chip);
        }
        self.mention_picker_open = false;
        self.inline_autocomplete = None;
        self.composer_input().update(cx, |input, cx| {
            if let Some((start, end)) = replace {
                input.replace_range(start, end, &text, cx);
            } else {
                input.insert_text(&text, cx);
            }
        });
        if replace.is_some() {
            let content = self.composer_input().read(cx).content.clone();
            let reconcile = |chips: &mut Vec<MentionChip>| {
                chips.retain(|chip| content.contains(&format!("@{}", chip.display_name)));
            };
            if let Some(edit) = self.editing.as_mut() {
                reconcile(&mut edit.mentions);
            } else {
                reconcile(&mut self.pending_mentions);
            }
        }
        self.focus_composer = true;
        cx.notify();
    }

    fn remove_mention(&mut self, member_id: &str) {
        if self.edit_in_flight() {
            return;
        }
        if let Some(edit) = self.editing.as_mut() {
            edit.mentions.retain(|chip| chip.id != member_id);
        } else {
            self.pending_mentions.retain(|chip| chip.id != member_id);
        }
    }

    fn inline_candidate_count(&self, index: usize, kind: InlineTriggerKind, query: &str) -> usize {
        let Some(server) = self.servers.get(index) else {
            return 0;
        };
        match kind {
            InlineTriggerKind::Mention => {
                mention_options(&server.members, &server.self_id, query).len()
            }
            InlineTriggerKind::Emote => inline_emote_options(&server.emotes, query).len(),
        }
    }

    fn refresh_inline_autocomplete(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.selected {
            let (content, cursor, selection) = {
                let input = self.composer.read(cx);
                (input.content.clone(), input.cursor, input.selected_range())
            };
            if self.editing.is_none()
                && self.composer_inline_editable(index)
                && selection.0 == selection.1
                && let Some(trigger) = detect_inline_trigger(&content, cursor)
            {
                let allowed = match trigger.kind {
                    InlineTriggerKind::Mention => self
                        .servers
                        .get(index)
                        .is_some_and(|server| server.chat.direct.open.is_none()),
                    InlineTriggerKind::Emote => self.composer_supports_emotes(index),
                };
                if allowed {
                    let count = self.inline_candidate_count(index, trigger.kind, &trigger.query);
                    if count > 0 {
                        let previous = self
                            .inline_autocomplete
                            .as_ref()
                            .filter(|inline| {
                                inline.kind == trigger.kind
                                    && inline.start == trigger.start
                                    && inline.query == trigger.query
                            })
                            .map_or(0, |inline| inline.selected);
                        let new =
                            InlineAutocomplete::from_trigger(trigger, previous.min(count - 1));
                        if self.inline_autocomplete.as_ref() != Some(&new) {
                            self.inline_autocomplete = Some(new);
                            self.mention_picker_open = false;
                            self.emote_picker_open = false;
                            cx.notify();
                        }
                        return;
                    }
                }
            }
        }
        if self.inline_autocomplete.take().is_some() {
            cx.notify();
        }
    }

    fn move_inline_selection(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            self.inline_autocomplete = None;
            cx.notify();
            return;
        };
        let Some((kind, query)) = self
            .inline_autocomplete
            .as_ref()
            .map(|inline| (inline.kind, inline.query.clone()))
        else {
            return;
        };
        let count = self.inline_candidate_count(index, kind, &query);
        if count == 0 {
            self.inline_autocomplete = None;
        } else if let Some(inline) = self.inline_autocomplete.as_mut() {
            inline.selected =
                ((inline.selected as isize + delta).rem_euclid(count as isize)) as usize;
        }
        cx.notify();
    }

    fn select_inline_autocomplete(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            self.inline_autocomplete = None;
            return;
        };
        let allowed = self.composer_inline_editable(index)
            && match self.inline_autocomplete.as_ref().map(|inline| inline.kind) {
                Some(InlineTriggerKind::Mention) => self
                    .servers
                    .get(index)
                    .is_some_and(|server| server.chat.direct.open.is_none()),
                Some(InlineTriggerKind::Emote) => self.composer_supports_emotes(index),
                None => false,
            };
        if !allowed {
            self.inline_autocomplete = None;
            cx.notify();
            return;
        }
        let Some(inline) = self.inline_autocomplete.take() else {
            return;
        };
        match inline.kind {
            InlineTriggerKind::Mention => {
                let options = self
                    .servers
                    .get(index)
                    .map(|server| mention_options(&server.members, &server.self_id, &inline.query))
                    .unwrap_or_default();
                if let Some(chip) = options.get(inline.selected).cloned() {
                    self.add_mention_replacing(
                        index,
                        chip.id,
                        Some((inline.start, inline.end)),
                        cx,
                    );
                    return;
                }
            }
            InlineTriggerKind::Emote => {
                let options = self
                    .servers
                    .get(index)
                    .map(|server| inline_emote_options(&server.emotes, &inline.query))
                    .unwrap_or_default();
                if let Some(option) = options.get(inline.selected).cloned() {
                    let suffix_space = self
                        .composer
                        .read(cx)
                        .content
                        .get(inline.end..)
                        .and_then(|rest| rest.chars().next())
                        .is_some_and(char::is_whitespace);
                    let text = match option {
                        InlineEmoteOption::Builtin { glyph, .. } => glyph.to_owned(),
                        InlineEmoteOption::Custom { name, .. } => {
                            if suffix_space {
                                format!(":{name}:")
                            } else {
                                format!(":{name}: ")
                            }
                        }
                    };
                    self.insert_emote_text_at(&text, Some((inline.start, inline.end)), cx);
                    return;
                }
            }
        }
        cx.notify();
    }

    fn choose_inline_mention(&mut self, index: usize, member_id: String, cx: &mut Context<Self>) {
        if self
            .inline_autocomplete
            .as_ref()
            .is_none_or(|inline| inline.kind != InlineTriggerKind::Mention)
        {
            return;
        }
        if let Some(inline) = self.inline_autocomplete.take() {
            self.add_mention_replacing(index, member_id, Some((inline.start, inline.end)), cx);
        }
    }

    fn choose_inline_emote(&mut self, option_index: usize, cx: &mut Context<Self>) {
        if self
            .inline_autocomplete
            .as_ref()
            .is_none_or(|inline| inline.kind != InlineTriggerKind::Emote)
        {
            return;
        }
        if let Some(inline) = self.inline_autocomplete.as_mut() {
            inline.selected = option_index;
        }
        self.select_inline_autocomplete(cx);
    }

    fn handle_inline_autocomplete_key(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self.selected else {
            self.inline_autocomplete = None;
            return false;
        };
        let Some(inline) = self.inline_autocomplete.as_ref() else {
            return false;
        };
        let valid = self.composer_inline_editable(index)
            && match inline.kind {
                InlineTriggerKind::Mention => self
                    .servers
                    .get(index)
                    .is_some_and(|server| server.chat.direct.open.is_none()),
                InlineTriggerKind::Emote => self.composer_supports_emotes(index),
            };
        if !valid {
            self.inline_autocomplete = None;
            cx.notify();
            return false;
        }
        let key = event.keystroke.key.as_str();
        let modifiers = &event.keystroke.modifiers;
        if modifiers.control || modifiers.platform || modifiers.alt {
            return false;
        }
        if key == "escape" {
            self.inline_autocomplete = None;
            cx.notify();
            return true;
        }
        if modifiers.shift && matches!(key, "up" | "down") {
            self.inline_autocomplete = None;
            cx.notify();
            return false;
        }
        if key == "up" || (key == "tab" && modifiers.shift) {
            self.move_inline_selection(-1, cx);
            return true;
        }
        if key == "down" {
            self.move_inline_selection(1, cx);
            return true;
        }
        if (key == "enter" && !modifiers.shift) || (key == "tab" && !modifiers.shift) {
            self.select_inline_autocomplete(cx);
            return true;
        }
        if key == "enter" {
            self.inline_autocomplete = None;
            cx.notify();
            return false;
        }
        false
    }

    fn inline_autocomplete_element(
        &self,
        palette: Palette,
        index: usize,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let inline = self.inline_autocomplete.as_ref()?;
        let server = self.servers.get(index)?;
        if !self.composer_inline_editable(index) {
            return None;
        }
        if inline.kind == InlineTriggerKind::Mention && server.chat.direct.open.is_some() {
            return None;
        }
        if inline.kind == InlineTriggerKind::Emote && !self.composer_supports_emotes(index) {
            return None;
        }
        match inline.kind {
            InlineTriggerKind::Mention => {
                let options = mention_options(&server.members, &server.self_id, &inline.query);
                if options.is_empty() {
                    return None;
                }
                let mut panel = div()
                    .id("inline-mention-picker")
                    .debug_selector(|| "inline-mention-picker".into())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .max_h(px(180.0))
                    .overflow_y_scroll()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.surface))
                    .p_1()
                    .aria_label("Mention suggestions");
                for (option_index, chip) in options.iter().enumerate() {
                    let selected = option_index == inline.selected;
                    let member_id = chip.id.clone();
                    let debug_id = chip.id.clone();
                    panel = panel.child(
                        div()
                            .id(format!("inline-mention-option-{}", chip.id))
                            .debug_selector(move || format!("inline-mention-option-{debug_id}"))
                            .aria_label(format!(
                                "{}mention @{}",
                                if selected { "Selected " } else { "" },
                                chip.display_name
                            ))
                            .cursor_pointer()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(col(if selected {
                                palette.accent
                            } else {
                                palette.hairline()
                            }))
                            .bg(col(if selected {
                                palette.selection_fill()
                            } else {
                                palette.surface
                            }))
                            .px_2()
                            .py_1()
                            .text_sm()
                            .text_color(col(palette.text))
                            .hover(|style| style.bg(col(palette.hover())))
                            .on_click(cx.listener(move |this, _event, _window, cx| {
                                this.choose_inline_mention(index, member_id.clone(), cx);
                            }))
                            .child(format!(
                                "{}@{}",
                                if selected { "› " } else { "  " },
                                chip.display_name
                            )),
                    );
                }
                Some(panel.into_any_element())
            }
            InlineTriggerKind::Emote => {
                let options = inline_emote_options(&server.emotes, &inline.query);
                if options.is_empty() {
                    return None;
                }
                let mut panel = div()
                    .id("inline-emote-picker")
                    .debug_selector(|| "inline-emote-picker".into())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .max_h(px(200.0))
                    .overflow_y_scroll()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.surface))
                    .p_1()
                    .aria_label("Emote suggestions");
                for (option_index, option) in options.iter().enumerate() {
                    let selected = option_index == inline.selected;
                    let (debug_id, label, preview) = match option {
                        InlineEmoteOption::Builtin { name, glyph } => (
                            format!("builtin-{name}"),
                            format!(":{name}:"),
                            div().w(px(24.0)).text_lg().child(*glyph).into_any_element(),
                        ),
                        InlineEmoteOption::Custom { name, url } => {
                            let preview = self
                                .thumbnails
                                .get(url)
                                .map(|image| {
                                    img(image.clone())
                                        .size(px(20.0))
                                        .object_fit(ObjectFit::Contain)
                                        .into_any_element()
                                })
                                .unwrap_or_else(|| {
                                    div()
                                        .size(px(20.0))
                                        .rounded(px(4.0))
                                        .border_1()
                                        .border_color(col(palette.hairline()))
                                        .into_any_element()
                                });
                            (format!("custom-{name}"), format!(":{name}:"), preview)
                        }
                    };
                    panel = panel.child(
                        div()
                            .id(format!("inline-emote-option-{debug_id}"))
                            .debug_selector({
                                let debug_id = debug_id.clone();
                                move || format!("inline-emote-option-{debug_id}")
                            })
                            .role(gpui::Role::Button)
                            .aria_selected(selected)
                            .aria_label(format!(
                                "{}emote {label}",
                                if selected { "Selected " } else { "" }
                            ))
                            .cursor_pointer()
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(col(if selected {
                                palette.accent
                            } else {
                                palette.hairline()
                            }))
                            .bg(col(if selected {
                                palette.selection_fill()
                            } else {
                                palette.surface
                            }))
                            .px_2()
                            .py_1()
                            .hover(|style| style.bg(col(palette.hover())))
                            .on_click(cx.listener(move |this, _event, _window, cx| {
                                this.choose_inline_emote(option_index, cx);
                            }))
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .items_center()
                                    .gap_2()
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
                                    .child(preview)
                                    .child(div().text_xs().child(label)),
                            ),
                    );
                }
                Some(panel.into_any_element())
            }
        }
    }

    fn request_direct_list(&mut self, index: usize) {
        let server = &mut self.servers[index];
        if !matches!(server.chat.connection, Conn::Online(_)) || server.chat.direct.list_awaiting {
            return;
        }
        let Conn::Online(epoch) = server.chat.connection else {
            return;
        };
        server.chat.direct.list_awaiting = true;
        server.chat.expected.push_back(Expected::DirectList);
        let origin = server.origin.clone();
        let generation = server.generation;
        let _ = self.commands.send(Command::Text(
            origin,
            generation,
            text::Command::Request {
                epoch,
                request: TextRequest::DirectList,
            },
        ));
    }

    fn read_direct(&mut self, index: usize, older_than: Option<i64>) {
        let server = &mut self.servers[index];
        let Conn::Online(epoch) = server.chat.connection else {
            return;
        };
        let Some(open) = server.chat.direct.open.as_mut() else {
            return;
        };
        if open.awaiting.is_some() {
            return;
        }
        if older_than.is_some() && !open.loaded {
            return;
        }
        server.chat.direct.next_read += 1;
        let read_id = server.chat.direct.next_read;
        let conversation_id = open.conversation_id.clone();
        open.awaiting = Some(read_id);
        server.chat.expected.push_back(Expected::DirectHistory {
            conversation_id: conversation_id.clone(),
            read_id,
        });
        let origin = server.origin.clone();
        let generation = server.generation;
        let _ = self.commands.send(Command::Text(
            origin,
            generation,
            text::Command::Request {
                epoch,
                request: TextRequest::DirectRead {
                    conversation_id,
                    before: older_than,
                },
            },
        ));
    }

    fn sort_direct_conversations(conversations: &mut [DirectConversation]) {
        conversations.sort_by(|a, b| {
            let a_last = a.last_message.as_ref().map_or(0, |message| message.id);
            let b_last = b.last_message.as_ref().map_or(0, |message| message.id);
            b_last
                .cmp(&a_last)
                .then_with(|| a.member.display_name.cmp(&b.member.display_name))
        });
    }

    fn upsert_direct_conversation(&mut self, index: usize, conversation: DirectConversation) {
        let list = &mut self.servers[index].chat.direct.conversations;
        if let Some(existing) = list.iter_mut().find(|item| item.id == conversation.id) {
            let existing_last = existing
                .last_message
                .as_ref()
                .map(|message| message.id)
                .unwrap_or(0);
            let incoming_last = conversation
                .last_message
                .as_ref()
                .map(|message| message.id)
                .unwrap_or(0);
            let preserved_last = (existing_last > incoming_last)
                .then(|| existing.last_message.clone())
                .flatten();
            *existing = conversation;
            if let Some(last) = preserved_last {
                existing.last_message = Some(last);
            }
        } else {
            list.push(conversation);
        }
        Self::sort_direct_conversations(list);
        self.refresh_direct_last_deadlines(index, Instant::now());
        self.refresh_channel_visit_marker(index);
    }

    fn start_direct(&mut self, index: usize, member_id: String, cx: &mut Context<Self>) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        if let Some(existing) = server
            .chat
            .direct
            .conversations
            .iter()
            .find(|conversation| conversation.member.id == member_id)
        {
            let conversation_id = existing.id.clone();
            self.select_dm(index, conversation_id, cx);
            return;
        }
        if server.chat.direct.opening.is_some() {
            return;
        }
        let Conn::Online(epoch) = server.chat.connection else {
            return;
        };
        let origin = server.origin.clone();
        let generation = server.generation;
        self.servers[index].chat.direct.opening = Some(member_id.clone());
        self.servers[index].chat.direct.list_error = None;
        self.servers[index]
            .chat
            .expected
            .push_back(Expected::DirectOpen);
        let _ = self.commands.send(Command::Text(
            origin,
            generation,
            text::Command::Request {
                epoch,
                request: TextRequest::DirectOpen { member_id },
            },
        ));
        cx.notify();
    }

    fn select_dm(&mut self, index: usize, conversation_id: String, cx: &mut Context<Self>) {
        self.message_text_context.clear();
        self.servers[index].chat.direct.opening = None;
        if self.servers[index]
            .chat
            .direct
            .open
            .as_ref()
            .is_some_and(|open| open.conversation_id == conversation_id)
        {
            self.dm_picker_open = false;
            cx.notify();
            return;
        }
        let Some(conversation) = self.servers[index]
            .direct_conversation(&conversation_id)
            .cloned()
        else {
            return;
        };
        self.clear_composer_context();
        let origin = self.servers[index].origin.clone();
        let current = self.composer.read(cx).content.clone();
        if let Some(old) = self.servers[index].chat.direct.open.as_ref() {
            let key = Self::dm_draft_key(&origin, &old.conversation_id);
            if current.is_empty() {
                self.drafts.remove(&key);
            } else {
                self.drafts.insert(key, current);
            }
        } else if let Some(conversation) = &self.servers[index].chat.conversation {
            let key = Self::draft_key(&origin, &conversation.channel_id);
            if current.is_empty() {
                self.drafts.remove(&key);
            } else {
                self.drafts.insert(key, current);
            }
        }
        let draft = self
            .drafts
            .remove(&Self::dm_draft_key(&origin, &conversation_id))
            .unwrap_or_default();
        let name = conversation.member.display_name.clone();
        let read_marker = conversation.last_read_message_id;
        self.servers[index].chat.direct.open = Some(DirectChat {
            visit: ConversationVisit::new(read_marker),
            ..DirectChat::new(conversation_id.clone())
        });
        self.dm_picker_open = false;
        self.servers[index].chat.direct.warning = None;
        self.prune_media_state();
        if let Some(last) = conversation.last_message.as_ref()
            && conversation
                .last_read_message_id
                .is_none_or(|read| last.id > read)
        {
            self.advance_visit_read(index, VisitTarget::Direct(&conversation_id), Some(last.id));
        }
        self.composer.update(cx, |input, cx| {
            input.set_content(draft, format!("Message to {name}"), cx)
        });
        self.focus_composer = true;
        let palette = self.palette();
        self.composer
            .update(cx, |input, _cx| input.apply_palette(palette));
        self.read_direct(index, None);
        cx.notify();
    }

    fn ordered_conversation_targets(&self) -> Vec<ConversationTarget> {
        let mut targets = Vec::new();
        for (server_index, server) in self.servers.iter().enumerate() {
            for channel in &server.channels {
                if channel.kind != ChannelKind::Text || channel.archived {
                    continue;
                }
                targets.push(ConversationTarget {
                    server_index,
                    direct: false,
                    id: channel.id.clone(),
                });
            }
            for conversation in &server.chat.direct.conversations {
                if conversation.available {
                    targets.push(ConversationTarget {
                        server_index,
                        direct: true,
                        id: conversation.id.clone(),
                    });
                }
            }
        }
        targets
    }

    fn unread_conversation_targets(&self) -> Vec<ConversationTarget> {
        let mut targets = Vec::new();
        for (server_index, server) in self.servers.iter().enumerate() {
            for channel in &server.channels {
                if channel.kind != ChannelKind::Text || channel.archived {
                    continue;
                }
                let unread = server
                    .chat
                    .channel_summaries
                    .get(&channel.id)
                    .is_some_and(|summary| summary.unread_count > 0 || summary.mention_count > 0);
                if unread {
                    targets.push(ConversationTarget {
                        server_index,
                        direct: false,
                        id: channel.id.clone(),
                    });
                }
            }
            for conversation in &server.chat.direct.conversations {
                if conversation.available
                    && (conversation.unread_count > 0 || conversation.mention_count > 0)
                {
                    targets.push(ConversationTarget {
                        server_index,
                        direct: true,
                        id: conversation.id.clone(),
                    });
                }
            }
        }
        targets
    }

    fn cycle_unread_conversation(&mut self, direction: isize, cx: &mut Context<Self>) -> bool {
        let ordered = self.ordered_conversation_targets();
        let targets: Vec<ConversationTarget> = self
            .unread_conversation_targets()
            .into_iter()
            .filter(|target| ordered.contains(target))
            .collect();
        if targets.is_empty() {
            return false;
        }
        let current = self.selected.and_then(|server_index| {
            let server = self.servers.get(server_index)?;
            if let Some(open) = &server.chat.direct.open {
                Some(ConversationTarget {
                    server_index,
                    direct: true,
                    id: open.conversation_id.clone(),
                })
            } else if !self.dm_view {
                server
                    .chat
                    .conversation
                    .as_ref()
                    .map(|conversation| ConversationTarget {
                        server_index,
                        direct: false,
                        id: conversation.channel_id.clone(),
                    })
            } else {
                None
            }
        });
        let current_order =
            current.and_then(|current| ordered.iter().position(|target| target == &current));
        let target = match current_order {
            Some(current_order) if direction >= 0 => targets
                .iter()
                .filter(|target| {
                    ordered
                        .iter()
                        .position(|entry| entry == *target)
                        .is_some_and(|order| order > current_order)
                })
                .min_by_key(|target| {
                    ordered
                        .iter()
                        .position(|entry| entry == *target)
                        .unwrap_or(usize::MAX)
                })
                .cloned()
                .unwrap_or_else(|| targets[0].clone()),
            Some(current_order) => targets
                .iter()
                .filter(|target| {
                    ordered
                        .iter()
                        .position(|entry| entry == *target)
                        .is_some_and(|order| order < current_order)
                })
                .max_by_key(|target| {
                    ordered
                        .iter()
                        .position(|entry| entry == *target)
                        .unwrap_or(0)
                })
                .cloned()
                .unwrap_or_else(|| targets[targets.len() - 1].clone()),
            None => {
                if direction >= 0 {
                    targets[0].clone()
                } else {
                    targets[targets.len() - 1].clone()
                }
            }
        };
        if target.direct {
            self.open_aggregate_dm(target.server_index, target.id, cx);
        } else {
            if self.dm_view || self.selected != Some(target.server_index) {
                self.open_server(target.server_index, cx);
            }
            self.select_channel(target.id, cx);
        }
        true
    }

    fn conversation_menu_can_toggle(&self, menu: &ConversationMenu) -> bool {
        let Some(server) = self.servers.get(menu.server_index) else {
            return false;
        };
        if !matches!(server.chat.connection, Conn::Online(_)) {
            return false;
        }
        match &menu.kind {
            ConversationMenuKind::Channel(channel_id) => server
                .chat
                .channel_summaries
                .get(channel_id)
                .is_some_and(|summary| summary.latest_message_id.is_some()),
            ConversationMenuKind::Direct(conversation_id) => server
                .chat
                .direct
                .conversations
                .iter()
                .find(|conversation| conversation.id == *conversation_id)
                .is_some_and(|conversation| {
                    conversation.available && conversation.last_message.is_some()
                }),
        }
    }

    fn conversation_menu_is_unread(&self, menu: &ConversationMenu) -> bool {
        let Some(server) = self.servers.get(menu.server_index) else {
            return false;
        };
        match &menu.kind {
            ConversationMenuKind::Channel(channel_id) => server
                .chat
                .channel_summaries
                .get(channel_id)
                .is_some_and(|summary| summary.unread_count > 0 || summary.mention_count > 0),
            ConversationMenuKind::Direct(conversation_id) => server
                .chat
                .direct
                .conversations
                .iter()
                .find(|conversation| conversation.id == *conversation_id)
                .is_some_and(|conversation| {
                    conversation.unread_count > 0 || conversation.mention_count > 0
                }),
        }
    }

    fn toggle_selected_conversation_unread(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.selected else {
            return;
        };
        let Some(server) = self.servers.get(index) else {
            return;
        };
        let kind = if let Some(open) = server.chat.direct.open.as_ref() {
            ConversationMenuKind::Direct(open.conversation_id.clone())
        } else if let Some(conversation) = server.chat.conversation.as_ref() {
            ConversationMenuKind::Channel(conversation.channel_id.clone())
        } else {
            return;
        };
        let menu = ConversationMenu {
            server_index: index,
            kind,
            position: gpui::point(px(0.0), px(0.0)),
        };
        if !self.conversation_menu_can_toggle(&menu) {
            return;
        }
        let mark_read = self.conversation_menu_is_unread(&menu);
        self.conversation_menu = Some(menu);
        self.activate_conversation_menu(mark_read, cx);
    }

    fn activate_conversation_menu(&mut self, mark_read: bool, cx: &mut Context<Self>) {
        let Some(menu) = self.conversation_menu.take() else {
            return;
        };
        if !self.conversation_menu_can_toggle(&menu) {
            cx.notify();
            return;
        }
        let changed = match menu.kind {
            ConversationMenuKind::Channel(channel_id) => {
                if mark_read {
                    self.mark_channel_conversation_read(menu.server_index, &channel_id, cx)
                } else {
                    self.mark_channel_conversation_unread(menu.server_index, &channel_id, cx)
                }
            }
            ConversationMenuKind::Direct(conversation_id) => {
                if mark_read {
                    self.mark_direct_conversation_read(menu.server_index, &conversation_id, cx)
                } else {
                    self.mark_direct_conversation_unread(menu.server_index, &conversation_id, cx)
                }
            }
        };
        if !changed {
            cx.notify();
        }
    }

    fn open_dm_view(&mut self, cx: &mut Context<Self>) {
        if self.dm_view {
            return;
        }
        if let Some(index) = self.selected {
            let origin = self.servers[index].origin.clone();
            let current = self.composer.read(cx).content.clone();
            let saved_key = if let Some(open) = self.servers[index].chat.direct.open.as_ref() {
                Some(Self::dm_draft_key(&origin, &open.conversation_id))
            } else if !self.dm_view {
                self.servers[index]
                    .chat
                    .conversation
                    .as_ref()
                    .map(|conversation| Self::draft_key(&origin, &conversation.channel_id))
            } else {
                None
            };
            if let Some(key) = saved_key {
                if current.is_empty() {
                    self.drafts.remove(&key);
                } else {
                    self.drafts.insert(key, current);
                }
            }
            self.clear_server_channel_selection(index);
        }
        self.clear_composer_context();
        self.dm_view = true;
        self.dm_picker_open = false;
        self.show_join = false;
        self.dismiss_settings();
        self.stop_device_tests();
        self.prune_media_state();
        cx.notify();
    }

    /// Leave the top-level DM view, close any DM panes, and restore the
    /// selected server's channel composer.
    fn leave_dm_view(&mut self, cx: &mut Context<Self>) {
        if !self.dm_view {
            return;
        }
        self.clear_composer_context();
        self.dm_view = false;
        self.dm_picker_open = false;
        if let Some(index) = self.selected {
            let origin = self.servers[index].origin.clone();
            let current = self.composer.read(cx).content.clone();
            if let Some(open) = self.servers[index].chat.direct.open.as_ref() {
                let key = Self::dm_draft_key(&origin, &open.conversation_id);
                let exists = !self.servers[index].chat.direct.list_loaded
                    || self.servers[index]
                        .chat
                        .direct
                        .conversations
                        .iter()
                        .any(|conversation| conversation.id == open.conversation_id);
                if current.is_empty() || !exists {
                    self.drafts.remove(&key);
                } else {
                    self.drafts.insert(key, current);
                }
            }
        }
        for server in &mut self.servers {
            server.chat.direct.open = None;
            server.chat.direct.opening = None;
            server.chat.direct.warning = None;
        }
        self.prune_media_state();
        if let Some(index) = self.selected {
            let origin = self.servers[index].origin.clone();
            let channel = self.servers[index]
                .chat
                .conversation
                .as_ref()
                .map(|conversation| conversation.channel_id.clone());
            if let Some(channel_id) = channel {
                let draft = self
                    .drafts
                    .remove(&Self::draft_key(&origin, &channel_id))
                    .unwrap_or_default();
                let name = self.servers[index]
                    .channel_name(&channel_id)
                    .unwrap_or_default()
                    .to_owned();
                self.composer.update(cx, |input, cx| {
                    input.set_content(draft, format!("Message #{name}"), cx)
                });
            } else {
                self.composer.update(cx, |input, cx| input.clear(cx));
            }
            self.focus_composer = true;
            if self.servers[index].chat.conversation.is_some() {
                self.read_page(index, None);
            }
        }
        cx.notify();
    }

    fn open_server(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.dm_view {
            self.leave_dm_view(cx);
        }
        self.server_menu = None;
        self.switch_server(index, cx);
    }

    fn server_origins(&self) -> Vec<Origin> {
        self.servers
            .iter()
            .map(|server| server.origin.clone())
            .collect()
    }

    fn persist_server_layout(&mut self) {
        let origins = self.server_origins();
        self.server_layout.reconcile(&origins);
        let _ = self.server_layout.save(&self.profile_dir);
    }

    fn reorder_server(&mut self, origin: &Origin, delta: isize, cx: &mut Context<Self>) {
        let origins = self.server_origins();
        if self.server_layout.move_origin(&origins, origin, delta) {
            self.persist_server_layout();
            cx.notify();
        }
    }

    fn move_server_to_folder(&mut self, origin: &Origin, folder: &str, cx: &mut Context<Self>) {
        let origins = self.server_origins();
        if self.server_layout.move_to_folder(&origins, origin, folder) {
            self.persist_server_layout();
            cx.notify();
        }
    }

    fn remove_server_from_folder(&mut self, origin: &Origin, cx: &mut Context<Self>) {
        let origins = self.server_origins();
        if self.server_layout.remove_from_folder(&origins, origin) {
            self.persist_server_layout();
            cx.notify();
        }
    }

    fn delete_server_folder(&mut self, folder: &str, cx: &mut Context<Self>) {
        if self.server_layout.delete_folder(folder) {
            self.persist_server_layout();
            cx.notify();
        }
    }

    fn toggle_server_folder(&mut self, folder: &str, cx: &mut Context<Self>) {
        if self.server_layout.toggle_folder(folder) {
            let _ = self.server_layout.save(&self.profile_dir);
            cx.notify();
        }
    }

    fn open_folder_dialog(
        &mut self,
        dialog: FolderDialog,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = match &dialog {
            FolderDialog::Create { .. } => String::new(),
            FolderDialog::Rename { old } => old.clone(),
        };
        self.server_menu = None;
        self.folder_error = None;
        self.folder_name_input.update(cx, |input, cx| {
            input.set_content(initial, "Folder name".into(), cx)
        });
        self.folder_dialog = Some(dialog);
        window.focus(&self.folder_name_input.read(cx).focus_handle(cx), cx);
        cx.notify();
    }

    fn close_folder_dialog(&mut self, cx: &mut Context<Self>) {
        self.folder_dialog = None;
        self.folder_error = None;
        cx.notify();
    }

    fn submit_folder_dialog(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.folder_dialog.clone() else {
            return;
        };
        let name = self.folder_name_input.read(cx).value();
        let origins = self.server_origins();
        let result = match &dialog {
            FolderDialog::Create { origin } => {
                self.server_layout.create_folder(&origins, &name, origin)
            }
            FolderDialog::Rename { old } => self.server_layout.rename_folder(old, &name),
        };
        match result {
            Ok(()) => {
                self.folder_dialog = None;
                self.folder_error = None;
                self.persist_server_layout();
                cx.notify();
            }
            Err(error) => {
                self.folder_error = Some(error.to_owned());
                cx.notify();
            }
        }
    }

    fn member_gain(&self, origin: &Origin, member_id: &str) -> f32 {
        self.member_gains
            .get(&audio::gain_key(origin.as_str(), member_id))
            .copied()
            .map_or(audio::DEFAULT_GAIN, audio::clamp_gain)
    }

    fn set_member_gain(
        &mut self,
        origin: Origin,
        member_id: String,
        gain: f32,
        cx: &mut Context<Self>,
    ) {
        let gain = audio::clamp_gain(gain);
        self.member_gains
            .insert(audio::gain_key(origin.as_str(), &member_id), gain);
        self.gain_error = None;
        let _ = self
            .commands
            .send(Command::SetMemberGain(origin, member_id, gain));
        cx.notify();
    }

    fn open_member_dm(&mut self, index: usize, member_id: String, cx: &mut Context<Self>) {
        self.open_dm_view(cx);
        if self.selected != Some(index) {
            self.switch_server(index, cx);
        }
        self.start_direct(index, member_id, cx);
    }

    fn open_aggregate_dm(&mut self, index: usize, conversation_id: String, cx: &mut Context<Self>) {
        self.open_dm_view(cx);
        if self.selected != Some(index) {
            self.switch_server(index, cx);
        }
        self.dm_picker_open = false;
        self.select_dm(index, conversation_id, cx);
    }

    fn direct_available(&self, index: usize) -> bool {
        self.servers[index]
            .chat
            .direct
            .open
            .as_ref()
            .and_then(|open| self.servers[index].direct_conversation(&open.conversation_id))
            .is_some_and(|conversation| conversation.available)
    }

    fn clear_server_channel_selection(&mut self, index: usize) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        let Conn::Online(epoch) = server.chat.connection else {
            return;
        };
        let origin = server.origin.clone();
        let generation = server.generation;
        let _ = self.commands.send(Command::Text(
            origin,
            generation,
            text::Command::Request {
                epoch,
                request: TextRequest::ClearSelection,
            },
        ));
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
            .filter(|item| item.needs_reconciliation())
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
        let origin = self.servers[index].origin.clone();
        self.inline_autocomplete = None;
        self.prune_channel_drafts(&origin, &channels);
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
            if self.selected == Some(index) && self.servers[index].chat.direct.open.is_none() {
                self.clear_composer_context();
            }
            self.servers[index].chat.conversation = None;
            self.prune_media_state();
            return true;
        };
        if self.selected == Some(index) && self.servers[index].chat.direct.open.is_none() {
            self.clear_composer_context();
        }
        let origin = self.servers[index].origin.clone();
        let name = self.servers[index]
            .channel_name(&channel_id)
            .unwrap_or_default()
            .to_owned();
        let restore_channel = self.selected == Some(index)
            && self.servers[index].chat.direct.open.is_none()
            && !self.dm_view;
        let draft = if restore_channel {
            self.drafts
                .remove(&Self::draft_key(&origin, &channel_id))
                .unwrap_or_default()
        } else {
            String::new()
        };
        let read_marker = self.servers[index]
            .chat
            .channel_summaries
            .get(&channel_id)
            .and_then(|summary| summary.last_read_message_id);
        self.servers[index].chat.conversation = Some(Conversation {
            channel_id,
            visit: ConversationVisit::new(read_marker),
            ..Conversation::default()
        });
        self.prune_media_state();
        if restore_channel {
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
        self.message_text_context.clear();
        let origin = self.servers[index].origin.clone();
        let current = self.composer.read(cx).content.clone();
        self.servers[index].chat.direct.opening = None;
        let was_direct = self.servers[index]
            .chat
            .direct
            .open
            .as_ref()
            .map(|open| open.conversation_id.clone());
        if let Some(dm_id) = &was_direct {
            let key = Self::dm_draft_key(&origin, dm_id);
            if current.is_empty() {
                self.drafts.remove(&key);
            } else {
                self.drafts.insert(key, current.clone());
            }
            self.servers[index].chat.direct.open = None;
            self.servers[index].chat.direct.warning = None;
        }
        self.dm_picker_open = false;
        let same_channel = was_direct.is_none()
            && self.servers[index]
                .chat
                .conversation
                .as_ref()
                .is_some_and(|conversation| conversation.channel_id == channel_id);
        if same_channel {
            self.read_page(index, None);
            cx.notify();
            return;
        }
        if was_direct.is_none()
            && let Some(conversation) = &self.servers[index].chat.conversation
            && !current.is_empty()
        {
            self.drafts
                .insert(Self::draft_key(&origin, &conversation.channel_id), current);
        }
        self.clear_composer_context();
        let draft = self
            .drafts
            .remove(&Self::draft_key(&origin, &channel_id))
            .unwrap_or_default();
        let name = self.servers[index]
            .channel_name(&channel_id)
            .unwrap_or_default()
            .to_owned();
        let read_marker = self.servers[index]
            .chat
            .channel_summaries
            .get(&channel_id)
            .and_then(|summary| summary.last_read_message_id);
        self.servers[index].chat.conversation = Some(Conversation {
            channel_id: channel_id.clone(),
            visit: ConversationVisit::new(read_marker),
            ..Conversation::default()
        });
        self.prune_media_state();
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
        let was_join = self.show_join;
        self.show_join = false;
        if self.selected == Some(index) {
            if was_join {
                cx.notify();
            }
            return;
        }
        let current = self.composer.read(cx).content.clone();
        if let Some(old_idx) = self.selected {
            self.servers[old_idx].chat.direct.opening = None;
            let saved = if let Some(open) = self.servers[old_idx].chat.direct.open.as_ref() {
                Some((
                    Self::dm_draft_key(&self.servers[old_idx].origin, &open.conversation_id),
                    current.clone(),
                ))
            } else {
                self.servers[old_idx]
                    .chat
                    .conversation
                    .as_ref()
                    .map(|conv| {
                        (
                            Self::draft_key(&self.servers[old_idx].origin, &conv.channel_id),
                            current.clone(),
                        )
                    })
            };
            if let Some((key, draft)) = saved {
                if draft.is_empty() {
                    self.drafts.remove(&key);
                } else {
                    self.drafts.insert(key, draft);
                }
            }
            self.clear_server_channel_selection(old_idx);
        }
        self.clear_composer_context();
        self.selected = Some(index);
        let (draft, placeholder) = if let Some(open) = self.servers[index].chat.direct.open.as_ref()
        {
            let conversation_id = open.conversation_id.clone();
            let draft = self
                .drafts
                .remove(&Self::dm_draft_key(
                    &self.servers[index].origin,
                    &conversation_id,
                ))
                .unwrap_or_default();
            let name = self.servers[index]
                .direct_conversation(&conversation_id)
                .map(|conv| conv.member.display_name.clone())
                .unwrap_or_default();
            (draft, format!("Message to {name}"))
        } else {
            match &self.servers[index].chat.conversation {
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
            }
        };
        self.composer
            .update(cx, |input, cx| input.set_content(draft, placeholder, cx));
        self.request_direct_list(index);
        if self.servers[index].chat.direct.open.is_some() {
            self.read_direct(index, None);
        } else if !self.dm_view && self.servers[index].chat.conversation.is_some() {
            self.read_page(index, None);
        }
        let palette = self.palette();
        self.composer
            .update(cx, |input, _cx| input.apply_palette(palette));
        self.focus_composer = true;
        if self.show_settings {
            self.sync_theme_form(cx);
        }
        self.prune_media_state();
        cx.notify();
    }

    fn apply_attachment_fetched(
        &mut self,
        origin: Origin,
        attachment_id: String,
        kind: AttachmentKind,
        result: Result<Vec<u8>, AttachmentError>,
        cx: &mut Context<Self>,
    ) {
        let key = attachment_media_key(&origin, &attachment_id);
        if !self.attachment_is_live(&origin, &attachment_id) {
            self.media_pending.remove(&key);
            if self.audio_requested.as_deref() == Some(key.as_str()) {
                self.audio_requested = None;
            }
            return;
        }
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(error) => {
                self.media_pending.remove(&key);
                let message = error.message().to_owned();
                match kind {
                    AttachmentKind::Image => {
                        self.media_image_failed.insert(key);
                    }
                    AttachmentKind::Audio => {
                        if self.audio_requested.as_deref() == Some(key.as_str()) {
                            self.audio_requested = None;
                        }
                        self.media_errors.insert(key, message);
                    }
                    AttachmentKind::Video => {
                        if self.video_requested.as_deref() == Some(key.as_str()) {
                            self.video_requested = None;
                        }
                        self.media_errors.insert(key, message);
                    }
                    AttachmentKind::File => {
                        self.media_pending.remove(&key);
                    }
                }
                cx.notify();
                return;
            }
        };
        match kind {
            AttachmentKind::Image => {
                let task_origin = origin;
                let task_id = attachment_id;
                let task_key = key;
                cx.spawn(async move |this, cx| {
                    let decoded = cx
                        .background_executor()
                        .spawn(async move { media::decode_attachment_image(&bytes) })
                        .await;
                    let _ = this.update(cx, |state, cx| {
                        state.media_pending.remove(&task_key);
                        if !state.attachment_is_live(&task_origin, &task_id) {
                            return;
                        }
                        match decoded {
                            Ok(image) => {
                                state.media_images.insert(task_key.clone(), image);
                                state.media_errors.remove(&task_key);
                            }
                            Err(_) => {
                                state.media_image_failed.insert(task_key.clone());
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            AttachmentKind::Audio => {
                self.media_pending.remove(&key);
                self.media_audio_bytes.insert(key.clone(), bytes);
                self.media_errors.remove(&key);
                if self.audio_requested.as_deref() == Some(key.as_str()) {
                    self.audio_requested = None;
                    if let Some(active) = self.audio_playback.as_ref() {
                        if active.key != key {
                            active.control.stop();
                        }
                    }
                    if self
                        .audio_playback
                        .as_ref()
                        .is_some_and(|active| active.key != key)
                    {
                        self.audio_playback = None;
                    }
                    self.start_audio_playback(&key);
                }
                cx.notify();
            }
            AttachmentKind::Video => {
                let Some(attachment) = self.live_attachment(&origin, &attachment_id) else {
                    self.media_pending.remove(&key);
                    return;
                };
                let media_type = attachment.media_type;
                let inline = media_type == "video/mp4";
                let temp_dir = media::video_temp_dir(&self.profile_dir);
                if inline && self.video_requested.as_deref() != Some(key.as_str()) {
                    self.media_pending.remove(&key);
                    cx.notify();
                    return;
                }
                let task_origin = origin;
                let task_id = attachment_id;
                let task_key = key;
                cx.spawn(async move |this, cx| {
                    let created = cx
                        .background_executor()
                        .spawn(async move {
                            media::validate_video_bytes(&media_type, &bytes)?;
                            media::TempVideoFile::create(&bytes, &media_type, &temp_dir)
                        })
                        .await;
                    let _ = this.update(cx, |state, cx| {
                        state.media_pending.remove(&task_key);
                        if !state.attachment_is_live(&task_origin, &task_id) {
                            return;
                        }
                        if inline {
                            if state.video_requested.as_deref() == Some(task_key.as_str()) {
                                state.video_requested = None;
                                match created {
                                    Ok(temp) => {
                                        let view = cx.new(|cx| InlineVideo::new(temp, cx));
                                        state.inline_video = Some((task_key, view));
                                    }
                                    Err(message) => {
                                        state.media_errors.insert(task_key, message);
                                    }
                                }
                            }
                            cx.notify();
                            return;
                        }
                        match created {
                            Ok(temp) => {
                                let temp = Arc::new(temp);
                                match (state.video_opener)(temp.path(), Arc::clone(&temp)) {
                                    Ok(launch) => {
                                        state.video_playbacks.insert(
                                            task_key.clone(),
                                            VideoPlayback { temp, launch },
                                        );
                                        state.media_errors.remove(&task_key);
                                    }
                                    Err(message) => {
                                        state.media_errors.insert(task_key.clone(), message);
                                    }
                                }
                            }
                            Err(message) => {
                                state.media_errors.insert(task_key.clone(), message);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            AttachmentKind::File => {
                self.media_pending.remove(&key);
                cx.notify();
            }
        }
    }

    fn submit_composer(&mut self, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            self.submit_message_edit(cx);
            return;
        }
        let Some(index) = self.selected else {
            return;
        };
        let body = self.composer.read(cx).content.clone();
        if body.trim().is_empty() && self.staged_attachments.is_empty() {
            return;
        }
        let message_max_bytes = self.servers[index].message_max_bytes;
        if body.len() as u64 > message_max_bytes {
            self.attachment_error = Some(format!(
                "Messages must be at most {message_max_bytes} UTF-8 bytes."
            ));
            cx.notify();
            return;
        }
        let server = &self.servers[index];
        let Conn::Online(epoch) = server.chat.connection else {
            return;
        };
        let target = if let Some(open) = &server.chat.direct.open {
            if !self.direct_available(index) {
                return;
            }
            UploadTarget::Direct(open.conversation_id.clone())
        } else {
            if server.selected_channel_archived() {
                return;
            }
            let Some(conversation) = &server.chat.conversation else {
                return;
            };
            UploadTarget::Channel(conversation.channel_id.clone())
        };
        let direct = matches!(&target, UploadTarget::Direct(_));
        let mentions = if direct {
            self.pending_mentions.clear();
            Vec::new()
        } else {
            self.pending_mentions
                .drain(..)
                .map(|chip| chip.id)
                .collect()
        };
        let reply_to_id = self.pending_reply.take().map(|reply| reply.id);
        self.begin_pending_send(index, epoch, target, body, reply_to_id, mentions);
        let chat = &mut self.servers[index].chat;
        if direct {
            if let Some(open) = &chat.direct.open {
                open.scroll.scroll_to_bottom();
            }
            chat.direct.warning = None;
        } else {
            chat.scroll.scroll_to_bottom();
            chat.notice = None;
        }
        self.mention_picker_open = false;
        self.emote_picker_open = false;
        self.inline_autocomplete = None;
        self.attachment_error = None;
        self.composer.update(cx, |input, cx| {
            let placeholder = input.placeholder.clone();
            input.set_content(String::new(), placeholder, cx);
        });
        self.focus_composer = true;
        cx.notify();
    }

    fn expire_pending_all(&mut self) -> bool {
        let now = Instant::now();
        let mut changed = self.fail_unconfirmed_mutations(None, now);
        for index in 0..self.servers.len() {
            let mut expired = self.prune_expired_chat_messages(index, now);
            let server = &mut self.servers[index];
            for item in &mut server.chat.pending {
                expired |= item.mark_unconfirmed(now);
            }
            if expired {
                changed = true;
                self.prune_media_state();
                self.reconcile_server(index);
            }
        }
        changed
    }

    fn at_bottom(&self, index: usize) -> bool {
        let scroll = &self.servers[index].chat.scroll;
        scroll.offset().y <= -scroll.max_offset().y + px(2.0)
    }

    fn refresh_channel_visit_marker(&mut self, index: usize) {
        let chat = &mut self.servers[index].chat;
        if let Some(conversation) = &mut chat.conversation {
            conversation.visit.refresh_marker(|| {
                chat.channel_summaries
                    .get(&conversation.channel_id)
                    .and_then(|summary| summary.last_read_message_id)
            });
        }
    }

    fn note_scrolled(&mut self, index: usize) {
        if self.selected != Some(index) {
            return;
        }
        if let Some(open) = self.servers[index].chat.direct.open.as_mut() {
            let at_bottom = open.scroll.offset().y <= -open.scroll.max_offset().y + px(2.0);
            if at_bottom {
                open.visit.clear_unseen();
            }
            return;
        }
        let at_bottom = self.at_bottom(index);
        if at_bottom && let Some(conversation) = self.servers[index].chat.conversation.as_mut() {
            conversation.visit.clear_unseen();
        }
    }

    fn jump_to_present(&mut self, index: usize) {
        let scroll = if let Some(open) = self.servers[index].chat.direct.open.as_ref() {
            open.scroll.clone()
        } else {
            self.servers[index].chat.scroll.clone()
        };
        let max = scroll.max_offset();
        scroll.set_offset(gpui::point(px(0.0), -max.y));
        scroll.scroll_to_bottom();
        if let Some(open) = self.servers[index].chat.direct.open.as_mut() {
            open.visit.clear_unseen();
        } else if let Some(conversation) = self.servers[index].chat.conversation.as_mut() {
            conversation.visit.clear_unseen();
        }
    }

    fn insert_message(&mut self, index: usize, message: TextMessage) {
        let was_bottom = self.at_bottom(index);
        let author_id = message.author_id.clone();
        let own = self.servers[index].self_id == message.author_id;
        let channel_visible =
            self.selected == Some(index) && self.servers[index].chat.direct.open.is_none();
        let server = &mut self.servers[index];
        let inserted = server
            .chat
            .conversation
            .as_mut()
            .filter(|c| c.channel_id == message.channel_id && c.loaded)
            .map(|c| {
                c.messages.insert(message.id, message.into());
                c.visit
                    .note_live_message(own || was_bottom, channel_visible);
            })
            .is_some();
        if inserted {
            self.servers[index].chat.typing_peers.remove(&author_id);
        }
        if inserted && (own || was_bottom) {
            self.servers[index].chat.scroll.scroll_to_bottom();
        }
    }

    fn apply_text_update(&mut self, index: usize, update: text::Update, cx: &mut Context<Self>) {
        match update {
            text::Update::Connected { epoch, channels } => {
                self.message_menu = None;
                self.profile_popup = None;
                self.inline_autocomplete = None;
                let server = &mut self.servers[index];
                server.chat.connection = Conn::Online(epoch);
                server.chat.warning = None;
                server.chat.voice_presence = None;
                server.chat.online_members = None;
                server.chat.typing_peers.clear();
                server.chat.typing_sent = None;
                let channel_read_marker = server.chat.conversation.as_ref().and_then(|c| {
                    server
                        .chat
                        .channel_summaries
                        .get(&c.channel_id)
                        .and_then(|summary| summary.last_read_message_id)
                });
                if let Some(conversation) = &mut server.chat.conversation {
                    let channel_id = std::mem::take(&mut conversation.channel_id);
                    *conversation = Conversation {
                        channel_id,
                        visit: ConversationVisit::new(channel_read_marker),
                        ..Conversation::default()
                    };
                }
                server.chat.direct.list_awaiting = false;
                server.chat.direct.opening = None;
                server.chat.direct.warning = None;
                let direct_read_marker = server
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .and_then(|open| {
                        server
                            .chat
                            .direct
                            .conversations
                            .iter()
                            .find(|conversation| conversation.id == open.conversation_id)
                    })
                    .and_then(|conversation| conversation.last_read_message_id);
                if let Some(open) = &mut server.chat.direct.open {
                    // A missed delete may be outside the latest page. Don't merge cached history across connections.
                    *open = DirectChat {
                        visit: ConversationVisit::new(direct_read_marker),
                        ..DirectChat::new(std::mem::take(&mut open.conversation_id))
                    };
                }
                if self.selected == Some(index) {
                    self.pending_reply = None;
                    self.highlight_message = None;
                }
                self.set_channels(index, channels, cx);
                self.prune_media_state();
                if self.selected == Some(index)
                    && !self.dm_view
                    && self.servers[index].chat.direct.open.is_none()
                {
                    self.read_page(index, None);
                }
                self.reconcile_server(index);
                self.request_direct_list(index);
                if self.selected == Some(index) && self.servers[index].chat.direct.open.is_some() {
                    self.read_direct(index, None);
                }
            }
            text::Update::Disconnected(message) => {
                self.message_menu = None;
                self.profile_popup = None;
                self.inline_autocomplete = None;
                self.fail_unconfirmed_mutations(Some(index), Instant::now());
                let origin = self.servers[index].origin.clone();
                let channel_prefix = format!("channel|{}|", origin.as_str());
                let dm_prefix = format!("dm|{}|", origin.as_str());
                self.read_migrations_sent.retain(|key| {
                    !key.starts_with(&channel_prefix) && !key.starts_with(&dm_prefix)
                });
                let server = &mut self.servers[index];
                server.chat.connection = Conn::Offline(message);
                server.chat.voice_presence = None;
                server.chat.online_members = None;
                server.chat.expected.clear();
                server.chat.typing_peers.clear();
                server.chat.typing_sent = None;
                if let Some(conversation) = &mut server.chat.conversation {
                    conversation.awaiting = None;
                }
                for item in &mut server.chat.pending {
                    item.disconnected();
                }
                server.chat.direct.list_awaiting = false;
                server.chat.direct.opening = None;
                if let Some(open) = &mut server.chat.direct.open {
                    open.awaiting = None;
                }
            }
            text::Update::Event(event) => self.apply_text_event(index, event, cx),
            text::Update::MembershipLost | text::Update::MembershipUnknown => {}
        }
    }

    fn apply_text_event(&mut self, index: usize, event: TextEvent, cx: &mut Context<Self>) {
        match event {
            TextEvent::SelectionCleared | TextEvent::TypingAccepted => {}
            TextEvent::Typing {
                channel_id,
                member_id,
                member_name,
                typing,
            } => {
                if member_id == self.servers[index].self_id {
                    return;
                }
                let selected = self.selected == Some(index)
                    && !self.dm_view
                    && self.servers[index].chat.direct.open.is_none()
                    && self.servers[index]
                        .chat
                        .conversation
                        .as_ref()
                        .is_some_and(|conversation| conversation.channel_id == channel_id);
                if selected {
                    self.set_typing_peer(index, member_id, member_name, typing);
                    cx.notify();
                }
            }
            TextEvent::DirectTyping {
                conversation_id,
                member_id,
                member_name,
                typing,
            } => {
                if member_id == self.servers[index].self_id {
                    return;
                }
                let selected = self.selected == Some(index)
                    && self.dm_view
                    && self.direct_available(index)
                    && self.servers[index]
                        .chat
                        .direct
                        .open
                        .as_ref()
                        .is_some_and(|open| open.conversation_id == conversation_id);
                if selected {
                    self.set_typing_peer(index, member_id, member_name, typing);
                    cx.notify();
                }
            }
            TextEvent::PreviewUpdated {
                channel_id,
                message_id,
                preview,
            } => {
                self.apply_channel_preview(index, &channel_id, message_id, preview);
            }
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
                let latest_id = messages.iter().map(|message| message.id).max();
                let self_id = self.servers[index].self_id.clone();
                let jump_target = self
                    .pending_search_jump
                    .as_ref()
                    .filter(|jump| {
                        jump.requested
                            && jump.server_index == index
                            && jump.target == SearchJumpTarget::Channel(channel_id.clone())
                            && before == Some(jump.message_id.saturating_add(1))
                    })
                    .map(|jump| jump.message_id);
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
                        if !reveal_older || jump_target.is_some() {
                            conversation.messages.clear();
                        }
                        conversation
                            .messages
                            .extend(messages.into_iter().map(|m| (m.id, m.into())));
                        conversation.visit.observe_history(
                            before,
                            conversation.messages.values().map(|visible| {
                                (visible.message.id, visible.message.author_id.as_str())
                            }),
                            &self_id,
                        );
                        true
                    } else {
                        false
                    }
                };
                if matched {
                    self.prune_message_actions();
                }
                if matched && !reveal_older {
                    self.servers[index].chat.scroll.scroll_to_bottom();
                    let read_id = latest_id.or_else(|| {
                        self.servers[index]
                            .chat
                            .channel_summaries
                            .get(&channel_id)
                            .and_then(|summary| summary.latest_message_id)
                    });
                    self.advance_visit_read(index, VisitTarget::Channel(&channel_id), read_id);
                }
                if matched {
                    if let Some(target_id) = jump_target {
                        let found = self.servers[index].chat.conversation.as_ref().is_some_and(
                            |conversation| conversation.messages.contains_key(&target_id),
                        );
                        if found {
                            self.set_highlight_message(target_id);
                            self.servers[index].chat.scroll.scroll_to_bottom();
                        } else {
                            self.servers[index].chat.warning =
                                Some("The searched message is no longer available.".into());
                        }
                        self.pending_search_jump = None;
                    } else {
                        self.try_start_search_jump(cx);
                    }
                }
            }
            TextEvent::Message { message } => {
                let channel_id = message.channel_id.clone();
                let message_id = message.id;
                self.notify_channel_message(index, &message, cx);
                self.insert_message(index, message);
                self.advance_visit_read(index, VisitTarget::Channel(&channel_id), Some(message_id));
            }
            TextEvent::Accepted { send_id, message } => {
                if let Some(item) = self.acknowledge_pending(index, &send_id, cx)
                    && message.is_none()
                    && self.servers[index]
                        .chat
                        .conversation
                        .as_ref()
                        .is_some_and(|c| item.is_for_channel(&c.channel_id))
                {
                    self.servers[index].chat.notice =
                        Some("Send confirmed. The server no longer retains this message.".into());
                }
                if let Some(message) = message {
                    let channel_id = message.channel_id.clone();
                    let message_id = message.id;
                    self.insert_message(index, message);
                    self.advance_visit_read(
                        index,
                        VisitTarget::Channel(&channel_id),
                        Some(message_id),
                    );
                }
            }
            TextEvent::Reconciled { confirmed } => {
                self.servers[index].chat.expected.pop_front();
                self.reconcile_pending(index, &confirmed, cx);
            }
            TextEvent::SearchResults {
                request_id,
                query,
                results,
            } => {
                if matches!(
                    self.servers[index].chat.expected.front(),
                    Some(Expected::Search(expected)) if *expected == request_id
                ) {
                    self.servers[index].chat.expected.pop_front();
                }
                if let Some(state) = self.quick_search.as_mut()
                    && state.request_id == request_id
                    && state.query == query
                {
                    state.results = results;
                    state.pending = false;
                    state.error = None;
                    cx.notify();
                }
            }
            TextEvent::SearchRejected {
                request_id,
                message,
            } => {
                if matches!(
                    self.servers[index].chat.expected.front(),
                    Some(Expected::Search(expected)) if *expected == request_id
                ) {
                    self.servers[index].chat.expected.pop_front();
                }
                if let Some(state) = self.quick_search.as_mut()
                    && state.request_id == request_id
                {
                    state.pending = false;
                    state.error = Some(message);
                    cx.notify();
                }
            }
            TextEvent::Rejected {
                send_id: Some(id),
                message,
            } => self.reject_pending(index, &id, message),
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
                Some(Expected::DirectOpen) => {
                    self.servers[index].chat.direct.opening = None;
                    self.servers[index].chat.direct.list_error = Some(message);
                }
                Some(Expected::DirectList) => {
                    self.servers[index].chat.direct.list_awaiting = false;
                    self.servers[index].chat.direct.list_error = Some(message);
                }
                Some(Expected::DirectHistory {
                    conversation_id,
                    read_id,
                }) => {
                    let server = &mut self.servers[index];
                    let matched = server.chat.direct.open.as_ref().is_some_and(|open| {
                        open.conversation_id == conversation_id && open.awaiting == Some(read_id)
                    });
                    if matched {
                        if let Some(open) = server.chat.direct.open.as_mut() {
                            open.awaiting = None;
                        }
                        server.chat.direct.warning = Some(message);
                    }
                }
                Some(Expected::MigrationHistory { conversation_id }) => {
                    let origin = self.servers[index].origin.clone();
                    self.clear_legacy_dm_read(&Self::dm_read_key(&origin, &conversation_id));
                    self.read_migrations_sent.remove(&Self::migration_key(
                        &origin,
                        "dm",
                        &conversation_id,
                    ));
                }
                Some(Expected::Search(request_id)) => {
                    if let Some(state) = self.quick_search.as_mut()
                        && state.request_id == request_id
                    {
                        state.pending = false;
                        state.error = Some(message);
                        cx.notify();
                    }
                }
                None => {}
            },
            TextEvent::Channels { channels } => {
                let admin_sync = self.admin_origin.as_ref() == Some(&self.servers[index].origin);
                let admin_channels = admin_sync.then(|| channels.clone());
                let changed = self.set_channels(index, channels, cx);
                if let Some(channels) = admin_channels {
                    self.admin_channels = channels;
                    self.admin_channels_loaded = true;
                    self.admin_channel_error = None;
                    self.sort_admin_channels();
                    if self
                        .admin_channel_archive_confirm
                        .as_ref()
                        .is_some_and(|id| {
                            !self.admin_channels.iter().any(|channel| &channel.id == id)
                        })
                    {
                        self.admin_channel_archive_confirm = None;
                    }
                }
                self.prune_message_actions();
                if changed
                    && self.selected == Some(index)
                    && !self.dm_view
                    && self.servers[index].chat.direct.open.is_none()
                {
                    self.read_page(index, None);
                }
            }
            TextEvent::ChannelSummaries { channels } => {
                self.servers[index].chat.channel_summaries = channels
                    .into_iter()
                    .map(|summary| (summary.channel_id.clone(), summary))
                    .collect();
                self.refresh_channel_visit_marker(index);
                self.migrate_channel_reads(index);
            }
            TextEvent::ChannelSummaryUpdated { summary } => {
                let origin = self.servers[index].origin.clone();
                self.read_marker_rollbacks.remove(&Self::read_rollback_key(
                    &origin,
                    "channel",
                    &summary.channel_id,
                ));
                if summary.last_read_message_id.is_some() {
                    let key = Self::channel_read_key(&origin, &summary.channel_id);
                    self.clear_legacy_channel_read(&key);
                    self.read_migrations_sent.remove(&Self::migration_key(
                        &origin,
                        "channel",
                        &summary.channel_id,
                    ));
                }
                self.servers[index]
                    .chat
                    .channel_summaries
                    .insert(summary.channel_id.clone(), summary);
                self.refresh_channel_visit_marker(index);
            }
            TextEvent::ChannelActivity {
                channel_id,
                message_id,
                mentions_caller,
                unread_count,
                mention_count,
                author_id,
                author_name,
                body,
            } => {
                {
                    let server = &mut self.servers[index];
                    let summary = server
                        .chat
                        .channel_summaries
                        .entry(channel_id.clone())
                        .or_insert_with(|| ChannelSummary {
                            channel_id: channel_id.clone(),
                            latest_message_id: None,
                            latest_mention_id: None,
                            last_read_message_id: None,
                            unread_count: 0,
                            mention_count: 0,
                        });
                    if summary
                        .latest_message_id
                        .is_none_or(|latest| message_id > latest)
                    {
                        summary.latest_message_id = Some(message_id);
                    }
                    if mentions_caller
                        && summary
                            .latest_mention_id
                            .is_none_or(|latest| message_id > latest)
                    {
                        summary.latest_mention_id = Some(message_id);
                    }
                    summary.unread_count = unread_count;
                    summary.mention_count = mention_count;
                }
                self.advance_visit_read(index, VisitTarget::Channel(&channel_id), Some(message_id));
                self.notify_channel_activity(
                    index,
                    &channel_id,
                    message_id,
                    author_id,
                    author_name,
                    body,
                    mentions_caller,
                    cx,
                );
            }
            TextEvent::VoicePresence { rooms } => {
                self.servers[index].chat.voice_presence = Some(
                    rooms
                        .into_iter()
                        .map(|room| (room.channel_id, room.participants))
                        .collect(),
                );
            }
            TextEvent::OnlinePresence { members } => {
                self.servers[index].chat.online_members = Some(members.into_iter().collect());
            }
            TextEvent::DirectConversation { conversation } => {
                if matches!(
                    self.servers[index].chat.expected.front(),
                    Some(Expected::DirectOpen)
                ) {
                    self.servers[index].chat.expected.pop_front();
                }
                let target = self.servers[index].chat.direct.opening.take();
                let conversation_id = conversation.id.clone();
                let member_id = conversation.member.id.clone();
                self.upsert_direct_conversation(index, conversation);
                if self.selected == Some(index) && target.as_deref() == Some(member_id.as_str()) {
                    self.select_dm(index, conversation_id, cx);
                }
            }
            TextEvent::DirectConversations { conversations } => {
                if matches!(
                    self.servers[index].chat.expected.front(),
                    Some(Expected::DirectList)
                ) {
                    self.servers[index].chat.expected.pop_front();
                }
                let origin = self.servers[index].origin.clone();
                let list_was_loaded = self.servers[index].chat.direct.list_loaded;
                let mut notify_conversations = Vec::new();
                for conversation in &conversations {
                    if self.observe_direct_last_message(index, conversation, list_was_loaded) {
                        notify_conversations.push(conversation.clone());
                    }
                }
                self.prune_direct_drafts(&origin, &conversations);
                let read_target = {
                    let server = &mut self.servers[index];
                    server.chat.direct.list_awaiting = false;
                    server.chat.direct.list_loaded = true;
                    server.chat.direct.list_error = None;
                    server.chat.direct.conversations = conversations;
                    Self::sort_direct_conversations(&mut server.chat.direct.conversations);
                    let direct = &mut server.chat.direct;
                    direct.open.as_mut().and_then(|open| {
                        let listed = direct
                            .conversations
                            .iter()
                            .find(|c| c.id == open.conversation_id);
                        // Use the list snapshot, not individual read acknowledgements.
                        open.visit
                            .refresh_marker(|| listed.and_then(|c| c.last_read_message_id));
                        let conversation = listed.filter(|c| c.unread_count > 0)?;
                        let message = conversation.last_message.as_ref()?;
                        Some((conversation.id.clone(), message.id))
                    })
                };
                self.refresh_direct_last_deadlines(index, Instant::now());
                self.refresh_channel_visit_marker(index);
                self.prune_message_actions();
                if let Some((conversation_id, message_id)) = read_target {
                    self.advance_visit_read(
                        index,
                        VisitTarget::Direct(&conversation_id),
                        Some(message_id),
                    );
                }
                self.migrate_dm_reads(index);
                for conversation in notify_conversations {
                    self.notify_direct_conversation(index, &conversation, cx);
                }
            }
            TextEvent::DirectConversationUpdated { conversation } => {
                let origin = self.servers[index].origin.clone();
                let conversation_id = conversation.id.clone();
                if self.observe_direct_last_message(index, &conversation, true) {
                    self.notify_direct_conversation(index, &conversation, cx);
                }
                self.read_marker_rollbacks.remove(&Self::read_rollback_key(
                    &origin,
                    "direct",
                    &conversation_id,
                ));
                if conversation.last_read_message_id.is_some() {
                    self.clear_legacy_dm_read(&Self::dm_read_key(&origin, &conversation_id));
                    self.read_migrations_sent.remove(&Self::migration_key(
                        &origin,
                        "dm",
                        &conversation_id,
                    ));
                }
                let last_message = conversation.last_message.clone();
                self.upsert_direct_conversation(index, conversation);
                if let Some(message) = last_message {
                    let self_id = self.servers[index].self_id.clone();
                    let visible = self.selected == Some(index)
                        && self.servers[index]
                            .chat
                            .direct
                            .open
                            .as_ref()
                            .is_some_and(|open| open.conversation_id == conversation_id);
                    let own = message.author_id == self_id;
                    let message_id = message.id;
                    let author_id = message.author_id.clone();
                    let inserted = if let Some(open) = self.servers[index]
                        .chat
                        .direct
                        .open
                        .as_mut()
                        .filter(|open| open.conversation_id == conversation_id)
                    {
                        let latest = open.messages.keys().next_back().copied().unwrap_or(0);
                        let is_latest = message_id > latest;
                        let mut newly_latest = false;
                        if !open.messages.contains_key(&message_id) {
                            let was_bottom =
                                open.scroll.offset().y <= -open.scroll.max_offset().y + px(2.0);
                            open.messages
                                .insert(message_id, DirectVisible::from(message));
                            if is_latest {
                                if own || was_bottom {
                                    open.scroll.scroll_to_bottom();
                                }
                                open.visit.note_live_message(own || was_bottom, visible);
                                newly_latest = true;
                            }
                        }
                        newly_latest
                    } else {
                        false
                    };
                    if inserted {
                        self.servers[index].chat.typing_peers.remove(&author_id);
                        if visible {
                            self.advance_visit_read(
                                index,
                                VisitTarget::Direct(&conversation_id),
                                Some(message_id),
                            );
                        }
                    }
                }
            }
            TextEvent::DirectHistory {
                conversation_id,
                before,
                messages,
                has_more,
            } => {
                if matches!(
                    self.servers[index].chat.expected.front(),
                    Some(Expected::MigrationHistory { conversation_id: expected })
                        if expected == &conversation_id
                ) {
                    self.servers[index].chat.expected.pop_front();
                    self.migrate_dm_messages(index, &conversation_id, &messages, has_more);
                    return;
                }
                let valid = matches!(
                    self.servers[index].chat.expected.front(),
                    Some(Expected::DirectHistory { conversation_id: expected, .. })
                        if expected == &conversation_id
                );
                if !valid {
                    return;
                }
                let read_id = match self.servers[index].chat.expected.pop_front() {
                    Some(Expected::DirectHistory { read_id, .. }) => read_id,
                    _ => return,
                };
                let self_id = self.servers[index].self_id.clone();
                let jump_target = self
                    .pending_search_jump
                    .as_ref()
                    .filter(|jump| {
                        jump.requested
                            && jump.server_index == index
                            && jump.target == SearchJumpTarget::Direct(conversation_id.clone())
                            && before == Some(jump.message_id.saturating_add(1))
                    })
                    .map(|jump| jump.message_id);
                let mut latest_message_id = None;
                let matched = {
                    let server = &mut self.servers[index];
                    let Some(open) = server.chat.direct.open.as_mut() else {
                        return;
                    };
                    if open.conversation_id != conversation_id || open.awaiting != Some(read_id) {
                        return;
                    }
                    let was_bottom =
                        open.scroll.offset().y <= -open.scroll.max_offset().y + px(2.0);
                    let latest = before.is_none();
                    let before_max = open.messages.keys().next_back().copied().unwrap_or(0);
                    if jump_target.is_some() {
                        open.messages.clear();
                        open.loaded = true;
                        open.has_more = has_more;
                        open.oldest = messages.first().map(|message| message.id);
                    } else if latest {
                        let first = messages.first().map(|message| message.id);
                        let overlaps = messages.is_empty()
                            || messages.iter().any(|message| {
                                open.messages.contains_key(&message.id) || message.id <= before_max
                            });
                        if !open.loaded {
                            // Live messages that arrived while history was loading
                            // stay in the map and merge with this page.
                            open.loaded = true;
                            open.has_more = has_more;
                            open.oldest = first;
                        } else if !messages.is_empty() && !overlaps {
                            // No overlap with held messages (a gap larger than a
                            // page): start over from this latest page and walk
                            // back with Load older.
                            open.messages.clear();
                            open.oldest = first;
                            open.has_more = has_more;
                        } else {
                            if let Some(first) = first {
                                open.oldest = Some(open.oldest.map_or(first, |old| old.min(first)));
                            }
                            if open.messages.is_empty() {
                                open.has_more = has_more;
                            }
                        }
                    } else {
                        open.oldest = match (open.oldest, messages.first().map(|m| m.id)) {
                            (Some(a), Some(b)) => Some(a.min(b)),
                            (None, b) => b,
                            (a, None) => a,
                        };
                        open.has_more = has_more;
                    }
                    for message in messages {
                        open.messages
                            .insert(message.id, DirectVisible::from(message));
                    }
                    open.awaiting = None;
                    open.visit.observe_history(
                        before,
                        open.messages.values().map(|visible| {
                            (visible.message.id, visible.message.author_id.as_str())
                        }),
                        &self_id,
                    );
                    if latest && let Some(newest) = open.messages.values().next_back() {
                        let id = newest.message.id;
                        if id > before_max && (newest.message.author_id == self_id || was_bottom) {
                            open.scroll.scroll_to_bottom();
                        }
                        latest_message_id = Some(id);
                    }
                    true
                };
                if matched {
                    self.prune_message_actions();
                    self.servers[index].chat.direct.warning = None;
                    if self.selected == Some(index) && before.is_none() {
                        self.advance_visit_read(
                            index,
                            VisitTarget::Direct(&conversation_id),
                            latest_message_id,
                        );
                        self.migrate_dm_from_open_history(index, &conversation_id);
                    }
                    self.prune_media_state();
                    if let Some(target_id) = jump_target {
                        let found = self.servers[index]
                            .chat
                            .direct
                            .open
                            .as_ref()
                            .is_some_and(|open| open.messages.contains_key(&target_id));
                        if found {
                            self.set_highlight_message(target_id);
                            if let Some(open) = self.servers[index].chat.direct.open.as_ref() {
                                open.scroll.scroll_to_bottom();
                            }
                        } else {
                            self.servers[index].chat.direct.warning =
                                Some("The searched message is no longer available.".into());
                        }
                        self.pending_search_jump = None;
                    } else {
                        self.try_start_search_jump(cx);
                    }
                }
            }
            TextEvent::DirectAccepted { send_id, message } => {
                if let Some(item) = self.acknowledge_pending(index, &send_id, cx)
                    && message.is_none()
                    && self.servers[index]
                        .chat
                        .direct
                        .open
                        .as_ref()
                        .is_some_and(|open| item.is_for_direct(&open.conversation_id))
                {
                    self.servers[index].chat.direct.warning =
                        Some("Send confirmed. The server no longer retains this message.".into());
                }
                if let Some(message) = message {
                    let conversation_id = message.conversation_id.clone();
                    let message_id = message.id;
                    if let Some(conversation) = self.servers[index]
                        .chat
                        .direct
                        .conversations
                        .iter_mut()
                        .find(|conversation| conversation.id == conversation_id)
                        && conversation
                            .last_message
                            .as_ref()
                            .is_none_or(|last| message_id > last.id)
                    {
                        conversation.last_message = Some(message.clone());
                    }
                    Self::sort_direct_conversations(
                        &mut self.servers[index].chat.direct.conversations,
                    );
                    self.refresh_direct_last_deadlines(index, Instant::now());
                    let self_id = self.servers[index].self_id.clone();
                    let visible = self.selected == Some(index);
                    let author_id = message.author_id.clone();
                    let mut inserted = false;
                    if let Some(open) = self.servers[index]
                        .chat
                        .direct
                        .open
                        .as_mut()
                        .filter(|open| open.conversation_id == conversation_id)
                    {
                        let was_bottom =
                            open.scroll.offset().y <= -open.scroll.max_offset().y + px(2.0);
                        let own = message.author_id == self_id;
                        open.messages
                            .insert(message.id, DirectVisible::from(message));
                        if own || was_bottom {
                            open.scroll.scroll_to_bottom();
                        }
                        open.visit.note_live_message(own || was_bottom, visible);
                        inserted = true;
                    }
                    if inserted {
                        self.servers[index].chat.typing_peers.remove(&author_id);
                        self.advance_visit_read(
                            index,
                            VisitTarget::Direct(&conversation_id),
                            Some(message_id),
                        );
                    }
                }
            }
            event @ (TextEvent::EditAccepted { .. }
            | TextEvent::DeleteAccepted { .. }
            | TextEvent::DirectEditAccepted { .. }
            | TextEvent::DirectDeleteAccepted { .. }
            | TextEvent::MutationRejected { .. }
            | TextEvent::MessageEdited { .. }
            | TextEvent::MessageDeleted { .. }
            | TextEvent::DirectMessageEdited { .. }
            | TextEvent::DirectMessageDeleted { .. }) => {
                self.apply_message_mutation(index, event, cx)
            }
            TextEvent::ReadMarkerRejected {
                channel_id,
                conversation_id,
                message,
            } => {
                let origin = self.servers[index].origin.clone();
                if let Some(channel_id) = channel_id {
                    let key = Self::read_rollback_key(&origin, "channel", &channel_id);
                    if let Some(ReadMarkerRollback::Channel(summary)) =
                        self.read_marker_rollbacks.remove(&key)
                    {
                        self.servers[index]
                            .chat
                            .channel_summaries
                            .insert(channel_id.clone(), summary);
                    }
                    self.servers[index].chat.notice = Some(message.clone());
                    self.clear_legacy_channel_read(&Self::channel_read_key(&origin, &channel_id));
                    self.read_migrations_sent.remove(&Self::migration_key(
                        &origin,
                        "channel",
                        &channel_id,
                    ));
                }
                if let Some(conversation_id) = conversation_id {
                    let key = Self::read_rollback_key(&origin, "direct", &conversation_id);
                    if let Some(ReadMarkerRollback::Direct(conversation)) =
                        self.read_marker_rollbacks.remove(&key)
                    {
                        if let Some(current) = self.servers[index]
                            .chat
                            .direct
                            .conversations
                            .iter_mut()
                            .find(|current| current.id == conversation_id)
                        {
                            *current = conversation;
                        }
                    }
                    self.servers[index].chat.direct.warning = Some(message.clone());
                    self.clear_legacy_dm_read(&Self::dm_read_key(&origin, &conversation_id));
                    self.read_migrations_sent.remove(&Self::migration_key(
                        &origin,
                        "dm",
                        &conversation_id,
                    ));
                }
            }
            TextEvent::MembershipRemoved => {}
        }
    }

    fn default_palette(&self) -> Palette {
        self.default_theme.resolved_palette(self.system_palette)
    }

    fn active_server_palette(&self) -> Option<Palette> {
        if self.show_join {
            return None;
        }
        self.selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| server.theme.as_ref())
            .and_then(resolve_server_theme)
    }

    fn palette(&self) -> Palette {
        self.active_server_palette()
            .unwrap_or_else(|| self.default_palette())
    }

    fn upsert_home(&mut self, origin: Origin, ready: ReadyServer, cx: &mut Context<Self>) -> usize {
        if self.admin_denied_origin.as_ref() == Some(&origin) {
            self.admin_denied_origin = None;
        }
        let generation = ready.generation;
        if let Some(version) = ready.version {
            self.server_versions.insert(origin.clone(), version);
        }
        let Home {
            server_name,
            membership,
            members,
            channels,
            server_icon,
            theme,
            upload_max_bytes,
            message_max_bytes,
            emotes,
            channel_summaries,
        } = ready.home;
        self.prune_channel_drafts(&origin, &channels);
        let self_id = membership.id.clone();
        // A refresh proves the server is reachable again; allow one retry
        // for thumbnails that failed while it was offline or unreachable.
        let reachable: Vec<String> = server_icon
            .clone()
            .into_iter()
            .chain(members.iter().filter_map(|member| member.avatar.clone()))
            .chain(membership.avatar.clone())
            .chain(emotes.iter().map(|emote| emote.url.clone()))
            .collect();
        self.thumbnail_failed.retain(|url| !reachable.contains(url));
        let previous_theme = self
            .servers
            .iter()
            .find(|server| server.origin == origin)
            .map(|server| server.theme.clone());
        let mut entry = ShellServer {
            origin: origin.clone(),
            name: Some(server_name),
            theme,
            server_icon,
            emotes,
            channels,
            members,
            membership: Some(membership),
            self_id,
            generation,
            upload_max_bytes,
            message_max_bytes,
            signed_out: false,
            removed: None,
            unavailable: None,
            chat: ChatData::default(),
        };
        let theme_changed = previous_theme.is_none_or(|old| old != entry.theme);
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
        if matches!(self.servers[index].chat.connection, Conn::Online(_)) {
            for summary in channel_summaries {
                self.servers[index]
                    .chat
                    .channel_summaries
                    .entry(summary.channel_id.clone())
                    .or_insert(summary);
            }
        } else {
            self.servers[index].chat.channel_summaries = channel_summaries
                .into_iter()
                .map(|summary| (summary.channel_id.clone(), summary))
                .collect();
        }
        if self.servers[index].chat.conversation.is_none() {
            let channels = self.servers[index].channels.clone();
            self.set_channels(index, channels, cx);
        }
        if self.selected == Some(index) {
            let palette = self.palette();
            self.composer
                .update(cx, |input, _cx| input.apply_palette(palette));
        }
        if theme_changed && self.show_settings && self.selected == Some(index) {
            self.sync_theme_form(cx);
        }
        self.prune_message_actions();
        self.prune_thumbnails();
        self.loaded = true;
        index
    }

    fn signin_for(&mut self, index: usize, cx: &mut Context<Self>) {
        self.leave_dm_view(cx);
        self.dismiss_settings();
        self.show_join = true;
        if !self.joining {
            self.reset_join_form(cx);
            let origin = self.servers[index].origin.as_str().to_owned();
            self.join_mode = JoinMode::SignIn;
            self.join_origin.update(cx, |input, cx| {
                input.set_content(origin, "https://voice.example.com".into(), cx)
            });
            self.focus_join = Some(JoinField::Username);
        }
        cx.notify();
    }

    fn invite_for(&mut self, index: usize, cx: &mut Context<Self>) {
        self.leave_dm_view(cx);
        self.dismiss_settings();
        self.show_join = true;
        if !self.joining {
            self.reset_join_form(cx);
            let origin = self.servers[index].origin.as_str().to_owned();
            self.join_origin.update(cx, |input, cx| {
                input.set_content(origin, "https://voice.example.com".into(), cx)
            });
            self.focus_join = Some(JoinField::Invite);
        }
        cx.notify();
    }

    fn open_join(&mut self, cx: &mut Context<Self>) {
        if let Some(call) = self.voice.active().filter(|call| call.screen.watching) {
            let _ = self.commands.send(Command::Voice(
                call.origin.clone(),
                call.generation,
                voice::Command::StopWatchingScreen { id: call.id },
            ));
        }
        self.leave_dm_view(cx);
        self.show_join = true;
        self.dismiss_settings();
        self.stop_device_tests();
        if self.join_error.is_none() && !self.joining {
            self.join_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
            self.focus_join = Some(JoinField::Origin);
        }
        cx.notify();
    }

    fn reset_join_form(&mut self, cx: &mut Context<Self>) {
        self.joining = false;
        self.join_mode = JoinMode::Join;
        self.join_error = None;
        self.join_scroll.set_offset(gpui::point(px(0.0), px(0.0)));
        for entity in [
            &self.join_origin,
            &self.join_invite,
            &self.join_display_name,
            &self.join_username,
            &self.join_reset_token,
            &self.join_password,
        ] {
            entity.update(cx, |input, cx| input.clear(cx));
        }
    }

    fn show_join_error(&mut self, message: impl Into<String>, field: JoinField) {
        self.join_error = Some((field, message.into()));
        self.focus_join = Some(field);
    }

    fn toggle_remember_me(&mut self, cx: &mut Context<Self>) {
        self.remember_me = !self.remember_me;
        if !self.remember_me {
            self.plaintext_credentials.clear();
        }
        let remember = self.remember_me;
        let _ = self.commands.send(Command::SetRememberMe(remember));
        cx.notify();
    }

    fn submit_join(&mut self, cx: &mut Context<Self>) {
        if self.joining {
            return;
        }
        let mode = self.join_mode;
        let command = build_join_command(
            mode,
            self.join_origin.read(cx).value(),
            self.join_invite.read(cx).value(),
            self.join_display_name.read(cx).value(),
            self.join_username.read(cx).value(),
            self.join_reset_token.read(cx).value(),
            self.join_password.read(cx).value(),
        );
        match command {
            Ok(command) => {
                self.join_error = None;
                self.joining = true;
                let _ = self.commands.send(command);
                self.join_password.update(cx, |input, cx| input.clear(cx));
                match mode {
                    JoinMode::Join => {
                        self.join_invite.update(cx, |input, cx| input.clear(cx));
                        self.join_display_name
                            .update(cx, |input, cx| input.clear(cx));
                    }
                    JoinMode::ResetPassword => {
                        self.join_reset_token
                            .update(cx, |input, cx| input.clear(cx));
                    }
                    JoinMode::SignIn => {}
                }
                cx.notify();
            }
            Err((message, field)) => {
                self.show_join_error(message, field);
                cx.notify();
            }
        }
    }

    fn sync_server_address_form(&mut self, origin: &Origin, cx: &mut Context<Self>) {
        if self.server_address_origin.as_ref() == Some(origin) {
            return;
        }
        let address = self
            .servers
            .iter()
            .find(|server| &server.origin == origin)
            .map(|server| server.address().to_owned())
            .unwrap_or_default();
        self.server_address_origin = Some(origin.clone());
        self.server_address_input.update(cx, |input, cx| {
            input.set_content(address, "https://voice.example.com".into(), cx)
        });
    }

    fn submit_selected_server_address(&mut self, cx: &mut Context<Self>) {
        if let Some(origin) = self
            .selected
            .and_then(|index| self.servers.get(index))
            .map(|server| server.origin.clone())
        {
            self.submit_server_address(origin, cx);
        }
    }

    fn submit_server_address(&mut self, origin: Origin, cx: &mut Context<Self>) {
        if self.server_address_busy.is_some() {
            return;
        }
        let raw = self.server_address_input.read(cx).value().trim().to_owned();
        let Some(new_origin) = Origin::parse(&raw) else {
            self.server_address_error = Some((origin, ORIGIN_ERROR.to_owned()));
            cx.notify();
            return;
        };
        let Some(current_address) = self
            .servers
            .iter()
            .find(|server| server.origin == origin)
            .map(|server| server.address().to_owned())
        else {
            self.server_address_error = Some((
                origin,
                "That server is no longer in this profile.".to_owned(),
            ));
            cx.notify();
            return;
        };
        if new_origin == origin {
            if self
                .server_address_error
                .as_ref()
                .is_some_and(|(error_origin, _)| error_origin == &origin)
            {
                self.server_address_error = None;
            }
            self.server_address_input.update(cx, |input, cx| {
                input.set_content(current_address, "https://voice.example.com".into(), cx)
            });
            cx.notify();
            return;
        }
        if self
            .servers
            .iter()
            .any(|server| server.origin == new_origin && server.origin != origin)
        {
            self.server_address_error = Some((
                origin,
                "Another server is already added at that address.".to_owned(),
            ));
            cx.notify();
            return;
        }
        self.server_address_error = None;
        self.server_address_busy = Some(origin.clone());
        if self
            .commands
            .send(Command::ChangeServerAddress {
                origin: origin.clone(),
                new_origin,
            })
            .is_err()
        {
            self.server_address_busy = None;
            self.server_address_error = Some((
                origin,
                "Could not reach the profile worker. Try again.".to_owned(),
            ));
        }
        cx.notify();
    }

    fn apply_server_address_changed(
        &mut self,
        old: Origin,
        new_origin: Origin,
        cx: &mut Context<Self>,
    ) {
        if old == new_origin {
            if self.server_address_busy.as_ref() == Some(&old) {
                self.server_address_busy = None;
            }
            cx.notify();
            return;
        }
        let Some(index) = self.servers.iter().position(|server| server.origin == old) else {
            if self.server_address_busy.as_ref() == Some(&old) {
                self.server_address_busy = None;
            }
            cx.notify();
            return;
        };
        self.voice_membership_ended(&old, cx);
        self.clear_composer_context();
        self.call_device_menu = None;
        self.call_devices = None;
        self.device_rejoin_warning = None;
        let changed_drafts = rekey_prefix(&mut self.drafts, old.as_str(), new_origin.as_str())
            | rekey_prefix(&mut self.pending_drafts, old.as_str(), new_origin.as_str());
        rekey_prefix(&mut self.member_gains, old.as_str(), new_origin.as_str());
        self.read_marker_rollbacks
            .retain(|key, _| !key.starts_with(old.as_str()));
        let channel_reads_changed = rekey_prefix(
            &mut self.legacy_channel_reads,
            &format!("{}|channel|", old.as_str()),
            &format!("{}|channel|", new_origin.as_str()),
        );
        let dm_reads_changed = rekey_prefix(
            &mut self.legacy_dm_reads,
            &format!("{}|dm|", old.as_str()),
            &format!("{}|dm|", new_origin.as_str()),
        );
        if channel_reads_changed {
            save_read_map(
                &self.profile_dir,
                "channel-reads.json",
                &self.legacy_channel_reads,
            );
        }
        if dm_reads_changed {
            save_read_map(&self.profile_dir, "dm-reads.json", &self.legacy_dm_reads);
        }
        if self.dm_filter.as_ref() == Some(&old) {
            self.dm_filter = None;
        }
        self.server_versions.remove(&old);
        let dm_notification_keys: Vec<(Origin, String)> = self
            .dm_notification_last
            .keys()
            .filter(|(origin, _)| origin == &old)
            .cloned()
            .collect();
        for key in dm_notification_keys {
            if let Some(value) = self.dm_notification_last.remove(&key) {
                self.dm_notification_last
                    .insert((new_origin.clone(), key.1), value);
            }
        }
        if self
            .admin_origin
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.admin_origin = None;
            self.admin_members.clear();
            self.admin_token = None;
            self.reset_admin_invite_state();
            self.admin_error = None;
            self.admin_attachment_error = None;
            self.admin_attachment_notice = None;
            self.admin_attachment_limits_for = None;
            self.admin_attachment_saved_request = false;
            self.attachment_upload_limit
                .update(cx, |input, cx| input.clear(cx));
            self.attachment_storage_limit
                .update(cx, |input, cx| input.clear(cx));
            self.attachment_message_limit
                .update(cx, |input, cx| input.clear(cx));
            self.admin_emote_name
                .update(cx, |input, cx| input.clear(cx));
            self.admin_emote_file = None;
            self.admin_emote_picking = false;
            self.admin_emote_busy = None;
            self.admin_emote_error = None;
            self.admin_emote_notice = None;
            self.admin_emote_delete_confirm = None;
            self.admin_remove_confirm = None;
            self.admin_channels.clear();
            self.admin_channels_loaded = false;
            self.admin_channel_renaming = None;
            self.admin_channel_archive_confirm = None;
            self.admin_channel_busy = None;
            self.admin_channel_pending = None;
            self.admin_channel_error = None;
            self.admin_channel_notice = None;
            self.admin_channel_create_name
                .update(cx, |input, cx| input.clear(cx));
            self.admin_channel_rename_input
                .update(cx, |input, cx| input.clear(cx));
        }
        if self
            .display_name_origin
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.display_name_origin = None;
            self.display_name_error = None;
        }
        if self
            .account_checked_origin
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.account_checked_origin = None;
        }
        if self
            .upgrade_origin
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.reset_upgrade_form(None, cx);
        }
        if self
            .sign_out_confirm
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.sign_out_confirm = None;
        }
        if self
            .sign_out_pending
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.sign_out_pending = None;
        }
        self.sign_out_error = self
            .sign_out_error
            .take()
            .filter(|(origin, _)| origin != &old && origin != &new_origin);
        if self
            .leave_confirm
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.leave_confirm = None;
        }
        if self
            .leave_pending
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.leave_pending = None;
        }
        self.leave_error = self
            .leave_error
            .take()
            .filter(|(origin, _)| origin != &old && origin != &new_origin);
        if self
            .appearance_busy
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.appearance_busy = None;
        }
        if self
            .appearance_picking
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.appearance_picking = None;
        }
        self.appearance_success = None;
        self.appearance_error = self
            .appearance_error
            .take()
            .filter(|(origin, _, _)| origin != &old && origin != &new_origin);
        self.appearance_notice = self
            .appearance_notice
            .take()
            .filter(|(origin, _, _)| origin != &old && origin != &new_origin);
        if self
            .admin_denied_origin
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.admin_denied_origin = None;
        }
        self.compatibility_actions.remove(&old);
        self.compatibility_actions.remove(&new_origin);
        let mut preferences = self.notifications.preferences().clone();
        preferences.migrate_origin(&old, &new_origin);
        self.notifications.set_preferences(preferences);
        self.save_notification_preferences();
        self.server_layout.rename_origin(&old, &new_origin);
        let server = &mut self.servers[index];
        server.origin = new_origin.clone();
        server.signed_out = true;
        server.removed = None;
        server.unavailable = None;
        server.membership = None;
        server.members.clear();
        server.name = None;
        server.theme = None;
        server.server_icon = None;
        server.emotes.clear();
        server.channels.clear();
        server.self_id.clear();
        server.generation = 0;
        server.upload_max_bytes = 0;
        server.message_max_bytes = 0;
        server.chat = ChatData::default();
        self.persist_server_layout();
        self.prune_thumbnails();
        self.prune_media_state();
        if changed_drafts {
            self.draft_observed = None;
            self.flush_drafts(cx);
        }
        if self.server_address_busy.as_ref() == Some(&old) {
            self.server_address_busy = None;
        }
        if self
            .server_address_error
            .as_ref()
            .is_some_and(|(origin, _)| origin == &old || origin == &new_origin)
        {
            self.server_address_error = None;
        }
        if self
            .server_address_origin
            .as_ref()
            .is_some_and(|origin| origin == &old || origin == &new_origin)
        {
            self.server_address_origin = Some(new_origin.clone());
            self.server_address_input.update(cx, |input, cx| {
                input.set_content(
                    new_origin.as_str().trim_end_matches('/').to_owned(),
                    "https://voice.example.com".into(),
                    cx,
                )
            });
        }
        self.sync_theme_form(cx);
        cx.notify();
    }

    fn submit_upgrade(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = self.upgrade_origin.clone() else {
            return;
        };
        let username = self.upgrade_username.read(cx).value().trim().to_owned();
        let password = self.upgrade_password.read(cx).value().to_owned();
        if username.is_empty() {
            self.upgrade_error = Some("Enter a username.".into());
            self.focus_upgrade = Some(UpgradeField::Username);
            cx.notify();
            return;
        }
        if !(8..=128).contains(&password.chars().count()) {
            self.upgrade_error = Some("Use a password between 8 and 128 characters.".into());
            self.focus_upgrade = Some(UpgradeField::Password);
            cx.notify();
            return;
        }
        self.upgrade_error = None;
        let _ = self.commands.send(Command::UpgradeAccount(
            origin,
            UpgradeRequest { username, password },
        ));
        self.upgrade_password
            .update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    fn reset_upgrade_form(&mut self, origin: Option<Origin>, cx: &mut Context<Self>) {
        self.upgrade_origin = origin;
        self.upgrade_error = None;
        self.upgrade_username
            .update(cx, |input, cx| input.clear(cx));
        self.upgrade_password
            .update(cx, |input, cx| input.clear(cx));
    }

    fn submit_sign_out(&mut self, origin: Origin, cx: &mut Context<Self>) {
        if self.sign_out_confirm.as_ref() != Some(&origin)
            || self.sign_out_pending.as_ref() == Some(&origin)
        {
            return;
        }
        self.sign_out_confirm = None;
        self.sign_out_pending = Some(origin.clone());
        if self
            .commands
            .send(Command::SignOut(origin.clone()))
            .is_err()
        {
            self.sign_out_pending = None;
            self.sign_out_error = Some((origin, "The background worker stopped.".to_owned()));
        }
        cx.notify();
    }

    fn submit_leave(&mut self, origin: Origin, cx: &mut Context<Self>) {
        if self.leave_confirm.as_ref() != Some(&origin) || self.leave_pending.is_some() {
            return;
        }
        self.leave_confirm = None;
        self.leave_pending = Some(origin.clone());
        self.leave_error = None;
        if self.commands.send(Command::Leave(origin.clone())).is_err() {
            self.leave_pending = None;
            self.leave_error = Some((origin, "The background worker stopped.".to_owned()));
        }
        cx.notify();
    }

    fn handle_server_left(&mut self, origin: Origin, cleared: bool, cx: &mut Context<Self>) {
        if self.leave_pending.as_ref() == Some(&origin) {
            self.leave_pending = None;
        }
        if self.leave_confirm.as_ref() == Some(&origin) {
            self.leave_confirm = None;
        }
        self.leave_error = None;
        self.voice_membership_ended(&origin, cx);
        self.compatibility_actions.remove(&origin);
        if self.admin_denied_origin.as_ref() == Some(&origin) {
            self.admin_denied_origin = None;
        }
        if self.admin_origin.as_ref() == Some(&origin) {
            self.admin_origin = None;
            self.admin_members.clear();
            self.admin_token = None;
            self.reset_admin_invite_state();
            self.admin_error = None;
            self.admin_attachment_error = None;
            self.admin_attachment_notice = None;
            self.admin_attachment_limits_for = None;
            self.admin_attachment_saved_request = false;
            self.admin_emote_file = None;
            self.admin_emote_picking = false;
            self.admin_emote_busy = None;
            self.admin_emote_error = None;
            self.admin_emote_notice = None;
            self.admin_emote_delete_confirm = None;
            self.admin_channels.clear();
            self.admin_channels_loaded = false;
            self.admin_channel_renaming = None;
            self.admin_channel_archive_confirm = None;
            self.admin_channel_busy = None;
            self.admin_channel_pending = None;
            self.admin_channel_error = None;
            self.admin_channel_notice = None;
        }
        if self.display_name_origin.as_ref() == Some(&origin) {
            self.display_name_origin = None;
            self.display_name_error = None;
        }
        if self.appearance_busy.as_ref() == Some(&origin) {
            self.appearance_busy = None;
            self.appearance_success = None;
        }
        if self.appearance_picking.as_ref() == Some(&origin) {
            self.appearance_picking = None;
        }
        if self
            .appearance_error
            .as_ref()
            .is_some_and(|(notice_origin, _, _)| notice_origin == &origin)
        {
            self.appearance_error = None;
        }
        if self
            .appearance_notice
            .as_ref()
            .is_some_and(|(notice_origin, _, _)| notice_origin == &origin)
        {
            self.appearance_notice = None;
        }
        let Some(index) = self
            .servers
            .iter()
            .position(|server| server.origin == origin)
        else {
            if !cleared {
                self.leave_error = Some((
                    origin,
                    "Left the server, but could not save this profile. It may show again after restart.".to_owned(),
                ));
            }
            cx.notify();
            return;
        };
        let was_selected = self.selected == Some(index);
        if was_selected {
            if self.dm_view {
                self.leave_dm_view(cx);
            }
            self.clear_server_channel_selection(index);
        }
        self.servers.remove(index);
        self.persist_server_layout();
        self.prune_origin_drafts(&origin);
        self.prune_thumbnails();
        self.prune_media_state();
        if was_selected {
            self.selected = None;
            if self.servers.is_empty() {
                self.show_join = true;
                if cleared {
                    self.dismiss_settings();
                    self.reset_join_form(cx);
                    self.focus_join = Some(JoinField::Origin);
                }
            } else {
                let next = index.min(self.servers.len() - 1);
                self.switch_server(next, cx);
            }
        } else if let Some(selected) = self.selected
            && selected > index
        {
            self.selected = Some(selected - 1);
        }
        self.leave_error = (!cleared).then(|| {
            (
                origin,
                "Left the server, but could not save this profile. It may show again after restart."
                    .to_owned(),
            )
        });
        cx.notify();
    }

    fn submit_display_name(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = self.display_name_origin.clone() else {
            return;
        };
        let raw = self.display_name_input.read(cx).value().to_owned();
        if let Err(message) = validate_display_name(&raw) {
            self.display_name_error = Some(message.to_owned());
            self.focus_display_name = true;
            cx.notify();
            return;
        }
        self.display_name_error = None;
        let _ = self.commands.send(Command::ChangeDisplayName(origin, raw));
        cx.notify();
    }

    fn submit_attachment_limits(&mut self, origin: Origin, cx: &mut Context<Self>) {
        if self.admin_attachment_limits_for.as_ref() != Some(&origin) {
            self.admin_attachment_error =
                Some("Wait for the current attachment limits to load.".to_owned());
            self.admin_attachment_notice = None;
            cx.notify();
            return;
        }
        let upload_raw = self.attachment_upload_limit.read(cx).value().to_owned();
        let storage_raw = self.attachment_storage_limit.read(cx).value().to_owned();
        let message_raw = self.attachment_message_limit.read(cx).value().to_owned();
        let upload = match parse_limit_mib(&upload_raw) {
            Ok(bytes) if (MIN_ADMIN_UPLOAD_BYTES..=MAX_ADMIN_UPLOAD_BYTES).contains(&bytes) => {
                bytes
            }
            Ok(_) | Err(_) => {
                self.admin_attachment_error =
                    Some("Upload limit must be between 1024 bytes and 256 MiB.".to_owned());
                self.admin_attachment_notice = None;
                self.admin_attachment_saved_request = false;
                cx.notify();
                return;
            }
        };
        let storage = match parse_limit_mib(&storage_raw) {
            Ok(bytes) if bytes <= MAX_ADMIN_STORAGE_BYTES => bytes,
            Ok(_) | Err(_) => {
                self.admin_attachment_error =
                    Some("Storage limit must be between 0 and 1 TiB.".to_owned());
                self.admin_attachment_notice = None;
                self.admin_attachment_saved_request = false;
                cx.notify();
                return;
            }
        };
        let message = match message_raw.trim().parse::<u64>() {
            Ok(bytes) if (MIN_MESSAGE_MAX_BYTES..=MAX_MESSAGE_MAX_BYTES).contains(&bytes) => bytes,
            _ => {
                self.admin_attachment_error =
                    Some("Message limit must be between 256 and 1048576 UTF-8 bytes.".to_owned());
                self.admin_attachment_notice = None;
                self.admin_attachment_saved_request = false;
                cx.notify();
                return;
            }
        };
        self.admin_attachment_error = None;
        self.admin_attachment_notice = None;
        let sent = self
            .commands
            .send(Command::Admin(
                origin,
                AdminAction::SetAttachmentLimits(AttachmentSettings {
                    upload_max_bytes: upload,
                    storage_max_bytes: storage,
                    message_max_bytes: message,
                }),
            ))
            .is_ok();
        self.admin_attachment_saved_request = sent;
        if !sent {
            self.admin_attachment_error = Some("The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn pick_admin_emote_file(&mut self, origin: Origin, cx: &mut Context<Self>) {
        if self.admin_emote_busy.is_some() || self.admin_emote_picking {
            return;
        }
        if !self
            .servers
            .iter()
            .find(|server| server.origin == origin)
            .and_then(|server| server.membership.as_ref())
            .is_some_and(|membership| membership.is_admin)
        {
            return;
        }
        self.admin_emote_picking = true;
        self.admin_emote_error = None;
        cx.notify();
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an emote image".into()),
        });
        cx.spawn(async move |this, cx| {
            let path = match receiver.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                _ => None,
            };
            let Some(path) = path else {
                let _ = this.update(cx, |state, cx| {
                    state.admin_emote_picking = false;
                    cx.notify();
                });
                return;
            };
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("emote")
                .to_owned();
            let outcome = cx
                .background_executor()
                .spawn(async move { emotes::read_emote_file(&path) })
                .await;
            let _ = this.update(cx, |state, cx| {
                state.admin_emote_picking = false;
                if state.admin_origin.as_ref() != Some(&origin) {
                    cx.notify();
                    return;
                }
                match outcome {
                    Ok(bytes) => {
                        state.admin_emote_file = Some((file_name, bytes));
                        state.admin_emote_error = None;
                    }
                    Err(message) => {
                        state.admin_emote_file = None;
                        state.admin_emote_error = Some(message);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn submit_admin_emote(&mut self, origin: Origin, cx: &mut Context<Self>) {
        if self.admin_emote_busy.is_some() || self.admin_emote_picking {
            return;
        }
        let is_admin = self
            .servers
            .iter()
            .find(|server| server.origin == origin)
            .and_then(|server| server.membership.as_ref())
            .is_some_and(|membership| membership.is_admin);
        if !is_admin || self.admin_origin.as_ref() != Some(&origin) {
            return;
        }
        let name = self.admin_emote_name.read(cx).value().trim().to_owned();
        if !valid_emote_name(&name) {
            self.admin_emote_error =
                Some("Emote names must match [a-z][a-z0-9_]{1,31} (2–32 characters).".to_owned());
            self.admin_emote_notice = None;
            cx.notify();
            return;
        }
        let Some((_, bytes)) = self.admin_emote_file.clone() else {
            self.admin_emote_error = Some("Choose an emote image file.".to_owned());
            self.admin_emote_notice = None;
            cx.notify();
            return;
        };
        if let Err(message) = emotes::validate_emote_bytes(&bytes) {
            self.admin_emote_error = Some(message);
            self.admin_emote_notice = None;
            cx.notify();
            return;
        }
        self.admin_emote_error = None;
        self.admin_emote_notice = None;
        self.admin_emote_busy = Some(origin.clone());
        if self
            .commands
            .send(Command::UploadEmote {
                origin: origin.clone(),
                name,
                bytes,
            })
            .is_err()
        {
            self.admin_emote_busy = None;
            self.admin_emote_error = Some("The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn submit_admin_emote_delete(&mut self, origin: Origin, id: String, cx: &mut Context<Self>) {
        if self.admin_emote_busy.is_some() || self.admin_emote_picking {
            return;
        }
        let is_admin = self
            .servers
            .iter()
            .find(|server| server.origin == origin)
            .and_then(|server| server.membership.as_ref())
            .is_some_and(|membership| membership.is_admin);
        if !is_admin || self.admin_origin.as_ref() != Some(&origin) {
            return;
        }
        self.admin_emote_error = None;
        self.admin_emote_notice = None;
        self.admin_emote_busy = Some(origin.clone());
        if self
            .commands
            .send(Command::DeleteEmote {
                origin: origin.clone(),
                id,
            })
            .is_err()
        {
            self.admin_emote_busy = None;
            self.admin_emote_error = Some("The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn set_admin_invite_hours(&mut self, hours: i32, cx: &mut Context<Self>) {
        if self.admin_invite_busy.is_some() || !matches!(hours, 1 | 24 | 168 | 720) {
            return;
        }
        self.admin_invite_hours = hours;
        self.admin_invite_error = None;
        cx.notify();
    }

    fn submit_admin_invite(&mut self, origin: Origin, cx: &mut Context<Self>) {
        if self.admin_invite_busy.is_some() || self.admin_origin.as_ref() != Some(&origin) {
            return;
        }
        let is_admin = self
            .servers
            .iter()
            .find(|server| server.origin == origin)
            .and_then(|server| server.membership.as_ref())
            .is_some_and(|membership| membership.is_admin);
        if !is_admin {
            return;
        }
        self.admin_invite_error = None;
        self.admin_invite = None;
        self.admin_invite_busy = Some(origin.clone());
        let expires_in_hours = self.admin_invite_hours;
        if self
            .commands
            .send(Command::Admin(
                origin,
                AdminAction::CreateInvite { expires_in_hours },
            ))
            .is_err()
        {
            self.admin_invite_busy = None;
            self.admin_invite_error = Some("The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn admin_channels_allowed(&self, origin: &Origin) -> bool {
        self.admin_origin.as_ref() == Some(origin)
            && self
                .servers
                .iter()
                .find(|server| &server.origin == origin)
                .and_then(|server| server.membership.as_ref())
                .is_some_and(|membership| membership.is_admin)
    }

    fn fail_admin_channel_request(&mut self, message: String) {
        self.admin_channel_busy = None;
        self.admin_channel_pending = None;
        self.admin_channel_error = Some(message);
    }

    fn admin_channel_locked(&self) -> bool {
        self.admin_channel_busy.is_some() || !self.admin_channels_loaded
    }

    fn sort_admin_channels(&mut self) {
        self.admin_channels.sort_by(|left, right| {
            let left_kind = match left.kind {
                ChannelKind::Text => 0,
                ChannelKind::Voice => 1,
            };
            let right_kind = match right.kind {
                ChannelKind::Text => 0,
                ChannelKind::Voice => 1,
            };
            left_kind
                .cmp(&right_kind)
                .then_with(|| left.name.cmp(&right.name))
                .then_with(|| left.id.cmp(&right.id))
        });
    }

    fn set_admin_channel_create_kind(&mut self, kind: ChannelKind, cx: &mut Context<Self>) {
        if self.admin_channel_locked() {
            return;
        }
        self.admin_channel_create_kind = kind;
        cx.notify();
    }

    fn retry_admin_channels(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = self.admin_origin.clone() else {
            return;
        };
        if self.admin_channels_loaded
            || self.admin_channel_busy.is_some()
            || !self.admin_channels_allowed(&origin)
        {
            return;
        }
        self.admin_channel_error = None;
        self.admin_channel_notice = None;
        if self
            .commands
            .send(Command::Admin(origin, AdminAction::Channels))
            .is_err()
        {
            self.admin_channel_error = Some("The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn submit_admin_channel_create(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = self.admin_origin.clone() else {
            return;
        };
        if self.admin_channel_locked() || !self.admin_channels_allowed(&origin) {
            return;
        }
        let raw = self.admin_channel_create_name.read(cx).value().to_owned();
        let name = match validate_channel_name(&raw) {
            Ok(name) => name,
            Err(message) => {
                self.admin_channel_error = Some(message.to_owned());
                self.admin_channel_notice = None;
                cx.notify();
                return;
            }
        };
        self.admin_channel_error = None;
        self.admin_channel_notice = None;
        self.admin_channel_busy = Some(origin.clone());
        self.admin_channel_pending = Some(ChannelAdminRequest::Create);
        let kind = self.admin_channel_create_kind.clone();
        if self
            .commands
            .send(Command::Admin(
                origin,
                AdminAction::CreateChannel { name, kind },
            ))
            .is_err()
        {
            self.fail_admin_channel_request("The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn begin_admin_channel_rename(&mut self, id: String, cx: &mut Context<Self>) {
        if self.admin_channel_locked() {
            return;
        }
        let Some(channel) = self
            .admin_channels
            .iter()
            .find(|channel| channel.id == id)
            .cloned()
        else {
            return;
        };
        self.admin_channel_renaming = Some(channel.id.clone());
        self.admin_channel_rename_input.update(cx, |input, cx| {
            input.set_content(channel.name, String::new(), cx)
        });
        self.admin_channel_archive_confirm = None;
        self.admin_channel_error = None;
        self.admin_channel_notice = None;
        self.focus_admin_channel_rename = true;
        cx.notify();
    }

    fn cancel_admin_channel_rename(&mut self, cx: &mut Context<Self>) {
        if self.admin_channel_busy.is_some() {
            return;
        }
        self.admin_channel_renaming = None;
        self.admin_channel_rename_input
            .update(cx, |input, cx| input.clear(cx));
        self.admin_channel_error = None;
        cx.notify();
    }

    fn submit_admin_channel_rename(&mut self, cx: &mut Context<Self>) {
        let Some(origin) = self.admin_origin.clone() else {
            return;
        };
        let Some(id) = self.admin_channel_renaming.clone() else {
            return;
        };
        if self.admin_channel_locked() || !self.admin_channels_allowed(&origin) {
            return;
        }
        let raw = self.admin_channel_rename_input.read(cx).value().to_owned();
        let name = match validate_channel_name(&raw) {
            Ok(name) => name,
            Err(message) => {
                self.admin_channel_error = Some(message.to_owned());
                self.admin_channel_notice = None;
                cx.notify();
                return;
            }
        };
        self.admin_channel_error = None;
        self.admin_channel_notice = None;
        self.admin_channel_busy = Some(origin.clone());
        self.admin_channel_pending = Some(ChannelAdminRequest::Rename);
        if self
            .commands
            .send(Command::Admin(
                origin,
                AdminAction::RenameChannel { id, name },
            ))
            .is_err()
        {
            self.fail_admin_channel_request("The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn set_admin_channel_archive_confirm(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        if self.admin_channel_busy.is_some() {
            return;
        }
        self.admin_channel_archive_confirm = id;
        self.admin_channel_error = None;
        cx.notify();
    }

    fn archive_admin_channel(&mut self, origin: Origin, id: String, cx: &mut Context<Self>) {
        if self.admin_channel_locked() || !self.admin_channels_allowed(&origin) {
            return;
        }
        self.admin_channel_error = None;
        self.admin_channel_notice = None;
        self.admin_channel_archive_confirm = None;
        self.admin_channel_busy = Some(origin.clone());
        self.admin_channel_pending = Some(ChannelAdminRequest::Archive);
        if self
            .commands
            .send(Command::Admin(origin, AdminAction::ArchiveChannel(id)))
            .is_err()
        {
            self.fail_admin_channel_request("The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn restore_admin_channel(&mut self, origin: Origin, id: String, cx: &mut Context<Self>) {
        if self.admin_channel_locked() || !self.admin_channels_allowed(&origin) {
            return;
        }
        self.admin_channel_error = None;
        self.admin_channel_notice = None;
        self.admin_channel_busy = Some(origin.clone());
        self.admin_channel_pending = Some(ChannelAdminRequest::Restore);
        if self
            .commands
            .send(Command::Admin(origin, AdminAction::RestoreChannel(id)))
            .is_err()
        {
            self.fail_admin_channel_request("The background worker stopped.".to_owned());
        }
        cx.notify();
    }

    fn reset_admin_invite_state(&mut self) {
        self.admin_invite_hours = 24;
        self.admin_invite_busy = None;
        self.admin_invite_error = None;
        self.admin_invite = None;
    }

    fn account_ensure(&mut self, cx: &mut Context<Self>) {
        let selected = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| {
                server.membership.as_ref().map(|membership| {
                    (
                        server.origin.clone(),
                        membership.display_name.clone(),
                        membership.username.clone(),
                        membership.is_admin,
                    )
                })
            });
        let Some((origin, display_name, username, is_admin)) = selected else {
            if self.admin_origin.is_some()
                || !self.admin_members.is_empty()
                || self.admin_token.is_some()
                || self.admin_invite.is_some()
                || self.admin_invite_busy.is_some()
                || self.admin_invite_error.is_some()
                || self.admin_error.is_some()
                || self.admin_attachment_error.is_some()
            {
                self.admin_origin = None;
                self.admin_members.clear();
                self.admin_token = None;
                self.reset_admin_invite_state();
                self.admin_error = None;
                self.admin_attachment_error = None;
                self.admin_attachment_notice = None;
                self.admin_attachment_limits_for = None;
                self.admin_attachment_saved_request = false;
                self.admin_emote_file = None;
                self.admin_emote_picking = false;
                self.admin_emote_busy = None;
                self.admin_emote_error = None;
                self.admin_emote_notice = None;
                self.admin_emote_delete_confirm = None;
                self.admin_remove_confirm = None;
                self.admin_channels.clear();
                self.admin_channels_loaded = false;
                self.admin_channel_renaming = None;
                self.admin_channel_archive_confirm = None;
                self.admin_channel_busy = None;
                self.admin_channel_pending = None;
                self.admin_channel_error = None;
                self.admin_channel_notice = None;
                self.admin_channel_create_name
                    .update(cx, |input, cx| input.clear(cx));
                self.admin_channel_rename_input
                    .update(cx, |input, cx| input.clear(cx));
            }
            self.display_name_origin = None;
            self.display_name_error = None;
            self.sign_out_confirm = None;
            self.sign_out_pending = None;
            self.sign_out_error = None;
            return;
        };
        if self.sign_out_confirm.as_ref().is_some_and(|o| o != &origin) {
            self.sign_out_confirm = None;
        }
        if self.sign_out_pending.as_ref().is_some_and(|o| o != &origin) {
            self.sign_out_pending = None;
        }
        if self
            .sign_out_error
            .as_ref()
            .is_some_and(|(o, _)| o != &origin)
        {
            self.sign_out_error = None;
        }
        if self.display_name_origin.as_ref() != Some(&origin) {
            self.display_name_origin = Some(origin.clone());
            self.display_name_error = None;
            self.display_name_input.update(cx, |input, cx| {
                input.set_content(display_name, "Display name".into(), cx)
            });
        }
        if self.account_checked_origin.as_ref() != Some(&origin) {
            self.account_checked_origin = Some(origin.clone());
            let _ = self.commands.send(Command::FetchHome(origin.clone()));
        }
        let admin_should = if self.admin_denied_origin.as_ref() == Some(&origin) {
            None
        } else {
            is_admin.then(|| origin.clone())
        };
        if self.admin_origin != admin_should {
            self.admin_origin = admin_should.clone();
            self.admin_members.clear();
            self.admin_token = None;
            self.reset_admin_invite_state();
            self.admin_error = None;
            self.admin_attachment_error = None;
            self.admin_attachment_notice = None;
            self.admin_attachment_limits_for = None;
            self.admin_attachment_saved_request = false;
            self.attachment_upload_limit
                .update(cx, |input, cx| input.clear(cx));
            self.attachment_storage_limit
                .update(cx, |input, cx| input.clear(cx));
            self.attachment_message_limit
                .update(cx, |input, cx| input.clear(cx));
            self.admin_emote_name
                .update(cx, |input, cx| input.clear(cx));
            self.admin_emote_file = None;
            self.admin_emote_picking = false;
            self.admin_emote_busy = None;
            self.admin_emote_error = None;
            self.admin_emote_notice = None;
            self.admin_emote_delete_confirm = None;
            self.admin_remove_confirm = None;
            self.admin_channels.clear();
            self.admin_channels_loaded = false;
            self.admin_channel_renaming = None;
            self.admin_channel_archive_confirm = None;
            self.admin_channel_busy = None;
            self.admin_channel_pending = None;
            self.admin_channel_error = None;
            self.admin_channel_notice = None;
            self.admin_channel_create_name
                .update(cx, |input, cx| input.clear(cx));
            self.admin_channel_rename_input
                .update(cx, |input, cx| input.clear(cx));
            if admin_should.is_some() {
                let _ = self
                    .commands
                    .send(Command::Admin(origin.clone(), AdminAction::Members));
                let _ = self.commands.send(Command::Admin(
                    origin.clone(),
                    AdminAction::AttachmentLimits,
                ));
                let _ = self
                    .commands
                    .send(Command::Admin(origin.clone(), AdminAction::Channels));
            }
        }
        match username {
            Some(_) => {
                if self.upgrade_origin.is_some() || self.upgrade_error.is_some() {
                    self.reset_upgrade_form(None, cx);
                }
            }
            None => {
                if self.upgrade_origin.as_ref() != Some(&origin) {
                    self.reset_upgrade_form(Some(origin), cx);
                }
            }
        }
    }

    fn set_default_theme(&mut self, theme: DefaultTheme, cx: &mut Context<Self>) {
        if self.default_theme == theme {
            return;
        }
        self.default_theme = theme;
        self.theme_save_error = if self.profile_dir.as_os_str().is_empty() {
            None
        } else {
            save_default_theme_in(&self.profile_dir, theme)
                .err()
                .map(|_| "Could not save theme preference.")
        };
        self.apply_window_appearance(cx);
        if theme == DefaultTheme::System && self.active_server_palette().is_none() {
            let appearance = cx.window_appearance();
            self.sync_system_appearance(appearance);
        }
        let palette = self.palette();
        self.sync_form_palette(palette, cx);
        if self.show_settings {
            self.sync_theme_form(cx);
        }
        cx.notify();
    }

    fn apply_window_appearance(&mut self, cx: &mut Context<Self>) {
        let appearance = if let Some(palette) = self.active_server_palette() {
            Some(if palette.is_light() {
                WindowAppearance::Light
            } else {
                WindowAppearance::Dark
            })
        } else {
            match self.default_theme {
                DefaultTheme::System => None,
                DefaultTheme::Light => Some(WindowAppearance::Light),
                DefaultTheme::Dark => Some(WindowAppearance::Dark),
            }
        };
        if self.applied_window_appearance == Some(appearance) {
            return;
        }
        cx.set_window_appearance(appearance);
        self.applied_window_appearance = Some(appearance);
    }

    fn sync_system_appearance(&mut self, appearance: WindowAppearance) -> bool {
        let palette = match appearance {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Palette::LIGHT,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Palette::DARK,
        };
        if self.system_palette == palette {
            return false;
        }
        self.system_palette = palette;
        self.default_theme == DefaultTheme::System
    }

    fn sync_form_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        if self.form_palette == palette {
            return;
        }
        self.form_palette = palette;
        for entity in [
            &self.composer,
            &self.join_origin,
            &self.join_invite,
            &self.join_display_name,
            &self.join_username,
            &self.join_reset_token,
            &self.join_password,
            &self.upgrade_username,
            &self.upgrade_password,
            &self.display_name_input,
            &self.server_address_input,
            &self.theme_accent,
            &self.theme_background,
            &self.theme_surface,
            &self.theme_text,
            &self.attachment_upload_limit,
            &self.attachment_storage_limit,
            &self.attachment_message_limit,
            &self.admin_emote_name,
            &self.admin_channel_create_name,
            &self.admin_channel_rename_input,
            &self.emote_search,
            &self.quick_switcher.input,
        ] {
            entity.update(cx, |input, _cx| input.apply_palette(palette));
        }
    }

    fn remove_unrecognized(&mut self, origin: &Origin, cx: &mut Context<Self>) {
        self.voice_membership_ended(origin, cx);
        let Some(index) = self.servers.iter().position(|s| &s.origin == origin) else {
            return;
        };
        self.servers.remove(index);
        self.persist_server_layout();
        self.prune_origin_drafts(origin);
        self.prune_thumbnails();
        self.prune_media_state();
        match self.selected {
            Some(selected) if selected == index => {
                self.selected =
                    (!self.servers.is_empty()).then(|| index.min(self.servers.len() - 1));
                if !self.show_join && !self.joining {
                    self.reset_join_form(cx);
                    let raw = origin.as_str().to_owned();
                    self.join_origin.update(cx, |input, cx| {
                        input.set_content(raw, "https://voice.example.com".into(), cx)
                    });
                    self.show_join_error(ApiError::MembershipUnknown.message(), JoinField::Invite);
                }
                self.show_join = true;
            }
            Some(selected) if selected > index => self.selected = Some(selected - 1),
            _ => {}
        }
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
        let member_id = server
            .membership
            .as_ref()
            .and_then(|membership| Uuid::parse_str(&membership.id).ok());
        self.stop_device_tests();
        self.call_device_menu = None;
        self.device_lists = Some(audio::list_devices());
        self.call_devices = Some(self.resolve_call_devices());
        self.device_rejoin_warning = None;
        self.clear_screen_session(cx);
        let command = self
            .voice
            .join_as(origin, generation, server_name, channel, member_id);
        let _ = self.commands.send(command);
        cx.notify();
    }

    fn leave_voice(&mut self, cx: &mut Context<Self>) {
        self.clear_screen_session(cx);
        if let Some(command) = self.voice.leave() {
            let _ = self.commands.send(command);
        }
        self.call_devices = None;
        self.device_rejoin_warning = None;
        self.call_device_menu = None;
        cx.notify();
    }

    fn rejoin_voice(&mut self, cx: &mut Context<Self>) {
        self.call_device_menu = None;
        self.device_rejoin_warning = None;
        self.device_lists = Some(audio::list_devices());
        let generation = self.voice.notice().and_then(|notice| {
            self.servers
                .iter()
                .find(|server| server.origin == notice.origin)
                .map(|server| server.generation)
                .or(Some(notice.generation))
        });
        if let Some(generation) = generation
            && let Some(command) = self.voice.rejoin(generation)
        {
            self.call_devices = Some(self.resolve_call_devices());
            let _ = self.commands.send(command);
        } else {
            self.call_devices = None;
        }
        cx.notify();
    }

    fn shortcut_for(&self, action: VoiceShortcutAction) -> &audio::Shortcut {
        match action {
            VoiceShortcutAction::ToggleMute => &self.audio_settings.toggle_mute_shortcut,
            VoiceShortcutAction::ToggleDeafen => &self.audio_settings.toggle_deafen_shortcut,
            VoiceShortcutAction::PushToTalk => &self.audio_settings.push_to_talk_shortcut,
        }
    }

    fn set_voice_shortcut(&mut self, action: VoiceShortcutAction, shortcut: audio::Shortcut) {
        match action {
            VoiceShortcutAction::ToggleMute => {
                self.audio_settings.toggle_mute_shortcut = shortcut;
            }
            VoiceShortcutAction::ToggleDeafen => {
                self.audio_settings.toggle_deafen_shortcut = shortcut;
            }
            VoiceShortcutAction::PushToTalk => {
                self.audio_settings.push_to_talk_shortcut = shortcut;
            }
        }
    }

    fn default_voice_shortcut(action: VoiceShortcutAction) -> audio::Shortcut {
        match action {
            VoiceShortcutAction::ToggleMute => audio::default_toggle_mute_shortcut(),
            VoiceShortcutAction::ToggleDeafen => audio::default_toggle_deafen_shortcut(),
            VoiceShortcutAction::PushToTalk => audio::default_push_to_talk_shortcut(),
        }
    }

    fn apply_voice_shortcut(&mut self, action: VoiceShortcutAction, cx: &mut Context<Self>) {
        if action == VoiceShortcutAction::PushToTalk {
            self.apply_push_to_talk_settings(cx);
        } else {
            self.apply_audio_settings(cx);
        }
    }

    fn validate_voice_shortcut(
        &self,
        action: VoiceShortcutAction,
        candidate: &audio::Shortcut,
    ) -> Result<(), String> {
        if !candidate.is_usable() {
            return Err("Press a key or a modifier+key combination.".to_owned());
        }
        for other in [
            VoiceShortcutAction::ToggleMute,
            VoiceShortcutAction::ToggleDeafen,
            VoiceShortcutAction::PushToTalk,
        ] {
            if other != action && self.shortcut_for(other) == candidate {
                return Err(format!(
                    "That shortcut is already assigned to {}.",
                    other.label()
                ));
            }
        }
        let (ctrl, _, cmd, _) = if cfg!(target_os = "macos") {
            (false, false, true, false)
        } else {
            (true, false, false, false)
        };
        let conflicts_with_shell = candidate.matches_parts("k", ctrl, false, cmd, false)
            || candidate.matches_parts(",", ctrl, false, cmd, false)
            || candidate.matches_parts("comma", ctrl, false, cmd, false)
            || candidate.matches_parts("m", false, true, false, true)
            || candidate.matches_parts("up", false, true, false, true)
            || candidate.matches_parts("down", false, true, false, true);
        if conflicts_with_shell {
            return Err("That shortcut is reserved for another app action.".to_owned());
        }
        Ok(())
    }

    fn apply_push_to_talk_settings(&mut self, cx: &mut Context<Self>) {
        self.apply_audio_settings(cx);
        if let Some(command) = self
            .voice
            .configure_push_to_talk(self.audio_settings.push_to_talk)
        {
            let _ = self.commands.send(command);
        }
    }

    fn toggle_mute_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.voice.toggle_mute() {
            let _ = self.commands.send(command);
        }
        cx.notify();
    }

    fn toggle_deafen_voice(&mut self, cx: &mut Context<Self>) {
        if let Some(command) = self.voice.toggle_deafen() {
            let _ = self.commands.send(command);
        }
        cx.notify();
    }

    fn join_input(&self, field: JoinField) -> Option<&Entity<TextInput>> {
        Some(match field {
            JoinField::Origin => &self.join_origin,
            JoinField::Invite => &self.join_invite,
            JoinField::DisplayName => &self.join_display_name,
            JoinField::Username => &self.join_username,
            JoinField::ResetToken => &self.join_reset_token,
            JoinField::Password => &self.join_password,
            JoinField::Submit => return None,
        })
    }

    fn join_focus_handle(&self, field: JoinField, cx: &App) -> FocusHandle {
        self.join_input(field)
            .map(|input| input.read(cx).focus_handle(cx))
            .unwrap_or_else(|| self.join_submit_focus.clone())
    }

    fn focus_join_form(&self, shift: bool, window: &mut Window, cx: &mut App) {
        let order: Vec<_> = self
            .join_tab_focuses
            .iter()
            .cloned()
            .chain(
                self.join_mode
                    .fields()
                    .iter()
                    .map(|&field| self.join_focus_handle(field, cx)),
            )
            .collect();
        // The remember-me toggle sits between the last input and submit.
        let mut order = order;
        let submit = order.pop();
        order.push(self.join_remember_focus.clone());
        if let Some(submit) = submit {
            order.push(submit);
        }
        let current = window.focused(cx);
        let index = current
            .as_ref()
            .and_then(|focused| order.iter().position(|handle| handle == focused));
        let next = match (index, shift) {
            (Some(0), true) | (None, true) => order.len() - 1,
            (Some(index), true) => index - 1,
            (Some(index), false) => (index + 1) % order.len(),
            (None, false) => 0,
        };
        window.focus(&order[next], cx);
        // Scroll children: title, shared tab track, then one row per field and submit.
        self.join_scroll
            .scroll_to_item(if next < 3 { 1 } else { next - 1 });
    }

    fn text_input_focused(&self, window: &Window, cx: &App) -> bool {
        let Some(focused) = window.focused(cx) else {
            return false;
        };
        [
            &self.join_origin,
            &self.join_invite,
            &self.join_display_name,
            &self.join_username,
            &self.join_reset_token,
            &self.join_password,
            &self.upgrade_username,
            &self.upgrade_password,
            &self.display_name_input,
            &self.attachment_upload_limit,
            &self.attachment_storage_limit,
            &self.attachment_message_limit,
            &self.admin_emote_name,
            &self.admin_channel_create_name,
            &self.admin_channel_rename_input,
            &self.composer,
            self.composer_input(),
            &self.quick_switcher.input,
            &self.theme_accent,
            &self.theme_background,
            &self.theme_surface,
            &self.theme_text,
            &self.emote_search,
        ]
        .into_iter()
        .any(|input| input.read(cx).focus_handle(cx) == focused)
    }

    fn handle_voice_shortcut_key_down(
        &mut self,
        event: &KeyDownEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = audio::normalize_shortcut_key(&event.keystroke.key);
        if let Some(action) = self.capture_voice_shortcut {
            if key == "escape" {
                self.capture_voice_shortcut = None;
                self.shortcut_error = None;
                cx.notify();
                return true;
            }
            if key.is_empty() || key.len() > 32 || audio::is_modifier_key(&key) {
                return true;
            }
            if matches!(
                key.as_str(),
                "space"
                    | "enter"
                    | "tab"
                    | "backspace"
                    | "delete"
                    | "up"
                    | "down"
                    | "left"
                    | "right"
            ) {
                self.shortcut_error = Some("That key is reserved; use a letter, number or function key with optional modifiers.".to_owned());
                cx.notify();
                return true;
            }
            let modifiers = &event.keystroke.modifiers;
            let candidate = audio::Shortcut::from_parts(
                key,
                modifiers.control,
                modifiers.alt,
                modifiers.platform,
                modifiers.shift,
            );
            match self.validate_voice_shortcut(action, &candidate) {
                Ok(()) => {
                    self.set_voice_shortcut(action, candidate);
                    self.capture_voice_shortcut = None;
                    self.shortcut_error = None;
                    self.apply_voice_shortcut(action, cx);
                }
                Err(error) => {
                    self.shortcut_error = Some(error);
                    cx.notify();
                }
            }
            return true;
        }
        let modifiers = &event.keystroke.modifiers;
        if self.audio_settings.push_to_talk
            && self.audio_settings.push_to_talk_shortcut.matches_parts(
                &key,
                modifiers.control,
                modifiers.alt,
                modifiers.platform,
                modifiers.shift,
            )
        {
            return self.route_push_to_talk_key(true, cx);
        }
        if self.audio_settings.toggle_mute_shortcut.matches_parts(
            &key,
            modifiers.control,
            modifiers.alt,
            modifiers.platform,
            modifiers.shift,
        ) {
            self.toggle_mute_voice(cx);
            return true;
        }
        if self.audio_settings.toggle_deafen_shortcut.matches_parts(
            &key,
            modifiers.control,
            modifiers.alt,
            modifiers.platform,
            modifiers.shift,
        ) {
            self.toggle_deafen_voice(cx);
            return true;
        }
        false
    }

    fn handle_voice_shortcut_key_up(&mut self, event: &KeyUpEvent, cx: &mut Context<Self>) -> bool {
        self.capture_voice_shortcut.is_none()
            && self.audio_settings.push_to_talk
            && self
                .audio_settings
                .push_to_talk_shortcut
                .matches_key(&event.keystroke.key)
            && self.route_push_to_talk_key(false, cx)
    }

    fn route_push_to_talk_key(&mut self, pressed: bool, cx: &mut Context<Self>) -> bool {
        let (consumed, command) = self.voice.push_to_talk_key(pressed);
        if let Some(command) = command {
            let _ = self.commands.send(command);
            cx.notify();
        }
        consumed
    }

    fn stop_device_tests(&mut self) {
        self.mic_was_recording = false;
        self.mic_test = None;
        self.mic_level_rx = None;
        self.mic_level = 0.0;
        self.test_playback = None;
    }

    fn dismiss_settings(&mut self) {
        let was_open = self.show_settings;
        self.show_settings = false;
        self.capture_voice_shortcut = None;
        self.shortcut_error = None;
        if was_open {
            self.stop_device_tests();
        }
        self.settings_return_focus = None;
        self.focus_settings = false;
        self.sign_out_confirm = None;
        self.sign_out_error = None;
        self.leave_confirm = None;
        self.leave_error = None;
        self.admin_remove_confirm = None;
    }

    fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_settings {
            return;
        }
        let restore = self.settings_return_focus.take();
        self.dismiss_settings();
        if let Some(handle) = restore {
            window.focus(&handle, cx);
        } else {
            self.focus_composer = true;
        }
        cx.notify();
    }

    fn trap_settings_tab(&mut self, shift: bool, window: &mut Window, cx: &mut Context<Self>) {
        let settings_focus = self.settings_focus.clone();
        let contains = |handle: &FocusHandle, window: &Window| {
            handle == &settings_focus || settings_focus.contains(handle, window)
        };
        let current = window.focused(cx);
        if !current
            .as_ref()
            .is_some_and(|handle| contains(handle, window))
        {
            window.focus(&settings_focus, cx);
            if !shift {
                window.focus_next(cx);
            }
            return;
        }
        if !shift {
            window.focus_next(cx);
            let inside = window
                .focused(cx)
                .as_ref()
                .is_some_and(|handle| contains(handle, window));
            if !inside {
                window.focus(&settings_focus, cx);
                window.focus_next(cx);
            }
            return;
        }
        window.focus_prev(cx);
        let inside = window
            .focused(cx)
            .as_ref()
            .is_some_and(|handle| contains(handle, window));
        if inside {
            return;
        }
        window.focus(&settings_focus, cx);
        for _ in 0..256 {
            let before = window.focused(cx);
            window.focus_next(cx);
            let after = window.focused(cx);
            let after_inside = after
                .as_ref()
                .is_some_and(|handle| contains(handle, window));
            if !after_inside || after == before {
                if let Some(before) = before {
                    window.focus(&before, cx);
                }
                break;
            }
        }
    }

    fn open_server_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let selected_admin = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| server.membership.as_ref())
            .is_some_and(|membership| membership.is_admin);
        if !selected_admin {
            return;
        }
        if self.quick_switcher.open {
            self.close_quick_switcher(window, cx);
        }
        let restore = window.focused(cx);
        self.leave_dm_view(cx);
        self.message_menu = None;
        self.profile_popup = None;
        self.conversation_menu = None;
        self.attachment_drop_hovered = false;
        self.show_settings = true;
        self.settings_section = SettingsSection::Server;
        self.settings_scroll
            .set_offset(gpui::point(px(0.0), px(0.0)));
        self.settings_return_focus = restore;
        self.focus_settings = true;
        self.capture_voice_shortcut = None;
        self.shortcut_error = None;
        self.notifications.refresh_permission();
        self.show_join = false;
        self.account_checked_origin = None;
        self.device_lists = Some(audio::list_devices());
        self.sync_theme_form(cx);
        cx.notify();
    }

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_settings {
            self.close_settings(window, cx);
            return;
        }
        if self.quick_switcher.open {
            self.close_quick_switcher(window, cx);
        }
        let restore = window.focused(cx);
        self.leave_dm_view(cx);
        self.message_menu = None;
        self.profile_popup = None;
        self.conversation_menu = None;
        self.attachment_drop_hovered = false;
        self.show_settings = true;
        self.settings_section = SettingsSection::Audio;
        self.settings_scroll
            .set_offset(gpui::point(px(0.0), px(0.0)));
        self.settings_return_focus = restore;
        self.focus_settings = true;
        self.notifications.refresh_permission();
        self.show_join = false;
        self.account_checked_origin = None;
        self.device_lists = Some(audio::list_devices());
        self.sync_theme_form(cx);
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
    fn periodic_tick(&mut self, cx: &mut Context<Self>) -> bool {
        self.tick_count += 1;
        let current = self.composer.read(cx).content.clone();
        self.note_draft_content(current);
        if self.draft_save_due.is_some_and(|due| Instant::now() >= due) {
            self.flush_drafts(cx);
        }
        let mut changed = false;
        if self.highlight_message.is_some() {
            if self.highlight_since.elapsed() >= HIGHLIGHT_FADE {
                self.highlight_message = None;
            }
            changed = true;
        }
        if cx.active_window().is_none()
            && let Some(command) = self.voice.cancel_push_to_talk()
        {
            let _ = self.commands.send(command);
            changed = true;
        }
        if self.tick_count % 20 == 0 {
            self.notifications.refresh_permission();
        }
        let permission = self.notifications.permission();
        if permission != self.last_notification_permission {
            self.last_notification_permission = permission;
            changed = true;
        }
        let mut audio_finished = false;
        let mut audio_failure = None;
        if let Some(active) = self.audio_playback.as_mut() {
            if active.control.finished() {
                if let Some(error) = active.control.take_error() {
                    audio_failure = Some((active.key.clone(), error));
                } else {
                    audio_finished = true;
                }
            } else if let Some(error) = active.control.take_error() {
                audio_failure = Some((active.key.clone(), error));
            } else if !active.paused {
                changed = true;
            }
        }
        if audio_finished {
            self.audio_playback = None;
            changed = true;
        }
        if let Some((key, error)) = audio_failure {
            self.audio_playback = None;
            self.media_errors.insert(key, error);
            changed = true;
        }
        let video_failures: Vec<(String, String)> = self
            .video_playbacks
            .iter()
            .filter_map(|(key, playback)| {
                playback
                    .launch
                    .take_error()
                    .map(|error| (key.clone(), error))
            })
            .collect();
        for (key, error) in video_failures {
            self.video_playbacks.remove(&key);
            self.media_errors.insert(key, error);
            changed = true;
        }
        if self.tick_count % 5 == 0 && self.expire_pending_all() {
            changed = true;
        }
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
        let now = Instant::now();
        for server in &mut self.servers {
            let before = server.chat.typing_peers.len();
            server
                .chat
                .typing_peers
                .retain(|_, peer| peer.expires_at > now);
            if server.chat.typing_peers.len() != before {
                changed = true;
            }
        }
        self.refresh_typing();
        changed
    }

    fn render_join_pane(&mut self, cx: &mut Context<Self>) -> Div {
        let palette = self.palette();
        let mode = self.join_mode;
        if self.joining {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .bg(col(palette.canvas()))
                .text_color(col(palette.text))
                .p_6()
                .child(
                    div()
                        .id("join-card")
                        .debug_selector(|| "join-card".into())
                        .w_full()
                        .max_w(px(460.0))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .rounded(px(18.0))
                        .border_1()
                        .border_color(col(palette.hairline()))
                        .bg(col(palette.window_fill()))
                        .p_8()
                        .child(
                            div()
                                .text_xl()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(match mode {
                                    JoinMode::Join => "Joining server…",
                                    JoinMode::SignIn => "Signing in…",
                                    JoinMode::ResetPassword => "Resetting password…",
                                }),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("Connecting securely to the server."),
                        ),
                );
        }
        let tab = |label: &'static str,
                   target: JoinMode,
                   focus: &FocusHandle,
                   cx: &mut Context<ShellState>| {
            let active = mode == target;
            ui::focus_ring(
                div()
                    .id(format!("join-tab-{label}"))
                    .debug_selector({
                        let id = label;
                        move || format!("join-tab-{id}")
                    })
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .aria_selected(active)
                    .focusable()
                    .tab_stop(true)
                    .track_focus(focus)
                    .cursor_pointer()
                    .flex_1()
                    .min_w_0()
                    .h(px(30.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(9.0))
                    .border_1()
                    .text_sm()
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .when(active, |this| {
                        this.bg(col(palette.selection_fill()))
                            .border_color(col(palette.accent_text()))
                            .text_color(col(palette.text))
                    })
                    .when(!active, |this| {
                        this.border_color(col(palette.input_bg()))
                            .text_color(col(palette.secondary_text()))
                            .hover(|style| {
                                style.bg(col(palette.hover())).text_color(col(palette.text))
                            })
                    })
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        if this.join_mode != target {
                            this.join_mode = target;
                            this.join_error = None;
                            this.join_scroll.scroll_to_item(1);
                            cx.notify();
                        }
                    }))
                    .child(match target {
                        JoinMode::SignIn => "Sign in",
                        JoinMode::Join => "Use invite",
                        JoinMode::ResetPassword => "Reset",
                    }),
                palette,
            )
        };
        let error = |kind| {
            self.join_error
                .as_ref()
                .filter(|(field, _)| *field == kind)
                .map(|(_, message)| {
                    div()
                        .id("join-error")
                        .debug_selector(|| "join-error".into())
                        .role(gpui::Role::Status)
                        .flex_none()
                        .rounded(px(7.0))
                        .border_l_2()
                        .border_color(col(palette.danger()))
                        .bg(col(palette.surface))
                        .px_3()
                        .py_2()
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(message.clone())
                })
        };
        let title = match mode {
            JoinMode::Join => "Join a server",
            JoinMode::SignIn => "Sign in",
            JoinMode::ResetPassword => "Reset password",
        };
        let subtitle = match mode {
            JoinMode::Join => "Use the server address and invite code from your host.",
            JoinMode::SignIn => "Use your username and password for this server.",
            JoinMode::ResetPassword => {
                "Use your username, reset token from your administrator, and a new password."
            }
        };
        let fields = mode.fields().iter().filter_map(|&kind| {
            let input = self.join_input(kind)?;
            let (label, account_heading) = match kind {
                JoinField::Origin => ("Server address", false),
                JoinField::Invite => ("Invite code", false),
                JoinField::DisplayName => ("Display name", true),
                JoinField::Username => ("Username", mode != JoinMode::Join),
                JoinField::ResetToken => ("Reset token", false),
                JoinField::Password if mode == JoinMode::ResetPassword => ("New password", false),
                JoinField::Password => ("Password", false),
                JoinField::Submit => unreachable!(),
            };
            Some(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .flex_none()
                    .w_full()
                    .when(account_heading, |row| {
                        row.child(ui::section_label(palette.muted(), "SERVER ACCOUNT").px_0())
                    })
                    .child(
                        div()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.secondary_text()))
                            .child(label),
                    )
                    .child(input.clone())
                    .children(error(kind)),
            )
        });
        let remember = settings::settings_toggle(
            palette,
            "join-remember-me",
            "Remember me on this device",
            "Keep your server sign-ins when you close Voice.",
            self.remember_me,
        )
        .track_focus(&self.join_remember_focus)
        .on_click(cx.listener(|this, _ev, _w, cx| this.toggle_remember_me(cx)))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
            let key = event.keystroke.key.as_str();
            let modifiers = &event.keystroke.modifiers;
            if (key == "enter" || key == "space")
                && !modifiers.control
                && !modifiers.platform
                && !modifiers.alt
                && !modifiers.shift
            {
                this.toggle_remember_me(cx);
                cx.stop_propagation();
            }
        }));
        let submit_label = match mode {
            JoinMode::Join => "Join server",
            JoinMode::SignIn => "Sign in",
            JoinMode::ResetPassword => "Reset password",
        };
        let submit = ui::button(
            palette,
            "join-submit",
            submit_label,
            ui::ButtonKind::Primary,
        )
        .track_focus(&self.join_submit_focus)
        .flex_none()
        .w_full()
        .h(px(42.0))
        .on_click(cx.listener(|this, _ev, _w, cx| {
            this.submit_join(cx);
        }));
        let card = div()
            .id("join-card")
            .debug_selector(|| "join-card".into())
            .w_full()
            .max_w(px(460.0))
            .max_h_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap_3()
            .track_scroll(&self.join_scroll)
            .overflow_y_scroll()
            .rounded(px(14.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_6()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_1()
                    .child(ui::section_label(palette.accent_text(), "VOICE").p_0())
                    .child(
                        div()
                            .text_2xl()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child(subtitle),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_row()
                    .flex_none()
                    .gap_1()
                    .p_1()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.input_bg()))
                    .child(tab(
                        "Sign in",
                        JoinMode::SignIn,
                        &self.join_tab_focuses[0],
                        cx,
                    ))
                    .child(tab(
                        "Join with an invite",
                        JoinMode::Join,
                        &self.join_tab_focuses[1],
                        cx,
                    ))
                    .child(tab(
                        "Reset password",
                        JoinMode::ResetPassword,
                        &self.join_tab_focuses[2],
                        cx,
                    )),
            )
            .children(fields)
            .child(remember)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_none()
                    .gap_2()
                    .children(error(JoinField::Submit))
                    .child(submit),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .bg(col(palette.canvas()))
            .text_color(col(palette.text))
            .child(
                div()
                    .id("join-scroll")
                    .debug_selector(|| "join-scroll".into())
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .items_center()
                    .p_4()
                    .child(card),
            )
    }

    fn save_notification_preferences(&mut self) {
        if self.profile_dir.as_os_str().is_empty() {
            return;
        }
        let preferences = self.notifications.preferences().clone();
        self.notification_save_error =
            save_notification_preferences_in(&self.profile_dir, &preferences)
                .err()
                .map(|_| "Could not save notification preferences.".to_owned());
    }

    fn set_server_notification_level(
        &mut self,
        origin: Origin,
        level: NotificationLevel,
        cx: &mut Context<Self>,
    ) {
        let mut preferences = self.notifications.preferences().clone();
        preferences.set_server_level(&origin, level);
        self.notifications.set_preferences(preferences);
        self.save_notification_preferences();
        cx.notify();
    }

    fn set_conversation_notification_level(
        &mut self,
        origin: Origin,
        target: NotificationTarget,
        level: Option<NotificationLevel>,
        cx: &mut Context<Self>,
    ) {
        let mut preferences = self.notifications.preferences().clone();
        if let Some(level) = level {
            preferences.set_conversation_level(&origin, &target, level);
        } else {
            preferences.clear_conversation_level(&origin, &target);
        }
        self.notifications.set_preferences(preferences);
        self.save_notification_preferences();
        cx.notify();
    }

    fn notification_badge_state(&self) -> BadgeState {
        let counts = UnreadCounts::total(self.servers.iter().map(|server| {
            let summaries = server
                .text_channels()
                .filter_map(|channel| server.chat.channel_summaries.get(&channel.id));
            UnreadCounts::from_summaries(summaries, &server.chat.direct.conversations)
        }));
        counts.badge_state()
    }

    fn notify_channel_message(
        &mut self,
        index: usize,
        message: &TextMessage,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        let mentions_self = message.mentions.iter().any(|id| id == &server.self_id);
        self.notify_channel_activity(
            index,
            &message.channel_id,
            message.id,
            message.author_id.clone(),
            message.author_name.clone(),
            message.body.clone(),
            mentions_self,
            cx,
        );
    }

    fn notify_channel_activity(
        &mut self,
        index: usize,
        channel_id: &str,
        message_id: i64,
        author_id: String,
        author_name: String,
        body: String,
        mentions_self: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get(index) else {
            return;
        };
        let self_id = server.self_id.clone();
        let channel = server
            .channels
            .iter()
            .find(|channel| channel.id == channel_id);
        let target_available = channel.is_some_and(|channel| channel.kind == ChannelKind::Text);
        let channel_archived = channel.is_some_and(|channel| channel.archived);
        let conversation_name = channel
            .map(|channel| channel.name.clone())
            .unwrap_or_default();
        let selected = if self.selected == Some(index)
            && !self.dm_view
            && server.chat.direct.open.is_none()
            && server
                .chat
                .conversation
                .as_ref()
                .is_some_and(|conversation| conversation.channel_id == channel_id)
        {
            Some(NotificationTarget::Channel(channel_id.to_owned()))
        } else {
            None
        };
        let membership_active = server.membership.is_some()
            && server.removed.is_none()
            && !server.signed_out
            && server.unavailable.is_none();
        let incoming = IncomingNotification {
            origin: server.origin.as_str().to_owned(),
            server_name: server_display_label(server),
            target: NotificationTarget::Channel(channel_id.to_owned()),
            conversation_name,
            message_id,
            author_id,
            author_name,
            body,
            mentions_self,
        };
        let context = NotificationContext {
            self_id,
            app_active: self.app_active && cx.active_window().is_some(),
            selected,
            membership_active,
            target_available,
            channel_archived,
        };
        let _ = self.notifications.deliver(cx, &incoming, &context);
    }

    fn observe_direct_last_message(
        &mut self,
        index: usize,
        conversation: &DirectConversation,
        allow_new_conversation: bool,
    ) -> bool {
        let Some(origin) = self.servers.get(index).map(|server| server.origin.clone()) else {
            return false;
        };
        let key = (origin, conversation.id.clone());
        let last_id = conversation.last_message.as_ref().map(|message| message.id);
        let previous = self.dm_notification_last.get(&key).copied();
        match (previous, last_id) {
            (Some(previous), Some(id)) => {
                if id > previous {
                    self.dm_notification_last.insert(key, id);
                    true
                } else {
                    false
                }
            }
            (Some(_), None) => false,
            (None, Some(id)) => {
                self.dm_notification_last.insert(key, id);
                allow_new_conversation
            }
            (None, None) => {
                self.dm_notification_last.insert(key, 0);
                false
            }
        }
    }

    fn notify_direct_conversation(
        &mut self,
        index: usize,
        conversation: &DirectConversation,
        cx: &mut Context<Self>,
    ) {
        let Some(message) = conversation.last_message.as_ref() else {
            return;
        };
        let Some(server) = self.servers.get(index) else {
            return;
        };
        let selected = if self.selected == Some(index)
            && server
                .chat
                .direct
                .open
                .as_ref()
                .is_some_and(|open| open.conversation_id == conversation.id)
        {
            Some(NotificationTarget::Direct(conversation.id.clone()))
        } else {
            None
        };
        let membership_active = server.membership.is_some()
            && server.removed.is_none()
            && !server.signed_out
            && server.unavailable.is_none();
        let incoming = IncomingNotification {
            origin: server.origin.as_str().to_owned(),
            server_name: server_display_label(server),
            target: NotificationTarget::Direct(conversation.id.clone()),
            conversation_name: conversation.member.display_name.clone(),
            message_id: message.id,
            author_id: message.author_id.clone(),
            author_name: message.author_name.clone(),
            body: message.body.clone(),
            mentions_self: false,
        };
        let context = NotificationContext {
            self_id: server.self_id.clone(),
            app_active: self.app_active && cx.active_window().is_some(),
            selected,
            membership_active,
            target_available: conversation.available,
            channel_archived: false,
        };
        let _ = self.notifications.deliver(cx, &incoming, &context);
    }

    fn request_notification_permission(&mut self, cx: &mut Context<Self>) {
        self.notifications.request_permission();
        cx.notify();
    }

    fn navigate_to_notification(&mut self, request: FocusRequest, cx: &mut Context<Self>) {
        self.dismiss_quick_switcher(cx);
        self.dismiss_settings();
        self.show_join = false;
        self.image_modal = None;
        self.message_menu = None;
        self.profile_popup = None;
        self.conversation_menu = None;
        let Some(index) = self
            .servers
            .iter()
            .position(|server| server.origin.as_str() == request.origin)
        else {
            return;
        };
        match request.target {
            NotificationTarget::Channel(channel_id) => {
                if self.dm_view {
                    self.leave_dm_view(cx);
                }
                if self.selected != Some(index) {
                    self.switch_server(index, cx);
                }
                self.select_channel(channel_id, cx);
            }
            NotificationTarget::Direct(conversation_id) => {
                self.open_aggregate_dm(index, conversation_id, cx);
            }
        }
        self.focus_composer = true;
        cx.notify();
    }

    fn sync_theme_form(&mut self, cx: &mut Context<Self>) {
        let theme = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| server.theme.as_ref());
        let fallback = self.default_palette();
        let (accent, background, surface, text) = match theme {
            Some(theme) => (
                theme.accent.clone(),
                theme.background.clone(),
                theme.surface.clone(),
                theme.text.clone(),
            ),
            None => (
                rgb_hex(fallback.accent),
                rgb_hex(fallback.background),
                rgb_hex(fallback.surface),
                rgb_hex(fallback.text),
            ),
        };
        self.theme_accent.update(cx, |input, cx| {
            input.set_content(accent, "#rrggbb".into(), cx)
        });
        self.theme_background.update(cx, |input, cx| {
            input.set_content(background, "#rrggbb".into(), cx)
        });
        self.theme_surface.update(cx, |input, cx| {
            input.set_content(surface, "#rrggbb".into(), cx)
        });
        self.theme_text.update(cx, |input, cx| {
            input.set_content(text, "#rrggbb".into(), cx)
        });
    }

    fn pick_appearance_file(
        &mut self,
        origin: Origin,
        kind: AppearanceKind,
        cx: &mut Context<Self>,
    ) {
        if self.appearance_busy.is_some() || self.appearance_picking.is_some() {
            return;
        }
        self.appearance_picking = Some(origin.clone());
        cx.notify();
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Choose an image".into()),
        });
        cx.spawn(async move |this, cx| {
            let path = match receiver.await {
                Ok(Ok(Some(mut paths))) => paths.pop(),
                _ => None,
            };
            let Some(path) = path else {
                let _ = this.update(cx, |state, cx| {
                    state.appearance_picking = None;
                    cx.notify();
                });
                return;
            };
            let outcome = cx
                .background_executor()
                .spawn(async move { read_upload_file(&path) })
                .await;
            let _ = this.update(cx, |state, cx| {
                state.appearance_picking = None;
                match outcome {
                    Ok(bytes) => {
                        let action = match kind {
                            AppearanceKind::Avatar => AppearanceAction::UploadAvatar(bytes),
                            AppearanceKind::ServerIcon => AppearanceAction::UploadServerIcon(bytes),
                            AppearanceKind::Theme => return,
                        };
                        state.send_appearance(origin.clone(), action, cx);
                    }
                    Err(message) => {
                        state.appearance_error = Some((origin.clone(), kind, message));
                        state.appearance_notice = None;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn send_appearance(
        &mut self,
        origin: Origin,
        action: AppearanceAction,
        cx: &mut Context<Self>,
    ) {
        if self.appearance_busy.is_some() {
            return;
        }
        let (kind, success_text) = match &action {
            AppearanceAction::UploadAvatar(_) => {
                (AppearanceKind::Avatar, "Profile thumbnail updated.")
            }
            AppearanceAction::RemoveAvatar => {
                (AppearanceKind::Avatar, "Profile thumbnail removed.")
            }
            AppearanceAction::UploadServerIcon(_) => {
                (AppearanceKind::ServerIcon, "Server icon updated.")
            }
            AppearanceAction::RemoveServerIcon => {
                (AppearanceKind::ServerIcon, "Server icon removed.")
            }
            AppearanceAction::SetTheme(_) => (AppearanceKind::Theme, "Server theme applied."),
            AppearanceAction::ClearTheme => (AppearanceKind::Theme, "Server theme cleared."),
        };
        self.appearance_busy = Some(origin.clone());
        self.appearance_error = None;
        self.appearance_notice = None;
        self.appearance_success = Some(success_text.to_owned());
        if self
            .commands
            .send(Command::Appearance(origin.clone(), action))
            .is_err()
        {
            self.appearance_busy = None;
            self.appearance_success = None;
            self.appearance_error =
                Some((origin, kind, "The background worker stopped.".to_owned()));
        }
        cx.notify();
    }

    fn ensure_thumbnails(&mut self) {
        let mut wanted: Vec<(Origin, String)> = Vec::new();
        for server in &self.servers {
            if let Some(url) = &server.server_icon {
                wanted.push((server.origin.clone(), url.clone()));
            }
            for emote in &server.emotes {
                if valid_emote_asset_url(&emote.url) {
                    wanted.push((server.origin.clone(), emote.url.clone()));
                }
            }
        }
        if let Some(server) = self.selected.and_then(|index| self.servers.get(index)) {
            if let Some(conversation) = &server.chat.conversation {
                for visible in conversation.messages.values() {
                    if let Some(avatar) = server
                        .members
                        .iter()
                        .find(|member| member.id == visible.message.author_id)
                        .and_then(|member| member.avatar.as_deref())
                    {
                        wanted.push((server.origin.clone(), avatar.to_owned()));
                    }
                }
            }
            if let Some(presence) = &server.chat.voice_presence {
                for parts in presence.values() {
                    for participant in parts {
                        if let Some(avatar) = server
                            .members
                            .iter()
                            .find(|member| member.id == participant.member_id)
                            .and_then(|member| member.avatar.as_deref())
                        {
                            wanted.push((server.origin.clone(), avatar.to_owned()));
                        }
                    }
                }
            }
            if let Some(member) = &server.membership
                && let Some(avatar) = &member.avatar
            {
                wanted.push((server.origin.clone(), avatar.clone()));
            }
            for member in &server.members {
                if let Some(avatar) = &member.avatar {
                    wanted.push((server.origin.clone(), avatar.clone()));
                }
            }
            for conversation in &server.chat.direct.conversations {
                if let Some(avatar) = &conversation.member.avatar {
                    wanted.push((server.origin.clone(), avatar.clone()));
                }
            }
            if let Some(open) = &server.chat.direct.open {
                for visible in open.messages.values() {
                    if let Some(avatar) = server
                        .members
                        .iter()
                        .find(|member| member.id == visible.message.author_id)
                        .and_then(|member| member.avatar.as_deref())
                    {
                        wanted.push((server.origin.clone(), avatar.to_owned()));
                    }
                }
            }
        }
        let mut seen = HashSet::new();
        for (origin, url) in wanted {
            if !seen.insert(url.clone()) {
                continue;
            }
            if self.thumbnails.contains_key(&url)
                || self.thumbnail_pending.contains(&url)
                || self.thumbnail_failed.contains(&url)
            {
                continue;
            }
            if self.thumbnail_pending.len() >= MAX_THUMBNAIL_INFLIGHT {
                break;
            }
            self.thumbnail_pending.insert(url.clone());
            if self
                .commands
                .send(Command::FetchThumbnail(origin, url.clone()))
                .is_err()
            {
                self.thumbnail_pending.remove(&url);
                self.thumbnail_failed.insert(url);
            }
        }
    }

    /// Drop cached decodes for URLs no longer referenced by any home
    /// payload, so changed/removed thumbnails do not accumulate memory.
    fn prune_thumbnails(&mut self) {
        let mut live: HashSet<String> = HashSet::new();
        for server in &self.servers {
            if let Some(url) = &server.server_icon {
                live.insert(url.clone());
            }
            for emote in &server.emotes {
                live.insert(emote.url.clone());
            }
            for member in &server.members {
                if let Some(url) = &member.avatar {
                    live.insert(url.clone());
                }
            }
            for conversation in &server.chat.direct.conversations {
                if let Some(url) = &conversation.member.avatar {
                    live.insert(url.clone());
                }
            }
            if let Some(member) = &server.membership
                && let Some(url) = &member.avatar
            {
                live.insert(url.clone());
            }
        }
        self.thumbnails.retain(|url, _| live.contains(url));
        self.thumbnail_failed.retain(|url| live.contains(url));
        self.thumbnail_pending.retain(|url| live.contains(url));
    }

    fn apply(&mut self, reply: Reply, cx: &mut Context<Self>) {
        match reply {
            Reply::ProfileOpened {
                origins,
                signed_out,
            } => {
                let known_origins = origins.clone();
                self.servers = origins
                    .into_iter()
                    .map(|origin| {
                        let signed_out = signed_out.contains(&origin);
                        ShellServer {
                            origin,
                            name: None,
                            theme: None,
                            server_icon: None,
                            emotes: Vec::new(),
                            channels: Vec::new(),
                            members: Vec::new(),
                            membership: None,
                            self_id: String::new(),
                            generation: 0,
                            upload_max_bytes: 0,
                            message_max_bytes: 0,
                            signed_out,
                            removed: None,
                            unavailable: None,
                            chat: ChatData::default(),
                        }
                    })
                    .collect();
                self.persist_server_layout();
                self.dm_notification_last.clear();
                self.selected = (!self.servers.is_empty()).then_some(0);
                self.show_join = self.selected.is_none();
                self.focus_join = self.show_join.then_some(JoinField::Origin);
                self.profile_error = None;
                self.loaded = true;
                self.prune_missing_server_drafts(&known_origins);
            }
            Reply::ProfileReadFailed(error) => {
                self.profile_error = Some(error);
                self.loaded = true;
            }
            Reply::CredentialStorage {
                remember_me,
                plaintext,
            } => {
                self.remember_me = remember_me;
                self.plaintext_credentials = plaintext;
            }
            Reply::Joined { origin, server } => {
                let index = self.upsert_home(origin, server, cx);
                if self.show_join || self.selected.is_none() {
                    self.selected = Some(index);
                    self.show_join = false;
                }
                self.reset_join_form(cx);
            }
            Reply::JoinFailed { request, error } => {
                self.joining = false;
                self.join_mode = JoinMode::Join;
                self.join_invite.update(cx, |input, cx| {
                    input.set_content(request.invite, String::new(), cx)
                });
                self.join_display_name.update(cx, |input, cx| {
                    input.set_content(request.display_name, String::new(), cx)
                });
                self.join_username.update(cx, |input, cx| {
                    input.set_content(request.username, String::new(), cx)
                });
                self.join_password.update(cx, |input, cx| {
                    input.set_content(request.password, String::new(), cx)
                });
                let focus = match error {
                    JoinFailure::Api(ApiError::NameTaken) => JoinField::DisplayName,
                    JoinFailure::Api(ApiError::UsernameTaken | ApiError::InvalidUsername) => {
                        JoinField::Username
                    }
                    JoinFailure::Api(ApiError::InvalidPassword) => JoinField::Password,
                    JoinFailure::Api(ApiError::InvalidInput | ApiError::InviteUnusable) => {
                        JoinField::Invite
                    }
                    _ => JoinField::Submit,
                };
                self.show_join_error(error.message(), focus);
            }
            Reply::SignInFailed {
                username,
                password,
                error,
            } => {
                self.joining = false;
                self.join_mode = JoinMode::SignIn;
                self.join_username.update(cx, |input, cx| {
                    input.set_content(username, String::new(), cx)
                });
                self.join_password.update(cx, |input, cx| {
                    input.set_content(password, String::new(), cx)
                });
                let focus = match error {
                    SignInFailure::InvalidCredentials => JoinField::Password,
                    _ => JoinField::Submit,
                };
                self.show_join_error(error.message(), focus);
            }
            Reply::UnlockFailed { origin } => {
                if self.unlocking.as_ref() == Some(&origin) {
                    self.unlocking = None;
                }
                self.unlock_failed = Some(origin);
            }
            Reply::ResetPasswordFailed {
                username,
                reset_token,
                password,
                error,
            } => {
                self.joining = false;
                self.join_mode = JoinMode::ResetPassword;
                self.join_username.update(cx, |input, cx| {
                    input.set_content(username, String::new(), cx)
                });
                self.join_reset_token.update(cx, |input, cx| {
                    input.set_content(reset_token, String::new(), cx)
                });
                self.join_password.update(cx, |input, cx| {
                    input.set_content(password, String::new(), cx)
                });
                let focus = match error {
                    ResetPasswordFailure::InvalidToken => JoinField::ResetToken,
                    ResetPasswordFailure::Api(ApiError::InvalidPassword) => JoinField::Password,
                    ResetPasswordFailure::Api(ApiError::InvalidUsername) => JoinField::Username,
                    _ => JoinField::Submit,
                };
                self.show_join_error(error.message(), focus);
            }
            Reply::AdminUpdated { origin, data } => {
                if self.admin_origin.as_ref() == Some(&origin) {
                    match data {
                        AdminData::Members(members) => self.admin_members = members,
                        AdminData::ResetToken(token) => self.admin_token = Some(token),
                        AdminData::Changed(id, is_admin) => {
                            for member in &mut self.admin_members {
                                if member.id == id {
                                    member.is_admin = is_admin;
                                }
                            }
                        }
                        AdminData::Removed(id) => {
                            self.admin_members.retain(|member| member.id != id);
                        }
                        AdminData::Channels(channels) => {
                            self.admin_channels_loaded = true;
                            if self.admin_channel_busy.is_none() {
                                self.admin_channels = channels;
                                self.sort_admin_channels();
                                self.admin_channel_error = None;
                            }
                        }
                        AdminData::Channel(channel) => {
                            self.admin_channels_loaded = true;
                            let pending = self.admin_channel_pending.take();
                            let existing = self
                                .admin_channels
                                .iter()
                                .position(|existing| existing.id == channel.id);
                            let created = existing.is_none();
                            match existing {
                                Some(position) => self.admin_channels[position] = channel.clone(),
                                None => self.admin_channels.push(channel.clone()),
                            }
                            self.sort_admin_channels();
                            let create_value = self
                                .admin_channel_create_name
                                .read(cx)
                                .value()
                                .trim()
                                .to_owned();
                            if pending == Some(ChannelAdminRequest::Create)
                                || (pending.is_none()
                                    && created
                                    && validate_channel_name(&create_value).ok().as_deref()
                                        == Some(channel.name.as_str()))
                            {
                                self.admin_channel_create_name
                                    .update(cx, |input, cx| input.clear(cx));
                            }
                            if pending == Some(ChannelAdminRequest::Rename)
                                || self.admin_channel_renaming.as_deref()
                                    == Some(channel.id.as_str())
                            {
                                self.admin_channel_renaming = None;
                                self.admin_channel_rename_input
                                    .update(cx, |input, cx| input.clear(cx));
                            }
                            if matches!(
                                pending,
                                Some(ChannelAdminRequest::Archive | ChannelAdminRequest::Restore)
                            ) || self.admin_channel_archive_confirm.as_deref()
                                == Some(channel.id.as_str())
                            {
                                self.admin_channel_archive_confirm = None;
                            }
                            self.admin_channel_busy = None;
                            self.admin_channel_error = None;
                            self.admin_channel_notice = Some(
                                match pending {
                                    Some(ChannelAdminRequest::Create) => "Channel created.",
                                    Some(ChannelAdminRequest::Rename) => "Channel renamed.",
                                    Some(ChannelAdminRequest::Archive) => "Channel archived.",
                                    Some(ChannelAdminRequest::Restore) => "Channel restored.",
                                    None => "Channel updated.",
                                }
                                .to_owned(),
                            );
                        }
                        AdminData::AttachmentLimits(settings) => {
                            let saved = self.admin_attachment_saved_request;
                            self.admin_attachment_saved_request = false;
                            self.admin_attachment_error = None;
                            self.admin_attachment_limits_for = Some(origin.clone());
                            self.admin_attachment_notice =
                                saved.then(|| "Attachment limits saved.".to_owned());
                            let upload = format_limit_mib(settings.upload_max_bytes);
                            let storage = format_limit_mib(settings.storage_max_bytes);
                            self.attachment_upload_limit.update(cx, |input, cx| {
                                input.set_content(upload, "Upload limit (MiB)".into(), cx)
                            });
                            self.attachment_storage_limit.update(cx, |input, cx| {
                                input.set_content(storage, "Storage limit (MiB)".into(), cx)
                            });
                            self.attachment_message_limit.update(cx, |input, cx| {
                                input.set_content(
                                    settings.message_max_bytes.to_string(),
                                    "Message limit (bytes)".into(),
                                    cx,
                                )
                            });
                            if let Some(server) = self
                                .servers
                                .iter_mut()
                                .find(|server| server.origin == origin)
                            {
                                server.upload_max_bytes = settings.upload_max_bytes;
                                server.message_max_bytes = settings.message_max_bytes;
                            }
                        }
                        AdminData::Invite(invite) => {
                            self.admin_invite = Some(invite);
                            self.admin_invite_busy = None;
                            self.admin_invite_error = None;
                        }
                    }
                    self.admin_error = None;
                }
            }
            Reply::AdminFailed { origin, error } => {
                if self.admin_origin.as_ref() == Some(&origin) {
                    self.admin_error = Some(error.message().to_owned());
                    if error == ApiError::AdminRequired {
                        self.admin_origin = None;
                        self.admin_token = None;
                        self.admin_members.clear();
                        self.reset_admin_invite_state();
                        self.admin_attachment_limits_for = None;
                        self.admin_attachment_notice = None;
                        self.admin_denied_origin = Some(origin.clone());
                        let _ = self.commands.send(Command::FetchHome(origin));
                    }
                }
            }
            Reply::AdminInviteFailed { origin, error } => {
                if self.admin_origin.as_ref() == Some(&origin) {
                    self.admin_invite_busy = None;
                    if matches!(
                        error,
                        ApiError::AdminRequired
                            | ApiError::MembershipUnknown
                            | ApiError::MembershipLost
                    ) {
                        let admin_required = error == ApiError::AdminRequired;
                        self.admin_origin = None;
                        self.admin_token = None;
                        self.admin_members.clear();
                        self.reset_admin_invite_state();
                        self.admin_attachment_limits_for = None;
                        self.admin_attachment_notice = None;
                        if admin_required {
                            self.admin_denied_origin = Some(origin.clone());
                        }
                        let _ = self.commands.send(Command::FetchHome(origin));
                    } else {
                        self.admin_invite_error = Some(error.message().to_owned());
                    }
                }
            }
            Reply::AdminChannelFailed { origin, error } => {
                if self.admin_origin.as_ref() == Some(&origin) {
                    self.admin_channel_busy = None;
                    self.admin_channel_pending = None;
                    self.admin_channel_notice = None;
                    self.admin_channel_error = Some(error.message().to_owned());
                    if error.needs_refresh() {
                        let admin_required =
                            matches!(error, ChannelError::Api(ApiError::AdminRequired));
                        self.admin_origin = None;
                        self.admin_token = None;
                        self.admin_members.clear();
                        self.reset_admin_invite_state();
                        self.admin_attachment_limits_for = None;
                        self.admin_attachment_notice = None;
                        self.admin_channels.clear();
                        self.admin_channels_loaded = false;
                        self.admin_channel_renaming = None;
                        self.admin_channel_archive_confirm = None;
                        self.admin_channel_busy = None;
                        self.admin_channel_pending = None;
                        self.admin_channel_notice = None;
                        if admin_required {
                            self.admin_denied_origin = Some(origin.clone());
                        }
                    }
                }
            }
            Reply::AttachmentLimitsFailed { origin, error } => {
                if self.admin_origin.as_ref() == Some(&origin) {
                    self.admin_attachment_error = Some(error.message().to_owned());
                    self.admin_attachment_notice = None;
                    self.admin_attachment_saved_request = false;
                    if error == ApiError::AdminRequired {
                        self.admin_origin = None;
                        self.admin_token = None;
                        self.admin_members.clear();
                        self.reset_admin_invite_state();
                        self.admin_attachment_limits_for = None;
                        self.admin_denied_origin = Some(origin.clone());
                        let _ = self.commands.send(Command::FetchHome(origin));
                    }
                }
            }
            Reply::AccountUpgraded { origin, server } => {
                let matched = self.upgrade_origin.as_ref() == Some(&origin);
                self.upsert_home(origin, server, cx);
                if matched {
                    self.reset_upgrade_form(None, cx);
                }
            }
            Reply::AccountUpgradeFailed {
                origin,
                username,
                password,
                error,
            } => {
                if error == ApiError::AccountAlreadyUpgraded {
                    let _ = self.commands.send(Command::FetchHome(origin.clone()));
                }
                if self.upgrade_origin.as_ref() == Some(&origin) {
                    self.upgrade_username.update(cx, |input, cx| {
                        input.set_content(username, String::new(), cx)
                    });
                    self.upgrade_password.update(cx, |input, cx| {
                        input.set_content(password, String::new(), cx)
                    });
                    self.upgrade_error = Some(error.message().to_owned());
                    self.focus_upgrade = match error {
                        ApiError::UsernameTaken | ApiError::InvalidUsername => {
                            Some(UpgradeField::Username)
                        }
                        ApiError::InvalidPassword => Some(UpgradeField::Password),
                        _ => None,
                    };
                }
            }
            Reply::DisplayNameChanged { origin, server } => {
                let new_name = server.home.membership.display_name.clone();
                let member_id = server.home.membership.id.clone();
                let index = self.upsert_home(origin.clone(), server, cx);
                rename_member_in_server(&mut self.servers[index], &member_id, &new_name);
                if self.display_name_origin.as_ref() == Some(&origin) {
                    self.display_name_input.update(cx, |input, cx| {
                        input.set_content(new_name, "Display name".into(), cx)
                    });
                    self.display_name_error = None;
                }
            }
            Reply::DisplayNameChangeFailed { origin, error } => {
                if matches!(
                    error,
                    ApiError::MembershipUnknown | ApiError::MembershipLost
                ) {
                    let _ = self.commands.send(Command::FetchHome(origin.clone()));
                }
                if self.display_name_origin.as_ref() == Some(&origin) {
                    self.display_name_error = Some(error.message().to_owned());
                    self.focus_display_name = true;
                }
            }
            Reply::MemberGainSaveFailed { origin } => {
                self.gain_error = Some(origin);
            }
            Reply::HomeLoaded {
                origin,
                result: Ok(server),
            } => {
                if self.unlocking.as_ref() == Some(&origin) {
                    self.unlocking = None;
                }
                if self.unlock_failed.as_ref() == Some(&origin) {
                    self.unlock_failed = None;
                }
                self.compatibility_actions.remove(&origin);
                let index = self.upsert_home(origin, server, cx);
                if self.selected.is_none() {
                    self.selected = Some(index);
                    if !self.joining && self.join_origin.read(cx).value().is_empty() {
                        self.show_join = false;
                    }
                }
            }
            Reply::HomeLoaded {
                origin,
                result: Err(error),
            } => {
                if self.unlocking.as_ref() == Some(&origin) {
                    self.unlocking = None;
                }
                let compatibility = match &error {
                    ApiError::Compatibility { message, action } => Some((message.clone(), *action)),
                    _ => None,
                };
                if error == ApiError::MembershipUnknown {
                    self.compatibility_actions.remove(&origin);
                    self.remove_unrecognized(&origin, cx);
                } else if let Some((message, action)) = compatibility {
                    self.compatibility_actions.insert(origin.clone(), action);
                    if let Some(index) = self.servers.iter().position(|s| s.origin == origin) {
                        self.servers[index].unavailable = Some(message);
                        self.servers[index].removed = None;
                        self.servers[index].signed_out = false;
                    } else {
                        self.servers.push(ShellServer {
                            origin,
                            name: None,
                            theme: None,
                            emotes: Vec::new(),
                            server_icon: None,
                            channels: Vec::new(),
                            members: Vec::new(),
                            membership: None,
                            self_id: String::new(),
                            generation: 0,
                            upload_max_bytes: 0,
                            message_max_bytes: 0,
                            signed_out: false,
                            removed: None,
                            unavailable: Some(message),
                            chat: ChatData::default(),
                        });
                    }
                } else {
                    self.compatibility_actions.remove(&origin);
                    let index =
                        if let Some(index) = self.servers.iter().position(|s| s.origin == origin) {
                            let server = &mut self.servers[index];
                            server.unavailable = Some(error.message().to_owned());
                            server.removed = None;
                            server.signed_out = false;
                            server.membership = None;
                            server.members.clear();
                            server.name = None;
                            server.theme = None;
                            server.server_icon = None;
                            server.channels.clear();
                            server.self_id.clear();
                            server.generation = 0;
                            server.chat = ChatData::default();
                            index
                        } else {
                            self.servers.push(ShellServer {
                                origin: origin.clone(),
                                name: None,
                                theme: None,
                                emotes: Vec::new(),
                                server_icon: None,
                                channels: Vec::new(),
                                members: Vec::new(),
                                membership: None,
                                self_id: String::new(),
                                generation: 0,
                                upload_max_bytes: 0,
                                message_max_bytes: 0,
                                signed_out: false,
                                removed: None,
                                unavailable: Some(error.message().to_owned()),
                                chat: ChatData::default(),
                            });
                            self.servers.len() - 1
                        };
                    if self.selected.is_none() {
                        self.selected = Some(index);
                        if !self.joining && self.join_origin.read(cx).value().is_empty() {
                            self.show_join = false;
                        }
                    }
                    self.prune_thumbnails();
                    self.prune_media_state();
                    self.loaded = true;
                }
            }
            Reply::Text { origin, update } => {
                if let Some(index) = self.servers.iter().position(|s| s.origin == origin) {
                    self.apply_text_update(index, update, cx);
                }
            }
            Reply::AttachmentUploaded {
                origin,
                client_id,
                result,
            } => {
                if let Some(index) = self.servers.iter().position(|s| s.origin == origin) {
                    self.apply_attachment_uploaded(index, &client_id, result, cx);
                }
            }
            Reply::AttachmentFetched {
                origin,
                attachment_id,
                kind,
                result,
            } => {
                self.apply_attachment_fetched(origin, attachment_id, kind, result, cx);
            }
            Reply::AttachmentDownloaded {
                origin,
                attachment_id,
                result,
            } => {
                self.apply_attachment_downloaded(origin, attachment_id, result, cx);
            }
            Reply::EmoteUploaded {
                origin,
                name,
                result,
            } => {
                if self.admin_origin.as_ref() == Some(&origin) {
                    self.admin_emote_busy = None;
                    match result {
                        Ok(_) => {
                            self.admin_emote_error = None;
                            self.admin_emote_notice = Some("Custom emote added.".to_owned());
                            self.admin_emote_file = None;
                            self.admin_emote_name
                                .update(cx, |input, cx| input.clear(cx));
                            let _ = self.commands.send(Command::FetchHome(origin));
                        }
                        Err(error) => {
                            self.admin_emote_error = Some(error.message().to_owned());
                            self.admin_emote_notice = None;
                        }
                    }
                    cx.notify();
                }

                let _ = name;
            }
            Reply::EmoteDeleted { origin, id, result } => {
                if self.admin_origin.as_ref() == Some(&origin) {
                    self.admin_emote_busy = None;
                    match result {
                        Ok(()) => {
                            self.admin_emote_delete_confirm = None;
                            self.admin_emote_error = None;
                            self.admin_emote_notice = Some("Custom emote deleted.".to_owned());
                            let _ = self.commands.send(Command::FetchHome(origin));
                        }
                        Err(error) => {
                            self.admin_emote_error = Some(error.message().to_owned());
                            self.admin_emote_notice = None;
                        }
                    }
                    cx.notify();
                }
                let _ = id;
            }
            Reply::ScreenSources { id, result } => {
                self.apply_screen_sources(id, result, cx);
            }
            Reply::Voice { id, update } => match update {
                voice::Update::Screen(receiver) => self.observe_screen(id, receiver, cx),
                voice::Update::Camera(receiver) => self.observe_camera(id, receiver, cx),
                voice::Update::E2ee(receiver) => self.observe_e2ee(id, receiver, cx),
                update => {
                    if self.voice.active().is_some_and(|call| call.id == id) {
                        match &update {
                            voice::Update::Ended(_) => {
                                self.clear_screen_session(cx);
                                self.clear_camera_session(cx);
                                cx.notify();
                            }
                            voice::Update::MicrophoneError(_) => cx.notify(),
                            _ => {}
                        }
                    }
                    if let Some(command) = self.voice.update(id, update) {
                        let _ = self.commands.send(command);
                        cx.notify();
                    } else if self.voice.active().is_none() {
                        self.call_device_menu = None;
                    }
                }
            },
            Reply::Appearance {
                origin,
                action,
                result,
            } => {
                if self.appearance_busy.as_ref() == Some(&origin) {
                    self.appearance_busy = None;
                }
                match result {
                    Ok(outcome) => {
                        self.appearance_error = None;
                        let text = self
                            .appearance_success
                            .take()
                            .unwrap_or_else(|| "Saved.".to_owned());
                        self.appearance_notice = Some((origin.clone(), action, text));
                        let mut theme_changed = false;
                        match outcome {
                            AppearanceResult::Done => {}
                            AppearanceResult::ThemeSet(theme) => {
                                if let Some(server) =
                                    self.servers.iter_mut().find(|s| s.origin == origin)
                                {
                                    theme_changed = server.theme.as_ref() != Some(&theme);
                                    server.theme = Some(theme);
                                }
                            }
                            AppearanceResult::ThemeCleared => {
                                if let Some(server) =
                                    self.servers.iter_mut().find(|s| s.origin == origin)
                                {
                                    theme_changed = server.theme.is_some();
                                    server.theme = None;
                                }
                            }
                        }
                        let selected_matches = self
                            .selected
                            .and_then(|index| self.servers.get(index))
                            .is_some_and(|server| server.origin == origin);
                        if theme_changed && self.show_settings && selected_matches {
                            self.sync_theme_form(cx);
                        }
                    }
                    Err(error) => {
                        self.appearance_success = None;
                        self.appearance_error = Some((origin, action, error.message().to_owned()));
                    }
                }
            }
            Reply::Thumbnail { url, result } => {
                self.thumbnail_pending.remove(&url);
                match result {
                    Ok(bytes) => {
                        self.thumbnail_failed.remove(&url);
                        self.thumbnails
                            .insert(url, Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
                    }
                    Err(_) => {
                        self.thumbnail_failed.insert(url);
                    }
                }
                self.prune_thumbnails();
            }
            Reply::AudioSettingsSaveFailed => {
                self.audio_save_failed = true;
            }
            Reply::ServerAddressChanged { origin, new_origin } => {
                self.apply_server_address_changed(origin, new_origin, cx);
            }
            Reply::ServerAddressChangeFailed { origin, error } => {
                if self.server_address_busy.as_ref() == Some(&origin) {
                    self.server_address_busy = None;
                }
                self.server_address_error = Some((origin, error));
                cx.notify();
            }
            Reply::Left { origin, cleared } => {
                self.handle_server_left(origin, cleared, cx);
            }
            Reply::LeaveFailed { origin, error } => {
                if self.leave_pending.as_ref() == Some(&origin) {
                    self.leave_pending = None;
                }
                self.leave_error = Some((origin, error.message().to_owned()));
            }
            Reply::MembershipLost { origin, cleared } => {
                self.voice_membership_ended(&origin, cx);
                if let Some(server) = self.servers.iter_mut().find(|s| s.origin == origin) {
                    server.removed = Some(cleared);
                    server.membership = None;
                    server.members.clear();
                    server.name = None;
                    server.theme = None;
                    server.server_icon = None;
                    server.channels.clear();
                    server.self_id.clear();
                    server.generation = 0;
                    server.chat = ChatData::default();
                }
                self.prune_origin_drafts(&origin);
                self.prune_thumbnails();
                self.prune_media_state();
            }
            Reply::SignedOut { origin, cleared } => {
                if cleared {
                    self.voice_membership_ended(&origin, cx);
                    if let Some(server) = self
                        .servers
                        .iter_mut()
                        .find(|server| server.origin == origin)
                    {
                        server.signed_out = true;
                        server.removed = None;
                        server.unavailable = None;
                        server.membership = None;
                        server.members.clear();
                        server.name = None;
                        server.theme = None;
                        server.server_icon = None;
                        server.emotes.clear();
                        server.channels.clear();
                        server.self_id.clear();
                        server.generation = 0;
                        server.upload_max_bytes = 0;
                        server.message_max_bytes = 0;
                        server.chat = ChatData::default();
                    }
                    if self.admin_origin.as_ref() == Some(&origin) {
                        self.admin_origin = None;
                        self.admin_members.clear();
                        self.admin_token = None;
                        self.reset_admin_invite_state();
                    }
                    self.prune_origin_drafts(&origin);
                    if self.display_name_origin.as_ref() == Some(&origin) {
                        self.display_name_origin = None;
                        self.display_name_error = None;
                    }
                    if self.upgrade_origin.as_ref() == Some(&origin) {
                        self.reset_upgrade_form(None, cx);
                    }
                    if self.appearance_busy.as_ref() == Some(&origin) {
                        self.appearance_busy = None;
                        self.appearance_success = None;
                    }
                    if self.appearance_picking.as_ref() == Some(&origin) {
                        self.appearance_picking = None;
                    }
                    if self
                        .appearance_error
                        .as_ref()
                        .is_some_and(|(notice_origin, _, _)| notice_origin == &origin)
                    {
                        self.appearance_error = None;
                    }
                    if self
                        .appearance_notice
                        .as_ref()
                        .is_some_and(|(notice_origin, _, _)| notice_origin == &origin)
                    {
                        self.appearance_notice = None;
                    }
                    self.sign_out_confirm = None;
                    self.sign_out_pending = None;
                    self.sign_out_error = None;
                    self.prune_thumbnails();
                    self.prune_media_state();
                } else {
                    self.sign_out_confirm = None;
                    self.sign_out_pending = None;
                    self.sign_out_error = Some((
                        origin,
                        "Could not sign out of this server. Check the profile directory and permissions, then try again."
                            .to_owned(),
                    ));
                }
            }
        }
        self.prune_message_actions();
        if self.voice.target().is_none() {
            self.call_devices = None;
            self.call_device_menu = None;
        }
    }
}

fn save_read_map(directory: &std::path::Path, file: &str, map: &HashMap<String, i64>) {
    if directory.as_os_str().is_empty() {
        return;
    }
    let path = directory.join(file);
    if map.is_empty() {
        let _ = std::fs::remove_file(path);
    } else if let Ok(bytes) = serde_json::to_vec(map) {
        let _ = std::fs::write(path, bytes);
    }
}

fn rekey_prefix<T>(map: &mut HashMap<String, T>, old_prefix: &str, new_prefix: &str) -> bool {
    if old_prefix == new_prefix {
        return false;
    }
    let keys: Vec<String> = map
        .keys()
        .filter(|key| key.starts_with(old_prefix))
        .cloned()
        .collect();
    let mut changed = false;
    for key in keys {
        if let Some(value) = map.remove(&key) {
            let replaced = format!("{new_prefix}{}", &key[old_prefix.len()..]);
            map.insert(replaced, value);
            changed = true;
        }
    }
    changed
}

fn build_join_command(
    mode: JoinMode,
    origin_raw: &str,
    invite: &str,
    display_name: &str,
    username: &str,
    reset_token: &str,
    password: &str,
) -> Result<Command, (String, JoinField)> {
    let Some(origin) = Origin::parse(origin_raw) else {
        return Err((ORIGIN_ERROR.to_owned(), JoinField::Origin));
    };
    let username = username.trim();
    let password_length = "Use a password between 8 and 128 characters.";
    match mode {
        JoinMode::ResetPassword => {
            let reset_token = reset_token.trim();
            if username.is_empty() {
                return Err(("Enter a username.".to_owned(), JoinField::Username));
            }
            if reset_token.is_empty() {
                return Err((
                    "Enter the reset token from your administrator.".to_owned(),
                    JoinField::ResetToken,
                ));
            }
            if !(8..=128).contains(&password.chars().count()) {
                return Err((password_length.to_owned(), JoinField::Password));
            }
            Ok(Command::ResetPassword(
                origin,
                ResetPasswordRequest {
                    username: username.to_owned(),
                    reset_token: reset_token.to_owned(),
                    password: password.to_owned(),
                },
            ))
        }
        JoinMode::SignIn => {
            if username.is_empty() {
                return Err(("Enter a username.".to_owned(), JoinField::Username));
            }
            if password.is_empty() {
                return Err(("Enter your password.".to_owned(), JoinField::Password));
            }
            Ok(Command::SignIn(
                origin,
                SignInRequest {
                    username: username.to_owned(),
                    password: password.to_owned(),
                },
            ))
        }
        JoinMode::Join => {
            if invite.trim().is_empty() {
                return Err((
                    "Enter an invite code from your host.".to_owned(),
                    JoinField::Invite,
                ));
            }
            if display_name.trim().is_empty() {
                return Err(("Enter a display name.".to_owned(), JoinField::DisplayName));
            }
            if username.is_empty() {
                return Err(("Enter a username.".to_owned(), JoinField::Username));
            }
            if !(8..=128).contains(&password.chars().count()) {
                return Err((password_length.to_owned(), JoinField::Password));
            }
            Ok(Command::Join(
                origin,
                JoinRequest {
                    invite: invite.to_owned(),
                    display_name: display_name.to_owned(),
                    username: username.to_owned(),
                    password: password.to_owned(),
                },
            ))
        }
    }
}

fn device_rows(
    prefix: &str,
    close_call_menu: bool,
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
        let compact = prefix.starts_with("call-device");
        let id = format!("{prefix}-{}-{label}", if is_input { "in" } else { "out" });
        let debug_id = id.clone();
        let device_role = if is_input { "microphone" } else { "speakers" };
        let notice_label = label.clone();
        rows.push(
            div()
                .id(id)
                .debug_selector(move || debug_id.clone())
                .role(gpui::Role::Button)
                .aria_label(format!("Use {label} for {device_role}"))
                .focusable()
                .tab_stop(true)
                .focus_ring(palette)
                .when(!compact, |this| this.w_full())
                .px_3()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .when(selected, |this| this.bg(col(palette.selection_fill())))
                .when(!selected, |this| {
                    this.hover(|style| {
                        style
                            .bg(col(palette.hover()))
                            .text_color(col(palette.text))
                    })
                })
                .text_color(col(palette.text))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    if is_input {
                        this.audio_settings.input = choice.clone();
                        this.stop_device_tests();
                    } else {
                        this.audio_settings.output = choice.clone();
                        this.test_playback = None;
                    }
                    if close_call_menu {
                        this.call_device_menu = None;
                        this.focus_call_device_button = Some(if is_input {
                            CallDeviceKind::Input
                        } else {
                            CallDeviceKind::Output
                        });
                    }
                    if this.voice.active().is_some() {
                        let selected = this.resolve_call_devices();
                        this.device_rejoin_warning = if this.call_devices.as_ref()
                            == Some(&selected)
                        {
                            None
                        } else {
                            Some(format!(
                                "Audio device saved. Leave and rejoin the active call to use {notice_label} as the {device_role}."
                            ))
                        };
                    } else {
                        this.device_rejoin_warning = None;
                    }
                    this.apply_audio_settings(cx);
                    cx.notify();
                }))
                .child(label)
                .into_any_element(),
        );
    }
    rows
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ConversationTarget {
    server_index: usize,
    direct: bool,
    id: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ConversationMenuKind {
    Channel(String),
    Direct(String),
}

#[derive(Clone)]
enum ReadMarkerRollback {
    Channel(ChannelSummary),
    Direct(DirectConversation),
}

#[derive(Clone)]
struct ConversationMenu {
    server_index: usize,
    kind: ConversationMenuKind,
    position: Point<Pixels>,
}

#[derive(Clone)]
enum ServerMenuTarget {
    Server(Origin),
    Folder(String),
}

#[derive(Clone)]
struct ServerMenu {
    target: ServerMenuTarget,
    position: Point<Pixels>,
}

#[derive(Clone)]
enum FolderDialog {
    Create { origin: Origin },
    Rename { old: String },
}

#[derive(Clone)]
struct DirectListRow {
    server_index: usize,
    server_label: String,
    id: String,
    member_id: String,
    display_name: String,
    preview: String,
    unread: bool,
    available: bool,
    avatar: Option<Arc<Image>>,
}

fn server_display_label(server: &ShellServer) -> String {
    server
        .name
        .clone()
        .unwrap_or_else(|| server.origin.as_str().trim_end_matches('/').to_owned())
}

fn aggregate_direct_rows(
    servers: &[ShellServer],
    thumbnails: &HashMap<String, Arc<Image>>,
    filter: Option<&Origin>,
) -> Vec<DirectListRow> {
    let mut rows = Vec::new();
    for (server_index, server) in servers.iter().enumerate() {
        if filter.is_some_and(|origin| &server.origin != origin) {
            continue;
        }
        let server_label = server_display_label(server);
        for conversation in &server.chat.direct.conversations {
            let last = conversation.last_message.as_ref();
            let unread = conversation.unread_count > 0;
            let sort_ts = last
                .and_then(|message| message.sent_at_unix_ms)
                .unwrap_or(0);
            rows.push((
                sort_ts,
                DirectListRow {
                    server_index,
                    server_label: server_label.clone(),
                    id: conversation.id.clone(),
                    member_id: conversation.member.id.clone(),
                    display_name: conversation.member.display_name.clone(),
                    preview: direct_list_preview(last),
                    unread,
                    available: conversation.available,
                    avatar: conversation
                        .member
                        .avatar
                        .as_deref()
                        .and_then(|url| thumbnails.get(url))
                        .cloned(),
                },
            ));
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0));
    rows.into_iter().map(|(_, row)| row).collect()
}

#[derive(Clone)]
struct MemberListRow {
    id: String,
    display_name: String,
    avatar: Option<Arc<Image>>,
    is_self: bool,
    online: Option<bool>,
}

#[derive(Clone)]
struct PickerMemberRow {
    server_index: usize,
    server_label: String,
    id: String,
    display_name: String,
    avatar: Option<Arc<Image>>,
}

fn dm_list_panel(
    palette: Palette,
    rows: &[DirectListRow],
    picker_members: &[PickerMemberRow],
    filter_options: &[(usize, String, bool)],
    filter_active: Option<&Origin>,
    picker_open: bool,
    list_error: Option<&String>,
    direct_open_id: Option<&str>,
    selected: Option<usize>,
    lists_loaded: bool,
    cx: &mut Context<ShellState>,
) -> Div {
    let mut panel = div().flex().flex_col().gap_1().p_2().child(
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .pt_2()
            .pb_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(gpui::FontWeight::BOLD)
                    .text_color(col(palette.muted()))
                    .child("DIRECT MESSAGES"),
            )
            .child(div().flex_1())
            .child(
                div()
                    .id("dm-picker-toggle")
                    .debug_selector(|| "dm-picker-toggle".into())
                    .role(gpui::Role::Button)
                    .aria_label(if picker_open {
                        "Cancel new direct message"
                    } else {
                        "New direct message"
                    })
                    .aria_expanded(picker_open)
                    .focusable()
                    .tab_stop(true)
                    .border_1()
                    .border_color(gpui::transparent_black())
                    .cursor_pointer()
                    .rounded(px(6.0))
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .when(picker_open, |this| {
                        this.bg(col(palette.selection_fill()))
                            .border_color(col(palette.accent_text()))
                            .text_color(col(palette.text))
                            .hover(|style| style.border_color(col(palette.text)))
                    })
                    .when(!picker_open, |this| {
                        this.border_1()
                            .border_color(col(palette.hairline()))
                            .text_color(col(palette.secondary_text()))
                            .hover(|style| {
                                style.bg(col(palette.hover())).text_color(col(palette.text))
                            })
                    })
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.dm_picker_open = !this.dm_picker_open;
                        cx.notify();
                    }))
                    .focus_ring(palette)
                    .child(if picker_open { "Cancel" } else { "New" }),
            ),
    );
    let mut filter_chips = div().flex().flex_row().flex_wrap().gap_1().px_1().pb_1();
    filter_chips = filter_chips.child(
        div()
            .id("dm-filter-all")
            .debug_selector(|| "dm-filter-all".into())
            .role(gpui::Role::Button)
            .aria_label("All server direct messages")
            .aria_selected(filter_active.is_none())
            .focusable()
            .tab_stop(true)
            .border_1()
            .border_color(gpui::transparent_black())
            .cursor_pointer()
            .rounded(px(6.0))
            .px_2()
            .py_1()
            .text_xs()
            .when(filter_active.is_none(), |this| {
                this.bg(col(palette.selection_fill()))
                    .text_color(col(palette.text))
            })
            .when(filter_active.is_some(), |this| {
                this.border_1()
                    .border_color(col(palette.hairline()))
                    .text_color(col(palette.muted()))
                    .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)))
            })
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.dm_filter = None;
                cx.notify();
            }))
            .focus_ring(palette)
            .child("All"),
    );
    for (filter_index, label, active) in filter_options {
        let index_copy = *filter_index;
        let active = *active;
        filter_chips = filter_chips.child(
            div()
                .id(format!("dm-filter-{index_copy}"))
                .debug_selector({
                    let id = index_copy;
                    move || format!("dm-filter-{id}")
                })
                .role(gpui::Role::Button)
                .aria_label(format!("Direct messages on {label}"))
                .aria_selected(active)
                .focusable()
                .tab_stop(true)
                .border_1()
                .border_color(gpui::transparent_black())
                .cursor_pointer()
                .rounded(px(6.0))
                .px_2()
                .py_1()
                .text_xs()
                .when(active, |this| {
                    this.bg(col(palette.selection_fill()))
                        .text_color(col(palette.text))
                })
                .when(!active, |this| {
                    this.border_1()
                        .border_color(col(palette.hairline()))
                        .text_color(col(palette.muted()))
                        .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)))
                })
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.dm_filter = Some(this.servers[index_copy].origin.clone());
                    cx.notify();
                }))
                .focus_ring(palette)
                .child(div().max_w(px(110.0)).truncate().child(label.clone())),
        );
    }
    panel = panel.child(filter_chips);
    if let Some(error) = list_error {
        panel = panel.child(
            div()
                .id("dm-list-error")
                .debug_selector(|| "dm-list-error".into())
                .px_2()
                .py_1()
                .text_xs()
                .text_color(col(palette.danger()))
                .child(error.clone()),
        );
    }
    if picker_open {
        if picker_members.is_empty() {
            panel = panel.child(
                div()
                    .id("dm-picker-empty")
                    .debug_selector(|| "dm-picker-empty".into())
                    .px_1()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("No other members."),
            );
        } else {
            for member in picker_members {
                let member_id = member.id.clone();
                let server_index = member.server_index;
                panel = panel.child(
                    div()
                        .id(format!("dm-pick-{server_index}-{member_id}"))
                        .debug_selector({
                            let id = member_id.clone();
                            move || format!("dm-pick-{server_index}-{id}")
                        })
                        .role(gpui::Role::Button)
                        .aria_label(format!(
                            "Start direct message with {} on {}",
                            member.display_name, member.server_label
                        ))
                        .focusable()
                        .tab_stop(true)
                        .border_1()
                        .border_color(gpui::transparent_black())
                        .w_full()
                        .px_2()
                        .py_2()
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .hover(|style| style.bg(col(palette.hover())))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.open_member_dm(server_index, member_id.clone(), cx);
                        }))
                        .focus_ring(palette)
                        .child(avatar_element(
                            member.avatar.as_ref(),
                            &member.id,
                            &member.display_name,
                            28.0,
                            true,
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .flex_1()
                                .min_w_0()
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(col(palette.text))
                                        .child(member.display_name.clone()),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(col(palette.muted()))
                                        .child(member.server_label.clone()),
                                ),
                        ),
                );
            }
        }
    } else if rows.is_empty() {
        let failed = list_error.is_some();
        let (state_id, state_label) = if failed {
            ("dm-error-state", "Direct messages could not be loaded.")
        } else if !lists_loaded {
            ("dm-empty-state", "Loading direct messages…")
        } else if filter_active.is_some() {
            ("dm-empty-state", "No direct messages on this server.")
        } else {
            ("dm-empty-state", "No direct messages yet.")
        };
        let mut empty = div()
            .id(state_id)
            .debug_selector(move || state_id.into())
            .flex()
            .flex_col()
            .items_start()
            .gap_1()
            .px_2()
            .py_3()
            .text_xs()
            .text_color(col(palette.muted()))
            .child(state_label);
        if failed {
            let retry_selected = selected;
            empty = empty.child(
                ui::button(palette, "dm-retry", "Retry", ui::ButtonKind::Secondary).on_click(
                    cx.listener(move |this, _ev, _w, cx| {
                        if let Some(index) = retry_selected {
                            this.request_direct_list(index);
                            cx.notify();
                        }
                    }),
                ),
            );
        }
        panel = panel.child(empty);
    } else {
        for row in rows {
            let row_id = row.id.clone();
            let debug_row = row_id.clone();
            let row_server_index = row.server_index;
            let is_selected =
                selected == Some(row_server_index) && direct_open_id == Some(row.id.as_str());
            panel = panel.child(
                div()
                    .id(format!("dm-{row_id}"))
                    .debug_selector(move || format!("dm-{debug_row}"))
                    .role(gpui::Role::Button)
                    .aria_label(format!(
                        "Direct message with {}{}",
                        row.display_name,
                        if row.available { "" } else { " (unavailable)" }
                    ))
                    .focusable()
                    .tab_stop(true)
                    .w_full()
                    .px_2()
                    .py_2()
                    .rounded(px(6.0))
                    .border_l_2()
                    .border_color(gpui::transparent_black())
                    .aria_selected(is_selected)
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .when(is_selected, |this| {
                        this.bg(col(palette.selection_fill()))
                            .border_color(col(palette.accent_text()))
                            .text_color(col(palette.text))
                            .hover(|style| style.border_color(col(palette.text)))
                    })
                    .when(!is_selected, |this| {
                        this.hover(|style| style.bg(col(palette.hover())))
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener({
                            let menu_conversation = row.id.clone();
                            move |this, event: &MouseDownEvent, _window, cx| {
                                this.conversation_menu = Some(ConversationMenu {
                                    server_index: row_server_index,
                                    kind: ConversationMenuKind::Direct(menu_conversation.clone()),
                                    position: event.position,
                                });
                                this.focus_conversation_menu = true;
                                cx.notify();
                            }
                        }),
                    )
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.open_aggregate_dm(row_server_index, row_id.clone(), cx);
                    }))
                    .focus_ring(palette)
                    .child(avatar_element(
                        row.avatar.as_ref(),
                        &row.member_id,
                        &row.display_name,
                        28.0,
                        true,
                    ))
                    .child(
                        div()
                            .flex()
                            .flex_col()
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
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_sm()
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(col(palette.text))
                                            .child(row.display_name.clone()),
                                    )
                                    .when(row.unread, |this| {
                                        this.child(
                                            div()
                                                .size(px(8.0))
                                                .rounded_full()
                                                .bg(col(palette.accent_text())),
                                        )
                                    })
                                    .when(!row.available, |this| {
                                        this.child(
                                            div()
                                                .text_xs()
                                                .text_color(col(if is_selected {
                                                    palette.text
                                                } else {
                                                    palette.muted()
                                                }))
                                                .child("unavailable"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_xs()
                                    .text_color(col(if is_selected {
                                        palette.text
                                    } else {
                                        palette.muted()
                                    }))
                                    .child(format!("{} · {}", row.server_label, row.preview)),
                            ),
                    ),
            );
        }
    }
    panel
}

static BRAND_MARK: LazyLock<Arc<Image>> = LazyLock::new(|| {
    Arc::new(Image::from_bytes(
        ImageFormat::Png,
        crate::app_icon::MARK_PNG.to_vec(),
    ))
});

fn brand_mark(size: f32) -> gpui::Img {
    img(BRAND_MARK.clone())
        .size(px(size))
        .object_fit(ObjectFit::Contain)
}

fn member_avatar_image(
    server: Option<&ShellServer>,
    images: &HashMap<String, Arc<Image>>,
    member_id: &str,
) -> Option<Arc<Image>> {
    server?
        .members
        .iter()
        .find(|member| member.id == member_id)
        .and_then(|member| member.avatar.as_deref())
        .and_then(|url| images.get(url))
        .cloned()
}

fn avatar_element(
    image: Option<&Arc<Image>>,
    member_id: &str,
    display_name: &str,
    size: f32,
    small_text: bool,
) -> gpui::AnyElement {
    if let Some(image) = image {
        return img(image.clone())
            .size(px(size))
            .rounded(px(size / 2.0))
            .object_fit(ObjectFit::Cover)
            .into_any_element();
    }
    let initial = display_name
        .chars()
        .next()
        .unwrap_or('#')
        .to_uppercase()
        .collect::<String>();
    let mut placeholder = div()
        .size(px(size))
        .rounded_full()
        .bg(col(avatar_color(member_id)))
        .flex()
        .items_center()
        .justify_center()
        .line_height(px(size))
        .pt(px(1.0))
        .text_color(col((255, 255, 255)))
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(initial);
    placeholder = placeholder.text_size(px((size * 0.42).clamp(10.0, 16.0)));
    if small_text {
        placeholder = placeholder.text_sm();
    }
    placeholder.into_any_element()
}

fn participant_row(
    palette: Palette,
    origin: &Origin,
    member_id: &str,
    display_name: &str,
    speaking: bool,
    muted: bool,
    sharing_screen: bool,
    avatar: Option<&Arc<Image>>,
    is_self: bool,
    cx: &mut Context<ShellState>,
) -> gpui::AnyElement {
    let root = div().flex().flex_col().w_full();
    let participant_debug = member_id.to_owned();
    let voice_state = if muted {
        "muted"
    } else if speaking {
        "speaking"
    } else {
        "not speaking"
    };
    let mut row = div()
        .id(format!("participant-{member_id}"))
        .debug_selector(move || format!("participant-{participant_debug}"))
        .role(gpui::Role::ListItem)
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .pl_6()
        .pr_2()
        .py_1()
        .w_full()
        .rounded(px(6.0))
        .aria_label(if sharing_screen {
            format!("{display_name}: {voice_state}, sharing screen")
        } else {
            format!("{display_name}: {voice_state}")
        })
        .hover(|style| style.bg(col(palette.hover())))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .p(px(1.5))
                .rounded_full()
                .border_2()
                .border_color(if speaking {
                    col(palette.success())
                } else {
                    gpui::transparent_black()
                })
                .child(avatar_element(avatar, member_id, display_name, 22.0, true)),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .truncate()
                .text_sm()
                .when(speaking, |this| this.font_weight(gpui::FontWeight::BOLD))
                .text_color(col(if muted {
                    palette.muted()
                } else if speaking {
                    palette.text
                } else {
                    palette.secondary_text()
                }))
                .child(display_name.to_owned()),
        );
    if sharing_screen {
        let sharing_debug = member_id.to_owned();
        row = row.child(
            div()
                .id(format!("participant-sharing-{member_id}"))
                .debug_selector(move || format!("participant-sharing-{sharing_debug}"))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_color(col(palette.success()))
                .tooltip(ui::tooltip("Sharing screen", palette))
                .child(
                    gpui::svg()
                        .data(include_bytes!("../assets/screen-share.svg"))
                        .size(px(14.0))
                        .text_color(col(palette.success())),
                ),
        );
    }
    if muted {
        row = row.child(
            div()
                .rounded(px(4.0))
                .bg(col(palette.surface))
                .p(px(3.0))
                .text_color(col(palette.muted()))
                .child(
                    gpui::svg()
                        .data(include_bytes!("../assets/mic-off.svg"))
                        .size(px(14.0))
                        .text_color(col(palette.muted())),
                ),
        );
    }
    if !is_self {
        let menu_origin = origin.clone();
        let menu_member = member_id.to_owned();
        let menu_name = display_name.to_owned();
        row = row
            .aria_label(format!(
                "{display_name}: {voice_state}. Right-click to adjust volume."
            ))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                    this.gain_menu = Some(MemberVolumeMenu {
                        origin: menu_origin.clone(),
                        member_id: menu_member.clone(),
                        display_name: menu_name.clone(),
                        position: event.position,
                    });
                    cx.notify();
                }),
            );
    }
    root.child(row).into_any_element()
}

impl ShellState {
    fn render_member_volume_menu(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.gain_menu.clone()?;
        let gain = self.member_gain(&menu.origin, &menu.member_id);
        let card = div()
            .id("member-volume-menu")
            .debug_selector(|| "member-volume-menu".into())
            .role(gpui::Role::MenuListPopup)
            .aria_label(format!("Volume for {}", menu.display_name))
            .flex()
            .flex_col()
            .gap_2()
            .w(px(232.0))
            .p_3()
            .rounded(px(10.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.raised()))
            .shadow_lg()
            .occlude()
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.gain_menu = None;
                cx.notify();
            }))
            .child(
                div().flex().flex_row().items_center().gap_2().child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_sm()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(col(palette.text))
                        .child(menu.display_name.clone()),
                ),
            )
            .child(gain_slider(
                palette,
                &menu.origin,
                &menu.member_id,
                gain,
                cx,
            ));
        Some(
            deferred(
                anchored()
                    .position(menu.position)
                    .snap_to_window_with_margin(px(8.0))
                    .child(card),
            )
            .with_priority(22)
            .into_any_element(),
        )
    }
}

fn slider_gain_from_x(x: f32, left: f32, width: f32) -> f32 {
    if width <= 0.0 {
        return audio::DEFAULT_GAIN;
    }
    let fraction = ((x - left) / width).clamp(0.0, 1.0);
    fraction * audio::MAX_GAIN
}

fn slider_fraction_from_x(x: f32, left: f32, width: f32) -> f32 {
    if width <= 0.0 {
        return 0.0;
    }
    ((x - left) / width).clamp(0.0, 1.0)
}

fn format_media_time(ms: u64) -> String {
    let total_seconds = ms / 1_000;
    let hours = total_seconds / 3_600;
    let minutes = (total_seconds % 3_600) / 60;
    let seconds = total_seconds % 60;
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

fn media_slider<V: 'static>(
    palette: Palette,
    id: String,
    fraction: f32,
    grow: bool,
    on_change: Option<impl Fn(&mut V, f32, &mut Context<V>) + 'static>,
    cx: &mut Context<V>,
) -> gpui::AnyElement {
    let fraction = fraction.clamp(0.0, 1.0);
    let geometry = on_change.as_ref().map(|_| Rc::new(RefCell::new(None)));
    let mut slider = div()
        .debug_selector(|| id.clone())
        .id(id)
        .h(px(14.0))
        .child(canvas(
            {
                let geometry = geometry.clone();
                move |bounds, _, _| {
                    if let Some(geometry) = &geometry {
                        *geometry.borrow_mut() =
                            Some((f32::from(bounds.origin.x), f32::from(bounds.size.width)));
                    }
                }
            },
            move |bounds, _, window, _| {
                let width: f32 = bounds.size.width.into();
                let height: f32 = bounds.size.height.into();
                let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                let track_height = 8.0;
                let track_bounds = Bounds {
                    origin: point(px(left), px(top + (height - track_height) / 2.0)),
                    size: size(px(width), px(track_height)),
                };
                window.paint_quad(quad(
                    track_bounds,
                    px(4.0),
                    col(palette.input_bg()),
                    px(1.0),
                    col(palette.outline()),
                    Default::default(),
                ));
                if fraction > 0.0 {
                    let filled = Bounds {
                        origin: track_bounds.origin,
                        size: size(px(width * fraction), track_bounds.size.height),
                    };
                    window.paint_quad(quad(
                        filled,
                        px(4.0),
                        col(palette.accent_text()),
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));
                }
                let knob = 12.0;
                let knob_x =
                    (left + width * fraction - knob / 2.0).clamp(left, left + width - knob);
                window.paint_quad(quad(
                    Bounds {
                        origin: point(px(knob_x), px(top + (height - knob) / 2.0)),
                        size: size(px(knob), px(knob)),
                    },
                    px(6.0),
                    col(palette.text),
                    px(1.0),
                    col(palette.outline()),
                    Default::default(),
                ));
            },
        ));
    if let Some((on_change, geometry)) = on_change.zip(geometry) {
        let input = Rc::new(move |this: &mut V, x, cx: &mut Context<V>| {
            if let Some((left, width)) = *geometry.borrow() {
                on_change(this, slider_fraction_from_x(f32::from(x), left, width), cx);
            }
        });
        let drag = input.clone();
        slider = slider
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    input(this, event.position.x, cx);
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                if event.dragging() {
                    drag(this, event.position.x, cx);
                }
            }));
    }
    if grow {
        slider = slider.flex_1().min_w(px(96.0));
    } else {
        slider = slider.w(px(84.0));
    }
    slider.into_any_element()
}

fn media_time_row(
    palette: Palette,
    position_ms: u64,
    duration_ms: Option<u64>,
    slider: gpui::AnyElement,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_xs()
        .text_color(col(palette.text))
        .child(div().min_w(px(34.0)).child(format_media_time(position_ms)))
        .child(slider)
        .child(
            div()
                .min_w(px(34.0))
                .child(duration_ms.map_or_else(|| "—".into(), format_media_time)),
        )
}

fn media_volume_row(palette: Palette, volume: f32, slider: gpui::AnyElement) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .text_xs()
        .text_color(col(palette.text))
        .child("Volume")
        .child(slider)
        .child(format!("{}%", (volume * 100.0).round() as u8))
}

fn gain_slider(
    palette: Palette,
    origin: &Origin,
    member_id: &str,
    gain: f32,
    cx: &mut Context<ShellState>,
) -> Div {
    let gain = audio::clamp_gain(gain);
    let geometry: Rc<RefCell<Option<(f32, f32)>>> = Rc::new(RefCell::new(None));
    let paint_geometry = geometry.clone();
    let click_geometry = geometry.clone();
    let click_origin = origin.clone();
    let click_member = member_id.to_owned();
    let gain_track_debug = member_id.to_owned();
    let track = div()
        .id(format!("gain-track-{member_id}"))
        .debug_selector(move || format!("gain-track-{gain_track_debug}"))
        .flex_1()
        .min_w(px(36.0))
        .h(px(18.0))
        .cursor_pointer()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                let Some((left, width)) = *click_geometry.borrow() else {
                    return;
                };
                if width <= 0.0 {
                    return;
                }
                let gain = slider_gain_from_x(f32::from(event.position.x), left, width);
                this.set_member_gain(click_origin.clone(), click_member.clone(), gain, cx);
            }),
        )
        .child(canvas(
            move |bounds, _, _| {
                *paint_geometry.borrow_mut() =
                    Some((f32::from(bounds.origin.x), f32::from(bounds.size.width)));
            },
            move |bounds, _, window, _| {
                let width: f32 = bounds.size.width.into();
                let (left, top) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                let height: f32 = bounds.size.height.into();
                let track_height = 8.0;
                let track_bounds = Bounds {
                    origin: point(px(left), px(top + (height - track_height) / 2.0)),
                    size: size(px(width), px(track_height)),
                };
                window.paint_quad(quad(
                    track_bounds,
                    px(4.0),
                    col(palette.input_bg()),
                    px(1.0),
                    col(palette.outline()),
                    Default::default(),
                ));
                let fraction = (gain / audio::MAX_GAIN).clamp(0.0, 1.0);
                if fraction > 0.0 {
                    let filled = Bounds {
                        origin: track_bounds.origin,
                        size: size(px(width * fraction), track_bounds.size.height),
                    };
                    window.paint_quad(quad(
                        filled,
                        px(4.0),
                        col(palette.accent_text()),
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));
                }
                let knob = 12.0;
                let knob_x =
                    (left + width * fraction - knob / 2.0).clamp(left, left + width - knob);
                window.paint_quad(quad(
                    Bounds {
                        origin: point(px(knob_x), px(top + (height - knob) / 2.0)),
                        size: size(px(knob), px(knob)),
                    },
                    px(6.0),
                    col(palette.text),
                    px(1.0),
                    col(palette.outline()),
                    Default::default(),
                ));
            },
        ));

    let minus = {
        let origin = origin.clone();
        let member = member_id.to_owned();
        div()
            .id(format!("gain-minus-{member_id}"))
            .size(px(18.0))
            .rounded_md()
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.input_bg()))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .text_color(col(palette.text))
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                let current = this.member_gain(&origin, &member);
                this.set_member_gain(origin.clone(), member.clone(), current - 0.1, cx);
            }))
            .child("−")
    };
    let plus = {
        let origin = origin.clone();
        let member = member_id.to_owned();
        div()
            .id(format!("gain-plus-{member_id}"))
            .size(px(18.0))
            .rounded_md()
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.input_bg()))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_center()
            .text_color(col(palette.text))
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                let current = this.member_gain(&origin, &member);
                this.set_member_gain(origin.clone(), member.clone(), current + 0.1, cx);
            }))
            .child("+")
    };
    let reset = {
        let origin = origin.clone();
        let member = member_id.to_owned();
        div()
            .id(format!("gain-reset-{member_id}"))
            .cursor_pointer()
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.input_bg()))
            .rounded_md()
            .px_2()
            .py_1()
            .text_xs()
            .text_color(col(palette.text))
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                this.set_member_gain(origin.clone(), member.clone(), audio::DEFAULT_GAIN, cx);
            }))
            .child("Reset")
    };

    div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .w_full()
        .px_3()
        .pb_1()
        .child(minus)
        .child(track)
        .child(plus)
        .child(
            div()
                .w(px(34.0))
                .text_xs()
                .text_color(col(palette.text))
                .child(format!("{:.0}%", gain * 100.0)),
        )
        .child(reset)
}

fn server_status_label(status: &str, loading: &'static str) -> &'static str {
    match status {
        "Removed" => "Membership removed",
        "Signed out" => "Signed out",
        "Offline" => "Server unavailable",
        "Loading" => loading,
        "Text offline" => "Text offline",
        _ => loading,
    }
}

fn validate_display_name(value: &str) -> Result<(), &'static str> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.chars().count() > 64 {
        return Err("Enter a display name between 1 and 64 characters.");
    }
    if trimmed.chars().any(char::is_control) {
        return Err("Display names cannot contain control characters.");
    }
    Ok(())
}

fn validate_channel_name(value: &str) -> Result<String, &'static str> {
    let normalized: String = value.trim().nfc().collect();
    if normalized.is_empty() || normalized.chars().count() > 64 {
        return Err("Enter a channel name between 1 and 64 characters.");
    }
    if normalized.chars().any(char::is_control) {
        return Err("Channel names cannot contain control characters.");
    }
    Ok(normalized)
}

/// Update this server's cached message/roster data after a member's
/// display name changes (home refresh replaces membership and members).
fn rename_member_in_server(server: &mut ShellServer, member_id: &str, new_name: &str) {
    if let Some(conversation) = &mut server.chat.conversation {
        for visible in conversation.messages.values_mut() {
            if visible.message.author_id == member_id {
                visible.message.author_name = new_name.to_owned();
            }
        }
    }
    if let Some(chat) = &mut server.chat.direct.open {
        for visible in chat.messages.values_mut() {
            if visible.message.author_id == member_id {
                visible.message.author_name = new_name.to_owned();
            }
        }
    }
    for conversation in &mut server.chat.direct.conversations {
        if let Some(message) = &mut conversation.last_message
            && message.author_id == member_id
        {
            message.author_name = new_name.to_owned();
        }
    }
    if let Some(rooms) = &mut server.chat.voice_presence {
        for participants in rooms.values_mut() {
            for participant in participants {
                if participant.member_id == member_id {
                    participant.display_name = new_name.to_owned();
                }
            }
        }
    }
}

fn channel_marker_badge(
    palette: Palette,
    channel_id: &str,
    marker: ChannelMarker,
) -> gpui::AnyElement {
    match marker {
        ChannelMarker::Mention => div()
            .id(format!("channel-mention-{channel_id}"))
            .min_w(px(18.0))
            .px_1()
            .rounded(px(5.0))
            .bg(col(mix(palette.surface, palette.accent, 0.28)))
            .flex()
            .justify_center()
            .text_xs()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(col(palette.text))
            .child("@")
            .into_any_element(),
        ChannelMarker::Unread => div()
            .id(format!("channel-unread-{channel_id}"))
            .min_w(px(16.0))
            .flex()
            .justify_center()
            .text_sm()
            .font_weight(gpui::FontWeight::BOLD)
            .text_color(col(palette.accent_text()))
            .child("•")
            .into_any_element(),
    }
}

fn reply_quote_text(reply: &ReplyPreview) -> String {
    format!("↪ {}: {}", reply.author_name, reply.excerpt)
}

fn message_body_visible(body: &str, has_attachments: bool) -> bool {
    !body.trim().is_empty() || !has_attachments
}

impl InlineVideo {
    fn new(temp: media::TempVideoFile, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, app| {
            if let Some(frame) = this.frame.take() {
                app.drop_image(frame, None);
            }
        })
        .detach();
        let mut player = Self {
            temp: Arc::new(temp),
            frame: None,
            playing: None,
            paused: false,
            position: 0.0,
            duration: None,
            volume: 1.0,
            error: None,
            task: Task::ready(()),
        };
        player.start(cx);
        player
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.paused = false;
        self.position = 0.0;
        self.duration = None;
        match video::play(self.temp.clone(), self.volume) {
            Ok(video::Playback {
                commands,
                mut updates,
            }) => {
                self.playing = Some(commands);
                self.task = cx.spawn(async move |this, cx| {
                    while updates.changed().await.is_ok() {
                        let update = updates.borrow_and_update().clone();
                        let done = update.finished.is_some();
                        if this
                            .update(cx, |player, cx| {
                                if let Some(frame) = update.frame
                                    && player.frame.as_ref().is_none_or(|old| old.id != frame.id)
                                {
                                    if let Some(old) = player.frame.replace(frame) {
                                        cx.drop_image(old, None);
                                    }
                                }
                                player.position = update.position;
                                player.duration = update.duration;
                                player.volume = update.volume;
                                if let Some(result) = update.finished {
                                    player.playing = None;
                                    if result.is_ok() {
                                        player.position =
                                            player.duration.unwrap_or(player.position);
                                    }
                                    player.error = result.err();
                                }
                                cx.notify();
                            })
                            .is_err()
                            || done
                        {
                            break;
                        }
                    }
                });
            }
            Err(error) => self.error = Some(error),
        }
        cx.notify();
    }

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if let Some(commands) = &self.playing {
            if commands.send(video::Command::Pause(!self.paused)).is_ok() {
                self.paused = !self.paused;
                cx.notify();
            }
        } else {
            self.start(cx);
        }
    }

    fn seek(&mut self, fraction: f32, _cx: &mut Context<Self>) {
        if let (Some(commands), Some(duration)) = (&self.playing, self.duration) {
            let _ = commands.send(video::Command::Seek(f64::from(fraction) * duration));
        }
    }

    fn set_volume(&mut self, fraction: f32, cx: &mut Context<Self>) {
        if let Some(commands) = &self.playing {
            let _ = commands.send(video::Command::Volume(fraction));
        } else {
            self.volume = fraction;
            cx.notify();
        }
    }
}

impl Render for InlineVideo {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = if self.error.is_some() {
            "Retry"
        } else if self.playing.is_none() {
            "Replay"
        } else if self.paused {
            "Resume"
        } else {
            "Pause"
        };
        // Keep controls legible regardless of the server's theme or the video frame.
        let palette = Palette::DEFAULT;
        let progress = self
            .duration
            .map_or(0.0, |duration| (self.position / duration) as f32);
        let seek = self.playing.is_some() && self.duration.is_some() && self.frame.is_some();
        let timeline = media_slider(
            palette,
            "video-seek".into(),
            progress,
            true,
            seek.then_some(Self::seek),
            cx,
        );
        let volume = media_slider(
            palette,
            "video-volume".into(),
            self.volume,
            false,
            Some(Self::set_volume),
            cx,
        );
        div()
            .id("inline-mp4-player")
            .debug_selector(|| "inline-mp4-player".into())
            .w_full()
            .max_w(px(384.0))
            .flex()
            .flex_col()
            .gap_2()
            .items_start()
            .child(
                div()
                    .w_full()
                    .rounded_md()
                    .bg(col(palette.background))
                    .px_2()
                    .py_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .id("inline-video-toggle")
                                    .debug_selector(|| "inline-video-toggle".into())
                                    .cursor_pointer()
                                    .rounded_md()
                                    .border_1()
                                    .border_color(col(palette.muted()))
                                    .bg(col(palette.surface))
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .text_color(col(palette.text))
                                    .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
                                    .child(label),
                            )
                            .child(media_volume_row(palette, self.volume, volume)),
                    )
                    .child(media_time_row(
                        palette,
                        (self.position * 1000.0) as u64,
                        self.duration.map(|seconds| (seconds * 1000.0) as u64),
                        timeline,
                    ))
                    .when_some(self.error.clone(), |this, error| {
                        this.child(
                            div()
                                .text_xs()
                                .text_color(col((219, 105, 105)))
                                .child(error),
                        )
                    }),
            )
            .child(
                div()
                    .w_full()
                    .aspect_ratio(video::WIDTH as f32 / video::HEIGHT as f32)
                    .bg(col((0, 0, 0)))
                    .rounded_md()
                    .overflow_hidden()
                    .when_some(self.frame.clone(), |this, frame| {
                        this.debug_selector(|| "inline-video-frame".into()).child(
                            img(gpui::ImageSource::Render(frame))
                                .size_full()
                                .object_fit(ObjectFit::Contain),
                        )
                    }),
            )
    }
}

fn attachment_card(
    palette: Palette,
    _index: usize,
    message_id: i64,
    position: usize,
    origin: &Origin,
    row: AttachmentRow,
    cx: &mut Context<ShellState>,
) -> gpui::AnyElement {
    let attachment = row.attachment.clone();
    let size = media::format_size(attachment.size_bytes);
    let suffix = format!("{message_id}-{}", attachment.id);
    match attachment.kind {
        AttachmentKind::Image => {
            if let Some(image) = row.image {
                let image_id = format!("attachment-image-{position}-{suffix}");
                let image_debug = image_id.clone();
                let open_origin = origin.clone();
                let open_attachment = attachment.clone();
                let mut card = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .id(image_id)
                            .debug_selector(move || image_debug.clone())
                            .cursor_pointer()
                            .rounded(px(10.0))
                            .overflow_hidden()
                            .on_click(cx.listener(move |this, _event, _window, cx| {
                                this.open_image_modal(
                                    open_origin.clone(),
                                    open_attachment.clone(),
                                    cx,
                                );
                            }))
                            .child(
                                img(image)
                                    .max_w(px(360.0))
                                    .max_h(px(240.0))
                                    .rounded(px(10.0))
                                    .border_1()
                                    .border_color(col(palette.hairline()))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        div().flex().flex_row().items_center().gap_2().child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child(format!("{} · {}", attachment.name, size)),
                        ),
                    );
                if let Some(error) = download_error_element(
                    palette,
                    format!("image-download-error-{position}-{suffix}"),
                    row.download_error,
                ) {
                    card = card.child(error);
                }
                return card.into_any_element();
            }
            let label = if row.image_failed {
                format!("{} · {} · image unavailable", attachment.name, size)
            } else {
                format!("{} · {} · loading image…", attachment.name, size)
            };
            let mut placeholder = div()
                .id(format!("attachment-placeholder-{position}-{suffix}"))
                .rounded(px(10.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.surface))
                .px_3()
                .py_2()
                .child(
                    div().flex().flex_row().items_center().gap_2().child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child(label),
                    ),
                );
            if let Some(error) = download_error_element(
                palette,
                format!("image-download-error-{position}-{suffix}"),
                row.download_error,
            ) {
                placeholder = placeholder.child(error);
            }
            placeholder.into_any_element()
        }
        AttachmentKind::Audio => {
            let button_label = if row.audio_busy {
                "Loading…"
            } else if row.audio_playing && !row.audio_paused {
                "Pause"
            } else if row.audio_playing && row.audio_paused {
                "Resume"
            } else {
                "Play"
            };
            let click_origin = origin.clone();
            let click_attachment = attachment.clone();
            let mut card = div()
                .id(format!("audio-card-{position}-{suffix}"))
                .flex()
                .flex_col()
                .gap_2()
                .rounded(px(10.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.surface))
                .px_3()
                .py_2()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(col(palette.text))
                                .child(format!("Audio · {} · {}", attachment.name, size)),
                        )
                        .child(
                            ui::button(
                                palette,
                                format!("audio-toggle-{position}-{suffix}"),
                                button_label,
                                ui::ButtonKind::Secondary,
                            )
                            .when(row.audio_busy, |this| ui::disabled(this, palette))
                            .on_click(cx.listener(
                                move |this, _ev, _w, cx| {
                                    this.toggle_attachment_audio(
                                        click_origin.clone(),
                                        click_attachment.clone(),
                                        cx,
                                    );
                                },
                            )),
                        ),
                );
            let duration = row.audio_duration_ms.filter(|ms| *ms > 0);
            let position = row.audio_position_ms.unwrap_or(0);
            let progress = duration.map_or(0.0, |duration| {
                position.min(duration) as f32 / duration as f32
            });
            let seek = duration.map(|_| {
                let origin = origin.clone();
                let id = attachment.id.clone();
                move |this: &mut ShellState, fraction, cx: &mut Context<ShellState>| {
                    this.seek_attachment_audio(&origin, &id, fraction, cx);
                }
            });
            let volume = row.audio_volume;
            let volume_origin = origin.clone();
            let volume_id = attachment.id;
            card = card
                .child(media_time_row(
                    palette,
                    position,
                    duration,
                    media_slider(
                        palette,
                        format!("audio-seek-{suffix}"),
                        progress,
                        true,
                        seek,
                        cx,
                    ),
                ))
                .child(media_volume_row(
                    palette,
                    volume,
                    media_slider(
                        palette,
                        format!("audio-volume-{suffix}"),
                        volume,
                        false,
                        Some(
                            move |this: &mut ShellState, fraction, cx: &mut Context<ShellState>| {
                                this.set_attachment_audio_volume(
                                    &volume_origin,
                                    &volume_id,
                                    fraction,
                                    cx,
                                );
                            },
                        ),
                        cx,
                    ),
                ));
            if let Some(error) = row.error {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(col(palette.danger()))
                        .child(error),
                );
            }
            card.into_any_element()
        }
        AttachmentKind::Video => {
            let inline = attachment.media_type == "video/mp4";
            let button_label = if row.video_busy {
                "Loading…"
            } else if row.video_ready {
                "Play again"
            } else {
                "Play"
            };
            let click_origin = origin.clone();
            let click_attachment = attachment.clone();
            let mut card = div()
                .id(format!("video-card-{position}-{suffix}"))
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .when(inline, |this| this.flex_col().items_start())
                .gap_2()
                .rounded(px(10.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.surface))
                .px_3()
                .py_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(col(palette.text))
                        .child(format!("Video · {} · {}", attachment.name, size)),
                )
                .when(row.inline_video.is_none(), |this| {
                    this.child(
                        ui::button(
                            palette,
                            format!("video-play-{position}-{suffix}"),
                            button_label,
                            ui::ButtonKind::Secondary,
                        )
                        .when(row.video_busy, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.play_attachment_video(
                                click_origin.clone(),
                                click_attachment.clone(),
                                cx,
                            );
                        })),
                    )
                })
                .when_some(row.inline_video, |this, player| this.child(player));
            if let Some(error) = row.error {
                card = card.child(
                    div()
                        .text_xs()
                        .text_color(col(palette.danger()))
                        .child(error),
                );
            }
            if let Some(error) = download_error_element(
                palette,
                format!("video-download-error-{position}-{suffix}"),
                row.download_error,
            ) {
                card = card.child(error);
            }
            card.into_any_element()
        }
        AttachmentKind::File => {
            let card_id = format!("file-card-{position}-{suffix}");
            let card_debug = card_id.clone();
            let mut card = div()
                .id(card_id)
                .debug_selector(move || card_debug.clone())
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .rounded(px(10.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.surface))
                .px_3()
                .py_2()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(col(palette.text))
                                .child(format!("ZIP · {} · {}", attachment.name, size)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child("ZIP archive"),
                        ),
                );
            if let Some(error) = download_error_element(
                palette,
                format!("file-download-error-{position}-{suffix}"),
                row.download_error,
            ) {
                card = card.child(error);
            }
            card.into_any_element()
        }
    }
}

fn typing_status(peers: &HashMap<String, TypingPeer>) -> Option<String> {
    let now = Instant::now();
    let mut names: Vec<&str> = peers
        .values()
        .filter(|peer| peer.expires_at > now)
        .map(|peer| peer.display_name.as_str())
        .collect();
    names.sort_unstable();
    names.dedup();
    match names.as_slice() {
        [] => None,
        [name] => Some(format!("{name} is typing…")),
        _ => Some("Several people are typing…".to_owned()),
    }
}

fn attachment_extras(
    palette: Palette,
    staged: &[StagedAttachment],
    error: Option<&str>,
    picking: bool,
    drop_hovered: bool,
    cx: &mut Context<ShellState>,
) -> Vec<gpui::AnyElement> {
    let mut extras = Vec::new();
    if !staged.is_empty() {
        let mut chips = div()
            .id("staged-attachments")
            .debug_selector(|| "staged-attachments".into())
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_2();
        for attachment in staged {
            let remove_id = attachment.id.clone();
            chips = chips.child(
                div()
                    .id(format!("staged-attachment-{}", attachment.id))
                    .aria_label(format!(
                        "{} · {} · Queued",
                        attachment.name,
                        media::format_size(attachment.bytes.len() as u64)
                    ))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .min_w_0()
                    .max_w(px(260.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.surface))
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(col(palette.text))
                    .child(div().flex_1().min_w_0().truncate().child(format!(
                        "{} · {} · Queued",
                        attachment.name,
                        media::format_size(attachment.bytes.len() as u64)
                    )))
                    .child(
                        div()
                            .id(format!("attachment-remove-{}", attachment.id))
                            .debug_selector({
                                let id = attachment.id.clone();
                                move || format!("attachment-remove-{id}")
                            })
                            .role(gpui::Role::Button)
                            .aria_label(format!("Remove {}", attachment.name))
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .rounded(px(4.0))
                            .px_1()
                            .text_color(col(palette.muted()))
                            .focus_ring(palette)
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.remove_staged_attachment(&remove_id);
                                cx.notify();
                            }))
                            .child("×"),
                    ),
            );
        }
        extras.push(chips.into_any_element());
    }
    if let Some(error) = error {
        extras.push(
            div()
                .id("attachment-error")
                .text_xs()
                .text_color(col(palette.danger()))
                .child(error.to_owned())
                .into_any_element(),
        );
    }
    if picking {
        extras.push(
            div()
                .text_xs()
                .text_color(col(palette.muted()))
                .child("Choosing files…")
                .into_any_element(),
        );
    }
    if drop_hovered {
        extras.push(
            div()
                .id("attachment-drop-target")
                .debug_selector(|| "attachment-drop-target".into())
                .aria_label("Drop files to attach")
                .rounded(px(8.0))
                .border_1()
                .border_color(col(palette.accent))
                .bg(col(palette.selection_fill()))
                .px_3()
                .py_2()
                .text_xs()
                .text_color(col(palette.text))
                .child("Drop files to attach")
                .into_any_element(),
        );
    }
    extras
}

fn composer_extras(
    palette: Palette,
    index: usize,
    pending_reply: Option<PendingReply>,
    mentions: &[MentionChip],
    mention_picker_open: bool,
    mention_members: &[MentionChip],
    can_mention: bool,
    emote_picker_open: bool,
    emote_search: Entity<TextInput>,
    emotes: &[Emote],
    thumbnails: &HashMap<String, Arc<Image>>,
    cx: &mut Context<ShellState>,
) -> Vec<gpui::AnyElement> {
    let mut extras = Vec::new();
    if let Some(reply) = pending_reply {
        extras.push(
            div()
                .id("reply-preview")
                .debug_selector(|| "reply-preview".into())
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .rounded(px(8.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.surface))
                .px_3()
                .py_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(col(palette.secondary_text()))
                        .child(format!(
                            "↪ Replying to {}: {}",
                            reply.author_name, reply.excerpt
                        )),
                )
                .child(
                    div()
                        .id("reply-cancel")
                        .debug_selector(|| "reply-cancel".into())
                        .role(gpui::Role::Button)
                        .aria_label("Cancel reply")
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(col(palette.hairline()))
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(col(palette.secondary_text()))
                        .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)))
                        .focus_ring(palette)
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.cancel_reply();
                            cx.notify();
                        }))
                        .child("Cancel"),
                )
                .into_any_element(),
        );
    }
    if !mentions.is_empty() {
        let mut chips = div()
            .id("mention-chips")
            .flex()
            .flex_row()
            .flex_wrap()
            .gap_1();
        for chip in mentions {
            let remove_id = chip.id.clone();
            chips = chips.child(
                div()
                    .id(format!("mention-chip-{}", chip.id))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.surface))
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(col(palette.text))
                    .child(format!("@{}", chip.display_name))
                    .child(
                        div()
                            .id(format!("mention-remove-{}", chip.id))
                            .debug_selector({
                                let id = chip.id.clone();
                                move || format!("mention-remove-{id}")
                            })
                            .role(gpui::Role::Button)
                            .aria_label(format!("Remove mention {}", chip.display_name))
                            .focusable()
                            .tab_stop(true)
                            .cursor_pointer()
                            .rounded(px(4.0))
                            .px_1()
                            .text_color(col(palette.muted()))
                            .focus_ring(palette)
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.remove_mention(&remove_id);
                                cx.notify();
                            }))
                            .child("×"),
                    ),
            );
        }
        extras.push(chips.into_any_element());
    }
    if can_mention && mention_picker_open {
        let mut picker = div()
            .id("mention-picker")
            .debug_selector(|| "mention-picker".into())
            .aria_label("Mention suggestions")
            .flex()
            .flex_col()
            .max_h(px(160.0))
            .overflow_y_scroll()
            .rounded(px(8.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.surface))
            .p_1()
            .text_sm()
            .text_color(col(palette.text));
        if mention_members.is_empty() {
            picker = picker.child(
                div()
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(col(palette.muted()))
                    .child("No other members."),
            );
        } else {
            for member in mention_members {
                let member_id = member.id.clone();
                let debug_id = member.id.clone();
                let key_member_id = member.id.clone();
                picker = picker.child(
                    div()
                        .id(format!("mention-option-{}", member.id))
                        .debug_selector(move || format!("mention-option-{debug_id}"))
                        .aria_label(format!("Mention @{}", member.display_name))
                        .role(gpui::Role::Button)
                        .focusable()
                        .tab_stop(true)
                        .cursor_pointer()
                        .rounded(px(6.0))
                        .px_2()
                        .py_1()
                        .text_sm()
                        .text_color(col(palette.secondary_text()))
                        .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)))
                        .focus_ring(palette)
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.add_mention(index, member_id.clone(), cx);
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _window, cx| {
                            let key = event.keystroke.key.as_str();
                            let modifiers = &event.keystroke.modifiers;
                            if (key == "enter" || key == "space")
                                && !modifiers.control
                                && !modifiers.platform
                                && !modifiers.alt
                                && !modifiers.shift
                            {
                                this.add_mention(index, key_member_id.clone(), cx);
                                cx.stop_propagation();
                            }
                        }))
                        .child(format!("@{}", member.display_name)),
                );
            }
        }
        extras.push(picker.into_any_element());
    }
    if emote_picker_open {
        let query = emote_search.read(cx).value().to_owned();
        extras.push(emote_picker_element(
            palette,
            index,
            emote_search,
            query,
            emotes,
            thumbnails,
            cx,
        ));
    }
    extras
}

impl ShellState {
    fn render_conversation_menu(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.conversation_menu.clone()?;
        let unread = self.conversation_menu_is_unread(&menu);
        let enabled = self.conversation_menu_can_toggle(&menu);
        let label = if !enabled {
            "Mark read/unread unavailable"
        } else if unread {
            "Mark as read"
        } else {
            "Mark as unread"
        };
        let id = if !enabled {
            "conversation-mark-disabled"
        } else if unread {
            "conversation-mark-read"
        } else {
            "conversation-mark-unread"
        };
        let mark_read = unread;
        let card = div()
            .id("conversation-menu")
            .debug_selector(|| "conversation-menu".into())
            .role(gpui::Role::MenuListPopup)
            .aria_label("Conversation actions")
            .rounded(px(10.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .p_1()
            .shadow_lg()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }),
            )
            .child(
                ui::button(palette, id, label, ui::ButtonKind::Secondary)
                    .track_focus(&self.conversation_mark_focus)
                    .when(!enabled, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.activate_conversation_menu(mark_read, cx);
                        this.focus_composer = true;
                        cx.notify();
                    })),
            );
        let backdrop = div()
            .id("conversation-menu-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.conversation_menu = None;
                    this.focus_composer = true;
                    cx.notify();
                }),
            );
        let anchored_menu = deferred(
            anchored()
                .position(menu.position)
                .offset(gpui::point(px(8.0), px(8.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(card),
        )
        .with_priority(21);
        Some(
            div()
                .child(deferred(backdrop).with_priority(20))
                .child(anchored_menu)
                .into_any_element(),
        )
    }
    fn render_server_menu(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let menu = self.server_menu.clone()?;
        let mut card = div()
            .id("server-menu")
            .debug_selector(|| "server-menu".into())
            .role(gpui::Role::MenuListPopup)
            .aria_label("Server actions")
            .flex()
            .flex_col()
            .gap_1()
            .w(px(248.0))
            .max_h(px(360.0))
            .overflow_y_scroll()
            .rounded(px(10.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .p_1()
            .shadow_lg()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }),
            );
        match &menu.target {
            ServerMenuTarget::Server(origin) => {
                let Some(server) = self.servers.iter().find(|server| &server.origin == origin)
                else {
                    self.server_menu = None;
                    return None;
                };
                let label = server_display_label(server);
                let origins = self.server_origins();
                let can_up = self.server_layout.can_move(&origins, origin, -1);
                let can_down = self.server_layout.can_move(&origins, origin, 1);
                let current_folder = self
                    .server_layout
                    .folder_for_origin(origin)
                    .map(str::to_owned);
                let folders: Vec<String> = self
                    .server_layout
                    .folders
                    .iter()
                    .map(|folder| folder.name.clone())
                    .collect();
                card = card.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(col(palette.secondary_text()))
                        .truncate()
                        .child(label),
                );
                for (id, text, enabled, delta) in [
                    ("server-menu-move-up", "Move up", can_up, -1isize),
                    ("server-menu-move-down", "Move down", can_down, 1isize),
                ] {
                    let origin = origin.clone();
                    let button = ui::button(palette, id, text, ui::ButtonKind::Secondary).w_full();
                    let button = if enabled {
                        button
                    } else {
                        ui::disabled(button, palette)
                    };
                    card = card.child(button.on_click(cx.listener(
                        move |this, _event, _window, cx| {
                            this.server_menu = None;
                            this.reorder_server(&origin, delta, cx);
                        },
                    )));
                }
                let create_origin = origin.clone();
                card = card.child(
                    ui::button(
                        palette,
                        "server-menu-new-folder",
                        "New folder with this server…",
                        ui::ButtonKind::Secondary,
                    )
                    .w_full()
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        this.open_folder_dialog(
                            FolderDialog::Create {
                                origin: create_origin.clone(),
                            },
                            window,
                            cx,
                        );
                    })),
                );
                if current_folder.is_some() {
                    let remove_origin = origin.clone();
                    card = card.child(
                        ui::button(
                            palette,
                            "server-menu-remove-folder",
                            "Remove from folder",
                            ui::ButtonKind::Secondary,
                        )
                        .w_full()
                        .on_click(cx.listener(
                            move |this, _event, _window, cx| {
                                this.server_menu = None;
                                this.remove_server_from_folder(&remove_origin, cx);
                            },
                        )),
                    );
                }
                for folder in folders {
                    if current_folder.as_deref() == Some(folder.as_str()) {
                        continue;
                    }
                    let move_origin = origin.clone();
                    let move_folder = folder.clone();
                    card = card.child(
                        ui::button(
                            palette,
                            format!("server-menu-folder-{folder}"),
                            format!("Move to folder “{folder}”"),
                            ui::ButtonKind::Secondary,
                        )
                        .w_full()
                        .on_click(cx.listener(
                            move |this, _event, _window, cx| {
                                this.server_menu = None;
                                this.move_server_to_folder(&move_origin, &move_folder, cx);
                            },
                        )),
                    );
                }
            }
            ServerMenuTarget::Folder(folder) => {
                let collapsed = self.server_layout.is_collapsed(folder);
                card = card.child(
                    div()
                        .px_2()
                        .py_1()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(col(palette.secondary_text()))
                        .truncate()
                        .child(folder.clone()),
                );
                let rename_folder = folder.clone();
                card = card.child(
                    ui::button(
                        palette,
                        "folder-menu-rename",
                        "Rename folder…",
                        ui::ButtonKind::Secondary,
                    )
                    .w_full()
                    .on_click(cx.listener(move |this, _event, window, cx| {
                        this.open_folder_dialog(
                            FolderDialog::Rename {
                                old: rename_folder.clone(),
                            },
                            window,
                            cx,
                        );
                    })),
                );
                let toggle_folder = folder.clone();
                card = card.child(
                    ui::button(
                        palette,
                        "folder-menu-toggle",
                        if collapsed {
                            "Expand folder"
                        } else {
                            "Collapse folder"
                        },
                        ui::ButtonKind::Secondary,
                    )
                    .w_full()
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.server_menu = None;
                        this.toggle_server_folder(&toggle_folder, cx);
                    })),
                );
                let delete_folder = folder.clone();
                card = card.child(
                    ui::button(
                        palette,
                        "folder-menu-delete",
                        "Delete folder",
                        ui::ButtonKind::Danger,
                    )
                    .w_full()
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.server_menu = None;
                        this.delete_server_folder(&delete_folder, cx);
                    })),
                );
            }
        }
        let backdrop = div()
            .id("server-menu-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.server_menu = None;
                    cx.notify();
                }),
            );
        let anchored_menu = deferred(
            anchored()
                .position(menu.position)
                .offset(gpui::point(px(8.0), px(8.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(card),
        )
        .with_priority(22);
        Some(
            div()
                .child(deferred(backdrop).with_priority(21))
                .child(anchored_menu)
                .into_any_element(),
        )
    }

    fn render_folder_dialog(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let dialog = self.folder_dialog.clone()?;
        let title = match &dialog {
            FolderDialog::Create { .. } => "New folder",
            FolderDialog::Rename { .. } => "Rename folder",
        };
        let mut card = div()
            .id("folder-dialog")
            .debug_selector(|| "folder-dialog".into())
            .flex()
            .flex_col()
            .gap_3()
            .w(px(360.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .p_4()
            .shadow_lg()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(self.folder_name_input.clone());
        if let Some(error) = &self.folder_error {
            card = card.child(
                div()
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        card = card.child(
            div()
                .flex()
                .flex_row()
                .justify_end()
                .gap_2()
                .child(
                    ui::button(
                        palette,
                        "folder-dialog-cancel",
                        "Cancel",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.close_folder_dialog(cx);
                    })),
                )
                .child(
                    ui::button(
                        palette,
                        "folder-dialog-save",
                        "Save",
                        ui::ButtonKind::Primary,
                    )
                    .on_click(cx.listener(|this, _event, _window, cx| {
                        this.submit_folder_dialog(cx);
                    })),
                ),
        );
        let backdrop = div()
            .id("folder-dialog-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(rgb(0x000000).opacity(0.35))
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, _window, cx| {
                    this.close_folder_dialog(cx);
                }),
            )
            .child(card);
        Some(deferred(backdrop).with_priority(32).into_any_element())
    }
}

fn titlebar_button(
    palette: Palette,
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
    close: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::Button)
        .aria_label(label)
        .flex()
        .items_center()
        .justify_center()
        .w(px(42.0))
        .h_full()
        .cursor_pointer()
        .text_sm()
        .text_color(col(palette.text))
        .hover(move |style| {
            if close {
                style
                    .bg(col(palette.danger()))
                    .text_color(col((255, 255, 255)))
            } else {
                style.bg(col(palette.hover()))
            }
        })
        .child(glyph)
}

fn render_window_titlebar(
    palette: Palette,
    window: &Window,
    cx: &mut Context<ShellState>,
) -> gpui::Stateful<Div> {
    let controls = window.window_controls();
    let maximized = window.is_maximized();
    let mut drag = div()
        .id("window-titlebar-drag")
        .debug_selector(|| "window-titlebar-drag".into())
        .flex()
        .flex_1()
        .h_full()
        .min_w_0()
        .items_center()
        .gap_2()
        .pl_3()
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(col(palette.secondary_text()))
                .child("Voice"),
        );
    #[cfg(target_os = "windows")]
    {
        drag = drag.window_control_area(gpui::WindowControlArea::Drag);
    }
    #[cfg(not(target_os = "windows"))]
    {
        drag = drag
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, event: &MouseDownEvent, window, _| {
                    if event.click_count == 2 {
                        window.zoom_window();
                    } else {
                        window.start_window_move();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|_, event: &MouseDownEvent, window, _| {
                    window.show_window_menu(event.position);
                }),
            );
    }
    let mut buttons = div().flex().flex_row().h_full().flex_none();
    if controls.minimize {
        let button = titlebar_button(palette, "window-minimize", "Minimize", "–", false);
        #[cfg(target_os = "windows")]
        let button = button.window_control_area(gpui::WindowControlArea::Min);
        #[cfg(not(target_os = "windows"))]
        let button = button.on_click(cx.listener(|_, _, window, _| window.minimize_window()));
        buttons = buttons.child(button);
    }
    if controls.maximize {
        let glyph = if maximized { "❐" } else { "□" };
        let button = titlebar_button(palette, "window-maximize", "Maximize", glyph, false);
        #[cfg(target_os = "windows")]
        let button = button.window_control_area(gpui::WindowControlArea::Max);
        #[cfg(not(target_os = "windows"))]
        let button = button.on_click(cx.listener(|_, _, window, _| window.zoom_window()));
        buttons = buttons.child(button);
    }
    let button = titlebar_button(palette, "window-close", "Close", "×", true);
    #[cfg(target_os = "windows")]
    let button = button.window_control_area(gpui::WindowControlArea::Close);
    #[cfg(not(target_os = "windows"))]
    let button = button.on_click(cx.listener(|this, _, window, cx| {
        this.flush_drafts(cx);
        save_window_bounds(&this.profile_dir, window);
        window.remove_window();
    }));
    buttons = buttons.child(button);
    div()
        .id("window-titlebar")
        .debug_selector(|| "window-titlebar".into())
        .flex()
        .flex_row()
        .items_center()
        .h(px(32.0))
        .flex_none()
        .bg(col(palette.window_fill()))
        .border_b_1()
        .border_color(col(palette.hairline()))
        .text_color(col(palette.text))
        .child(drag)
        .child(buttons)
}

fn render_resize_handles(
    tiling: gpui::Tiling,
    cx: &mut Context<ShellState>,
) -> gpui::Stateful<Div> {
    let handle = |id: &'static str,
                  edge: gpui::ResizeEdge,
                  cursor: gpui::CursorStyle,
                  cx: &mut Context<ShellState>| {
        div()
            .id(id)
            .debug_selector(move || id.into())
            .absolute()
            .occlude()
            .cursor(cursor)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |_, _event: &MouseDownEvent, window, _| {
                    window.start_window_resize(edge);
                }),
            )
    };
    let mut handles = div()
        .id("window-resize-handles")
        .debug_selector(|| "window-resize-handles".into())
        .absolute()
        .top_0()
        .left_0()
        .size_full();
    if !tiling.top {
        handles = handles.child(
            handle(
                "window-resize-top",
                gpui::ResizeEdge::Top,
                gpui::CursorStyle::ResizeUp,
                cx,
            )
            .top_0()
            .left(px(8.0))
            .right(px(8.0))
            .h(px(5.0)),
        );
    }
    if !tiling.bottom {
        handles = handles.child(
            handle(
                "window-resize-bottom",
                gpui::ResizeEdge::Bottom,
                gpui::CursorStyle::ResizeDown,
                cx,
            )
            .bottom_0()
            .left(px(8.0))
            .right(px(8.0))
            .h(px(5.0)),
        );
    }
    if !tiling.left {
        handles = handles.child(
            handle(
                "window-resize-left",
                gpui::ResizeEdge::Left,
                gpui::CursorStyle::ResizeLeft,
                cx,
            )
            .left_0()
            .top(px(8.0))
            .bottom(px(8.0))
            .w(px(5.0)),
        );
    }
    if !tiling.right {
        handles = handles.child(
            handle(
                "window-resize-right",
                gpui::ResizeEdge::Right,
                gpui::CursorStyle::ResizeRight,
                cx,
            )
            .right_0()
            .top(px(8.0))
            .bottom(px(8.0))
            .w(px(5.0)),
        );
    }
    if !tiling.top && !tiling.left {
        handles = handles.child(
            handle(
                "window-resize-top-left",
                gpui::ResizeEdge::TopLeft,
                gpui::CursorStyle::ResizeUpLeftDownRight,
                cx,
            )
            .top_0()
            .left_0()
            .size(px(8.0)),
        );
    }
    if !tiling.top && !tiling.right {
        handles = handles.child(
            handle(
                "window-resize-top-right",
                gpui::ResizeEdge::TopRight,
                gpui::CursorStyle::ResizeUpRightDownLeft,
                cx,
            )
            .top_0()
            .right_0()
            .size(px(8.0)),
        );
    }
    if !tiling.bottom && !tiling.left {
        handles = handles.child(
            handle(
                "window-resize-bottom-left",
                gpui::ResizeEdge::BottomLeft,
                gpui::CursorStyle::ResizeUpRightDownLeft,
                cx,
            )
            .bottom_0()
            .left_0()
            .size(px(8.0)),
        );
    }
    if !tiling.bottom && !tiling.right {
        handles = handles.child(
            handle(
                "window-resize-bottom-right",
                gpui::ResizeEdge::BottomRight,
                gpui::CursorStyle::ResizeUpLeftDownRight,
                cx,
            )
            .bottom_0()
            .right_0()
            .size(px(8.0)),
        );
    }
    handles
}

impl Render for ShellState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_conversation_menu {
            self.focus_conversation_menu = false;
            if self.conversation_menu.is_some() {
                window.focus(&self.conversation_mark_focus, cx);
            }
        }
        if let Some(kind) = self.focus_call_device_button.take() {
            let handle = match kind {
                CallDeviceKind::Input => &self.voice_input_device_focus,
                CallDeviceKind::Output => &self.voice_output_device_focus,
            };
            window.focus(handle, cx);
        }
        let window_active = window.is_window_active();
        if !window_active && let Some(command) = self.voice.cancel_push_to_talk() {
            let _ = self.commands.send(command);
        }
        self.app_active = window_active;
        let badge = self.notification_badge_state();
        if self.last_badge_state.as_ref() != Some(&badge) {
            apply_badge_state(window, &badge);
            self.last_badge_state = Some(badge);
        }
        if self.focus_settings {
            self.focus_settings = false;
            if self.show_settings {
                window.focus(&self.settings_focus, cx);
            }
        }
        if self.image_modal_focused {
            self.image_modal_focused = false;
            window.focus(&self.image_modal_focus, cx);
        }
        if self.focus_message_row {
            self.focus_message_row = false;
            window.focus(&self.message_focus, cx);
        }
        if self.focus_message_menu {
            self.focus_message_menu = false;
            if self.message_menu.is_some() {
                window.focus(&self.message_menu_focus, cx);
            }
        }
        if self.focus_emote_search {
            self.focus_emote_search = false;
            if self.emote_picker_open {
                window.focus(&self.emote_search.read(cx).focus_handle(cx), cx);
            }
        }
        self.quick_switcher.focus_if_requested(window, cx);
        if self.focus_composer {
            self.focus_composer = false;
            let archived = self
                .selected
                .and_then(|index| self.servers.get(index))
                .map(|server| {
                    server.chat.direct.open.is_none() && server.selected_channel_archived()
                })
                .unwrap_or(true);
            if !archived && !self.screen_viewing() {
                window.focus(&self.composer_input().read(cx).focus_handle(cx), cx);
            }
        }
        if !self.screen_viewing()
            && let Some(field) = self.focus_join.take()
        {
            window.focus(&self.join_focus_handle(field, cx), cx);
            if let Some(index) = self
                .join_mode
                .fields()
                .iter()
                .position(|&item| item == field)
            {
                self.join_scroll.scroll_to_item(index + 2);
            }
        }
        if let Some(field) = self.focus_upgrade.take() {
            let entity = match field {
                UpgradeField::Username => &self.upgrade_username,
                UpgradeField::Password => &self.upgrade_password,
            };
            window.focus(&entity.read(cx).focus_handle(cx), cx);
        }
        if self.focus_display_name {
            self.focus_display_name = false;
            window.focus(&self.display_name_input.read(cx).focus_handle(cx), cx);
        }
        if self.focus_admin_channel_rename {
            self.focus_admin_channel_rename = false;
            if self.admin_channel_renaming.is_some() {
                window.focus(
                    &self.admin_channel_rename_input.read(cx).focus_handle(cx),
                    cx,
                );
            }
        }
        self.sync_screen_focus(window, cx);
        self.ensure_thumbnails();
        self.ensure_attachment_images();
        self.apply_window_appearance(cx);
        let follow_system =
            self.default_theme == DefaultTheme::System && self.active_server_palette().is_none();
        if self.system_appearance_observer.is_none() {
            if follow_system {
                self.sync_system_appearance(cx.window_appearance());
            }
            let observer = cx.observe_window_appearance(window, |this, _window, cx| {
                if this.default_theme == DefaultTheme::System
                    && this.active_server_palette().is_none()
                    && this.sync_system_appearance(cx.window_appearance())
                {
                    let palette = this.palette();
                    this.sync_form_palette(palette, cx);
                    if this.show_settings {
                        this.sync_theme_form(cx);
                    }
                    cx.notify();
                }
            });
            self.system_appearance_observer = Some(observer);
        } else if follow_system && self.sync_system_appearance(cx.window_appearance()) {
            let palette = self.palette();
            self.sync_form_palette(palette, cx);
            if self.show_settings {
                self.sync_theme_form(cx);
            }
        }
        let palette = self.palette();
        self.sync_form_palette(palette, cx);
        let width = window.bounds().size.width;
        let wide = width >= px(760.0);
        let tile_size = if wide { 40.0 } else { 32.0 };
        self.server_tile_focus
            .resize_with(self.servers.len(), || cx.focus_handle().tab_stop(true));
        let rail_scroll = usize::from(wide);

        let rail_button = |id: &'static str, label: &'static str, active: bool| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .aria_label(label)
                .aria_selected(active)
                .tooltip(ui::tooltip(label, palette))
                .role(gpui::Role::Button)
                .focusable()
                .tab_stop(true)
                .size(px(tile_size))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(9.0))
                .border_1()
                .border_color(if active {
                    col(palette.accent)
                } else {
                    gpui::transparent_black()
                })
                .bg(col(if active {
                    palette.selection_fill()
                } else {
                    palette.raised()
                }))
                .text_color(col(if active {
                    palette.text
                } else {
                    palette.secondary_text()
                }))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(move |style| {
                    if active {
                        style.border_color(col(palette.text))
                    } else {
                        style.bg(col(palette.hover()))
                    }
                })
                .focus_ring(palette)
        };
        let tile = |state: &Self, index: usize, cx: &mut Context<Self>| {
            let server = &state.servers[index];
            let selected = state.selected == Some(index) && !state.dm_view;
            let icon = server
                .server_icon
                .as_deref()
                .and_then(|url| state.thumbnails.get(url))
                .cloned();
            let menu_origin = server.origin.clone();
            ui::focus_ring(
                div()
                    .id(format!("gpui-tile-{index}"))
                    .debug_selector({
                        let id = index;
                        move || format!("gpui-tile-{id}")
                    })
                    .role(gpui::Role::Button)
                    .aria_label(format!("{} server", server_display_label(server)))
                    .aria_selected(selected)
                    .tooltip(ui::tooltip(server_display_label(server), palette))
                    .track_focus(&state.server_tile_focus[index])
                    .size(px(tile_size))
                    .flex_none()
                    .rounded(px(9.0))
                    .border_1()
                    .bg(col(palette.raised()))
                    .when(selected, |this| {
                        this.bg(col(palette.selection_fill()))
                            .border_color(col(palette.accent))
                            .hover(|style| style.border_color(col(palette.text)))
                    })
                    .when(!selected, |this| {
                        this.border_color(gpui::transparent_black())
                            .hover(|style| style.bg(col(palette.hover())))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_color(col(if selected {
                        palette.text
                    } else {
                        palette.secondary_text()
                    }))
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            this.server_menu = Some(ServerMenu {
                                target: ServerMenuTarget::Server(menu_origin.clone()),
                                position: event.position,
                            });
                            cx.notify();
                        }),
                    )
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.open_server(index, cx);
                    }))
                    .child(if let Some(icon) = icon {
                        img(icon)
                            .size(px(tile_size - 6.0))
                            .rounded(px(7.0))
                            .object_fit(ObjectFit::Cover)
                            .into_any_element()
                    } else {
                        server.tile_label().into_any_element()
                    }),
                palette,
            )
        };
        let folder_header = |state: &Self, folder: &str, compact: bool, cx: &mut Context<Self>| {
            let collapsed = state.server_layout.is_collapsed(folder);
            let menu_folder = folder.to_owned();
            let toggle_folder = folder.to_owned();
            let label = format!("Folder {folder}");
            ui::focus_ring(
                div()
                    .id(format!("server-folder-{folder}"))
                    .debug_selector({
                        let name = folder.to_owned();
                        move || format!("server-folder-{name}")
                    })
                    .role(gpui::Role::Button)
                    .aria_label(label.clone())
                    .aria_selected(!collapsed)
                    .tooltip(ui::tooltip(label, palette))
                    .flex_none()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .h(px(24.0))
                    .max_w(if compact { px(96.0) } else { px(52.0) })
                    .px_1()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.surface))
                    .text_color(col(palette.secondary_text()))
                    .text_xs()
                    .cursor_pointer()
                    .hover(|style| style.bg(col(palette.hover())))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.toggle_server_folder(&toggle_folder, cx);
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                            this.server_menu = Some(ServerMenu {
                                target: ServerMenuTarget::Folder(menu_folder.clone()),
                                position: event.position,
                            });
                            cx.notify();
                        }),
                    )
                    .child(if collapsed { "▸" } else { "▾" })
                    .child(div().min_w_0().truncate().child(folder.to_owned())),
                palette,
            )
        };
        let origins = self.server_origins();
        let groups = self.server_layout.groups(&origins);
        let index_by_origin: HashMap<Origin, usize> = self
            .servers
            .iter()
            .enumerate()
            .map(|(index, server)| (server.origin.clone(), index))
            .collect();
        let render_wide_group =
            |state: &Self, group: &server_layout::ServerRailGroup, cx: &mut Context<Self>| {
                if let Some(folder) = &group.folder {
                    let collapsed = state.server_layout.is_collapsed(folder);
                    let mut column = div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_1()
                        .w_full()
                        .child(folder_header(state, folder, false, cx));
                    if !collapsed {
                        for origin in &group.origins {
                            if let Some(&index) = index_by_origin.get(origin) {
                                column = column.child(tile(state, index, cx));
                            }
                        }
                    }
                    column.into_any_element()
                } else {
                    let origin = &group.origins[0];
                    match index_by_origin.get(origin) {
                        Some(&index) => tile(state, index, cx).into_any_element(),
                        None => div().into_any_element(),
                    }
                }
            };
        let render_narrow_group =
            |state: &Self, group: &server_layout::ServerRailGroup, cx: &mut Context<Self>| {
                if let Some(folder) = &group.folder {
                    let collapsed = state.server_layout.is_collapsed(folder);
                    let mut row = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .flex_none()
                        .child(folder_header(state, folder, true, cx));
                    if !collapsed {
                        for origin in &group.origins {
                            if let Some(&index) = index_by_origin.get(origin) {
                                row = row.child(tile(state, index, cx));
                            }
                        }
                    }
                    row.into_any_element()
                } else {
                    let origin = &group.origins[0];
                    match index_by_origin.get(origin) {
                        Some(&index) => tile(state, index, cx).into_any_element(),
                        None => div().into_any_element(),
                    }
                }
            };

        let normal = !self.worker_stopped && self.profile_error.is_none();
        let pane = if let Some(viewer) = self.render_camera_viewer(palette, cx) {
            viewer
        } else if let Some(viewer) = self.render_screen_viewer(palette, window, cx) {
            viewer
        } else if normal && self.show_join {
            self.render_join_pane(cx).into_any_element()
        } else {
            let mut column = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .bg(col(palette.canvas()))
                .text_color(col(palette.text));
            if self.worker_stopped {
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
                                .child("Voice stopped working"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("Close and reopen the app."),
                        ),
                );
            } else if let Some(error) = self.profile_error.as_ref() {
                column = column.child(
                    div()
                        .p_6()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_2()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("Could not open this profile"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(col(palette.danger()))
                                .child(error.message()),
                        )
                        .child(
                            ui::button(
                                palette,
                                "profile-retry",
                                "Retry",
                                ui::ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(
                                |this, _ev, _w, cx| {
                                    this.profile_error = None;
                                    this.loaded = false;
                                    let _ = this.commands.send(Command::OpenProfile);
                                    cx.notify();
                                },
                            )),
                        ),
                );
            } else if !self.loaded {
                column = column.child(
                    div()
                        .p_6()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Loading memberships…"),
                );
            } else if let Some(index) = self.selected {
                let compatibility_action = self
                    .compatibility_actions
                    .get(&self.servers[index].origin)
                    .copied();
                let server_update_docs = update::server_update_docs_url(
                    self.release_config.as_ref(),
                    self.release_manifest.as_ref(),
                );
                let client_update_docs = update::client_update_docs_url(
                    self.release_config.as_ref(),
                    self.release_manifest.as_ref(),
                );
                let unlocking = self.unlocking.as_ref() == Some(&self.servers[index].origin);
                let unlock_failed =
                    self.unlock_failed.as_ref() == Some(&self.servers[index].origin);
                let remember_me = self.remember_me;
                let server = &self.servers[index];
                let origin = server.origin.clone();
                let address = origin.as_str().trim_end_matches('/').to_owned();
                if let Some(cleared) = server.removed {
                    let join_idx = index;
                    let mut block = div()
                        .p_6()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child(address),
                        )
                        .child(
                            div()
                                .text_lg()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(col(palette.text))
                                .child("Membership removed"),
                        )
                        .child(
                            div()
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(col(palette.hairline()))
                                .bg(col(palette.surface))
                                .px_3()
                                .py_2()
                                .text_sm()
                                .text_color(col(palette.danger()))
                                .child(ApiError::MembershipLost.message()),
                        );
                    if !cleared {
                        block = block.child(
                            div()
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(col(palette.hairline()))
                                .bg(col(palette.surface))
                                .px_3()
                                .py_2()
                                .text_sm()
                                .text_color(col(palette.danger()))
                                .child("Could not remove the old membership from this profile. Check its permissions."),
                        );
                    }
                    column = column.child(
                        block.child(
                            ui::button(
                                palette,
                                "join-with-invite",
                                "Join with an invite",
                                ui::ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(
                                move |this, _ev, _w, cx| {
                                    this.invite_for(join_idx, cx);
                                },
                            )),
                        ),
                    );
                } else if server.signed_out {
                    let signin_idx = index;
                    let unlock_origin = origin.clone();
                    let body = if unlock_failed {
                        "Could not unlock the saved sign-in. Sign in with your password."
                    } else if remember_me {
                        "Unlock your saved sign-in with Touch ID, or sign in with your password."
                    } else {
                        "No credential is stored for this server on this device. Sign in again to reconnect."
                    };
                    let mut actions = div().flex().flex_row().flex_none().gap_2();
                    if remember_me {
                        actions = actions.child(
                            ui::button(
                                palette,
                                "unlock-saved-sign-in",
                                if unlocking {
                                    "Waiting for Touch ID…"
                                } else {
                                    "Use saved sign-in"
                                },
                                ui::ButtonKind::Primary,
                            )
                            .on_click(cx.listener(
                                move |this, _ev, _w, cx| {
                                    if this.unlocking.is_some() {
                                        return;
                                    }
                                    this.unlocking = Some(unlock_origin.clone());
                                    this.unlock_failed = None;
                                    let _ =
                                        this.commands.send(Command::Unlock(unlock_origin.clone()));
                                    cx.notify();
                                },
                            )),
                        );
                    }
                    actions = actions.child(
                        ui::button(
                            palette,
                            "sign-in-again",
                            "Sign in",
                            ui::ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.unlock_failed = None;
                            this.signin_for(signin_idx, cx);
                        })),
                    );
                    column = column.child(
                        div()
                            .p_6()
                            .flex()
                            .flex_col()
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(col(palette.muted()))
                                    .child(address),
                            )
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(col(palette.text))
                                    .child("Signed out"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(col(if unlock_failed {
                                        palette.danger()
                                    } else {
                                        palette.secondary_text()
                                    }))
                                    .child(body),
                            )
                            .child(actions),
                    );
                } else if let Some(message) = &server.unavailable {
                    let retry_origin = origin.clone();
                    let admin = server
                        .membership
                        .as_ref()
                        .is_some_and(|membership| membership.is_admin);
                    let (title, reconnect) = match compatibility_action {
                        Some(CompatibilityAction::UpdateClient) => (
                            "Update Voice required",
                            "Reconnecting is paused until the client is updated.",
                        ),
                        Some(CompatibilityAction::UpdateServer) => (
                            "Server update required",
                            "Reconnecting is paused until the server is updated.",
                        ),
                        None => ("Server unavailable", "Reconnecting automatically"),
                    };
                    let mut block = div()
                        .p_6()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child(address),
                        )
                        .child(
                            div()
                                .text_lg()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(col(palette.text))
                                .child(title),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child(reconnect),
                        )
                        .child(
                            div()
                                .id("server-unavailable-message")
                                .debug_selector(|| "server-unavailable-message".into())
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(col(palette.hairline()))
                                .bg(col(palette.surface))
                                .px_3()
                                .py_2()
                                .text_sm()
                                .text_color(col(palette.secondary_text()))
                                .child(message.clone()),
                        );
                    match compatibility_action {
                        Some(CompatibilityAction::UpdateClient) => {
                            block = block.child(
                                div()
                                    .id("compatibility-client-instructions")
                                    .debug_selector(|| "compatibility-client-instructions".into())
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .gap_2()
                                    .text_sm()
                                    .text_color(col(palette.secondary_text()))
                                    .child("Update the Voice client, then try again. Instructions: docs/release-updates.md → Enabling client updates."),
                            );
                            if let Some(url) = client_update_docs {
                                block = block.child(
                                    ui::focusable_button(
                                        palette,
                                        "compatibility-client-guide",
                                        "Open client update instructions",
                                        ui::ButtonKind::Secondary,
                                    )
                                    .on_click(cx.listener(
                                        move |_this, _ev, _w, cx| {
                                            open_external_url(cx, &url);
                                        },
                                    )),
                                );
                            }
                        }
                        Some(CompatibilityAction::UpdateServer) if admin => {
                            block = block.child(
                                div()
                                    .id("compatibility-server-instructions")
                                    .debug_selector(|| "compatibility-server-instructions".into())
                                    .flex()
                                    .flex_col()
                                    .items_start()
                                    .gap_2()
                                    .text_sm()
                                    .text_color(col(palette.secondary_text()))
                                    .child("Update the server, then try again. Instructions: docs/self-hosting.md → Update the server."),
                            );
                            if let Some(url) = server_update_docs {
                                block = block.child(
                                    ui::focusable_button(
                                        palette,
                                        "compatibility-server-guide",
                                        "Open server update instructions",
                                        ui::ButtonKind::Secondary,
                                    )
                                    .on_click(cx.listener(
                                        move |_this, _ev, _w, cx| {
                                            open_external_url(cx, &url);
                                        },
                                    )),
                                );
                            }
                        }
                        Some(CompatibilityAction::UpdateServer) => {
                            block = block.child(
                                div()
                                    .id("compatibility-member-instructions")
                                    .debug_selector(|| "compatibility-member-instructions".into())
                                    .text_sm()
                                    .text_color(col(palette.secondary_text()))
                                    .child("Ask the host to update the server, then try again."),
                            );
                        }
                        None => {}
                    }
                    column = column.child(
                        block.child(
                            ui::button(
                                palette,
                                "retry-home",
                                "Retry now",
                                ui::ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(
                                move |this, _ev, _w, cx| {
                                    let _ = this
                                        .commands
                                        .send(Command::FetchHome(retry_origin.clone()));
                                    cx.notify();
                                },
                            )),
                        ),
                    );
                } else if server.membership.is_none() {
                    column = column.child(
                        div()
                            .p_6()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(col(palette.muted()))
                                    .child(address),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(col(palette.secondary_text()))
                                    .child("Loading membership…"),
                            ),
                    );
                } else {
                    column =
                        self.render_conversation_pane(column, index, palette, wide, window, cx);
                }
            } else if self.loaded {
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
                                .child("No servers joined yet"),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("Add a server from the rail or top bar."),
                        ),
                );
            } else {
                column = column.child(
                    div()
                        .p_6()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Loading memberships…"),
                );
            }
            if self.editing.is_none()
                && self.current_attachment_target().is_none()
                && let Some(error) = self.attachment_error.as_deref()
            {
                column = column.child(
                    div()
                        .id("attachment-error")
                        .debug_selector(|| "attachment-error".into())
                        .px_4()
                        .py_2()
                        .text_xs()
                        .text_color(col(palette.danger()))
                        .child(error.to_owned()),
                );
            }
            column = column
                .on_drag_move(cx.listener(
                    |this, event: &gpui::DragMoveEvent<ExternalPaths>, _window, cx| {
                        let overlay_open = this.show_settings
                            || this.show_join
                            || this.image_modal.is_some()
                            || this.profile_popup.is_some()
                            || this.message_menu.is_some()
                            || this.editing.is_some();
                        let hovered = !overlay_open
                            && event.bounds.contains(&event.event.position)
                            && this.current_attachment_target().is_some();
                        if this.attachment_drop_hovered != hovered {
                            this.attachment_drop_hovered = hovered;
                            cx.notify();
                        }
                    },
                ))
                .on_file_drop_exit(cx.listener(|this, _event: &FileDropEvent, _window, cx| {
                    if this.attachment_drop_hovered {
                        this.attachment_drop_hovered = false;
                        cx.notify();
                    }
                }))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _window, cx| {
                    this.attachment_drop_hovered = false;
                    this.ingest_attachment_paths(paths.paths().to_vec(), cx);
                }));
            column.into_any_element()
        };

        let presence_rows: Vec<(String, Option<Vec<(String, String, bool, bool, bool)>>)> =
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
                                                p.sharing_screen,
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

        let dm_filter_active = self
            .dm_filter
            .as_ref()
            .filter(|origin| self.servers.iter().any(|server| &&server.origin == origin))
            .cloned();
        let direct_rows =
            aggregate_direct_rows(&self.servers, &self.thumbnails, dm_filter_active.as_ref());
        let dm_filter_options: Vec<(usize, String, bool)> = self
            .servers
            .iter()
            .enumerate()
            .map(|(index, server)| {
                (
                    index,
                    server_display_label(server),
                    dm_filter_active.as_ref() == Some(&server.origin),
                )
            })
            .collect();
        let (member_rows, direct_list_error, direct_open_id, direct_lists_loaded) =
            match self.selected.and_then(|index| self.servers.get(index)) {
                Some(server) => {
                    let mut members: Vec<&Membership> = server.members.iter().collect();
                    members.sort_by(|a, b| {
                        a.display_name
                            .cmp(&b.display_name)
                            .then_with(|| a.id.cmp(&b.id))
                    });
                    let member_rows = members
                        .into_iter()
                        .map(|member| MemberListRow {
                            id: member.id.clone(),
                            display_name: member.display_name.clone(),
                            avatar: member
                                .avatar
                                .as_deref()
                                .and_then(|url| self.thumbnails.get(url))
                                .cloned(),
                            is_self: member.id == server.self_id,
                            online: server
                                .chat
                                .online_members
                                .as_ref()
                                .map(|online| online.contains(&member.id)),
                        })
                        .collect();
                    (
                        member_rows,
                        server.chat.direct.list_error.clone(),
                        server
                            .chat
                            .direct
                            .open
                            .as_ref()
                            .map(|open| open.conversation_id.clone()),
                        self.servers.iter().all(|server| {
                            server.chat.direct.list_loaded || server.membership.is_none()
                        }),
                    )
                }
                None => (Vec::new(), None, None, false),
            };
        let thumbnails = &self.thumbnails;
        let mut picker_members: Vec<PickerMemberRow> = self
            .servers
            .iter()
            .enumerate()
            .filter(|(_, server)| {
                dm_filter_active
                    .as_ref()
                    .is_none_or(|origin| &server.origin == origin)
            })
            .flat_map(|(server_index, server)| {
                let server_label = server_display_label(server);
                server
                    .members
                    .iter()
                    .filter(|member| member.id != server.self_id)
                    .map(move |member| PickerMemberRow {
                        server_index,
                        server_label: server_label.clone(),
                        id: member.id.clone(),
                        display_name: member.display_name.clone(),
                        avatar: member
                            .avatar
                            .as_deref()
                            .and_then(|url| thumbnails.get(url))
                            .cloned(),
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        picker_members.sort_by(|a, b| {
            a.display_name
                .cmp(&b.display_name)
                .then_with(|| a.server_label.cmp(&b.server_label))
        });

        let server_view = self
            .selected
            .and_then(|index| self.servers.get(index))
            .is_none_or(|server| !server.signed_out);
        let body = if wide {
            if self.servers.is_empty() {
                div().flex().flex_col().flex_1().min_h_0().child(pane)
            } else {
                let rail = div()
                    .w(px(60.0))
                    .h_full()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .py_3()
                    .bg(col(palette.canvas()))
                    .border_r_1()
                    .border_color(col(palette.hairline()))
                    .child(
                        rail_button("dm-view-rail", "Direct messages", self.dm_view)
                            .child(brand_mark(tile_size * 0.68))
                            .on_click(cx.listener(|this, _, _, cx| this.open_dm_view(cx))),
                    )
                    .child(
                        div()
                            .w(px(24.0))
                            .h(px(1.0))
                            .flex_none()
                            .bg(col(palette.hairline())),
                    )
                    .child(
                        div()
                            .id("server-rail-scroll")
                            .track_scroll(&self.server_rail_scroll[rail_scroll])
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .items_center()
                            .gap_1()
                            .py_1()
                            .overflow_y_scroll()
                            .children(
                                groups
                                    .iter()
                                    .map(|group| render_wide_group(self, group, cx)),
                            ),
                    )
                    .child(
                        rail_button("add-server-rail", "Add server", false)
                            .when(self.show_join, |button| ui::disabled(button, palette))
                            .text_lg()
                            .child("+")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.show_join {
                                    this.open_join(cx);
                                }
                            })),
                    )
                    .child(
                        rail_button("settings-open-rail", "Settings", self.show_settings)
                            .track_focus(&self.settings_button_focus)
                            .child(
                                gpui::svg()
                                    .data(include_bytes!("../assets/settings.svg"))
                                    .size(px(17.0))
                                    .text_color(col(palette.secondary_text())),
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_settings(window, cx)),
                            ),
                    );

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
                    .filter(|server| server.chat.direct.open.is_none())
                    .and_then(|server| server.chat.conversation.as_ref())
                    .map(|c| c.channel_id.clone());

                let (sidebar_name, sidebar_icon) = self
                    .selected
                    .and_then(|index| self.servers.get(index))
                    .map(|server| {
                        (
                            server.name.clone().unwrap_or_else(|| server.tile_label()),
                            server
                                .server_icon
                                .as_deref()
                                .and_then(|url| self.thumbnails.get(url))
                                .cloned(),
                        )
                    })
                    .unwrap_or_default();
                let sidebar_status = self
                    .selected
                    .and_then(|index| self.servers.get(index))
                    .and_then(|server| server.status());
                let sidebar_admin = self
                    .selected
                    .and_then(|index| self.servers.get(index))
                    .and_then(|server| server.membership.as_ref())
                    .is_some_and(|membership| membership.is_admin);
                let mut sidebar = div()
                    .id("sidebar-scroll")
                    .debug_selector(|| "sidebar-scroll".into())
                    .w(px(216.0))
                    .h_full()
                    .min_h_0()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .overflow_y_scroll()
                    .bg(col(palette.window_fill()))
                    .border_r_1()
                    .border_color(col(palette.hairline()))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_2()
                            .mb_1()
                            .border_b_1()
                            .border_color(col(palette.hairline()))
                            .when_some(sidebar_icon, |this, icon| {
                                this.child(
                                    img(icon)
                                        .size(px(28.0))
                                        .rounded(px(8.0))
                                        .object_fit(ObjectFit::Cover),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(col(palette.text))
                                    .child(sidebar_name.clone()),
                            )
                            .when(sidebar_admin, |this| {
                                this.child(
                                    ui::icon_button(
                                        palette,
                                        "open-server-settings",
                                        include_bytes!("../assets/sliders.svg"),
                                        "Server settings",
                                        false,
                                        false,
                                    )
                                    .on_click(cx.listener(
                                        |this, _ev, window, cx| {
                                            this.open_server_settings(window, cx);
                                        },
                                    )),
                                )
                            }),
                    )
                    .child(ui::section_label(palette.muted(), "TEXT CHANNELS"));
                if text_rows.is_empty() {
                    let (state_id, state_label) = match sidebar_status {
                        Some(status) => (
                            "sidebar-state-text",
                            server_status_label(status, "Loading channels…"),
                        ),
                        None => ("sidebar-empty-text", "No text channels."),
                    };
                    sidebar = sidebar.child(
                        div()
                            .id(state_id)
                            .debug_selector(move || state_id.into())
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child(state_label),
                    );
                }
                for (id, name) in &text_rows {
                    let row_id = id.clone();
                    let debug_row = row_id.clone();
                    let is_selected = selected_id_now.as_deref() == Some(id.as_str());
                    let marker = self.channel_marker(self.selected.unwrap_or(0), id);
                    let mut row = div()
                        .id(format!("channel-{row_id}"))
                        .debug_selector(move || format!("channel-{debug_row}"))
                        .role(gpui::Role::Button)
                        .aria_label(format!("Text channel {name}"))
                        .focusable()
                        .tab_stop(true)
                        .w_full()
                        .px_2()
                        .py_1()
                        .rounded(px(6.0))
                        .border_l_2()
                        .border_color(gpui::transparent_black())
                        .aria_selected(is_selected)
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .when(is_selected, |this| {
                            this.bg(col(palette.selection_fill()))
                                .border_color(col(palette.accent_text()))
                                .text_color(col(palette.text))
                                .hover(|style| style.border_color(col(palette.text)))
                        })
                        .when(!is_selected, |this| {
                            this.text_color(col(palette.secondary_text()))
                                .hover(|style| {
                                    style.bg(col(palette.hover())).text_color(col(palette.text))
                                })
                        })
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener({
                                let menu_channel = id.clone();
                                move |this, event: &MouseDownEvent, _window, cx| {
                                    this.conversation_menu = Some(ConversationMenu {
                                        server_index: this.selected.unwrap_or(0),
                                        kind: ConversationMenuKind::Channel(menu_channel.clone()),
                                        position: event.position,
                                    });
                                    this.focus_conversation_menu = true;
                                    cx.notify();
                                }
                            }),
                        )
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.select_channel(row_id.clone(), cx);
                        }))
                        .focus_ring(palette)
                        .child(
                            div()
                                .w(px(12.0))
                                .flex()
                                .justify_center()
                                .text_color(col(if is_selected {
                                    palette.text
                                } else {
                                    palette.muted()
                                }))
                                .child("#"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_weight(if is_selected {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .child(name.clone()),
                        );
                    if let Some(marker) = marker {
                        row = row.child(channel_marker_badge(palette, id, marker));
                    }
                    sidebar = sidebar.child(row);
                }
                if !archived_rows.is_empty() {
                    sidebar =
                        sidebar.child(ui::section_label(palette.muted(), "ARCHIVED CHANNELS"));
                    for (id, name) in &archived_rows {
                        let row_id = id.clone();
                        let debug_row = row_id.clone();
                        let is_selected = selected_id_now.as_deref() == Some(id.as_str());
                        let marker = self.channel_marker(self.selected.unwrap_or(0), id);
                        let mut row = div()
                            .id(format!("archived-channel-{row_id}"))
                            .debug_selector(move || format!("archived-channel-{debug_row}"))
                            .role(gpui::Role::Button)
                            .aria_label(format!("Archived channel {name}"))
                            .focusable()
                            .tab_stop(true)
                            .w_full()
                            .px_2()
                            .py_1()
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .when(is_selected, |this| {
                                this.bg(col(palette.selection_fill()))
                                    .text_color(col(palette.text))
                            })
                            .when(!is_selected, |this| {
                                this.text_color(col(palette.muted())).hover(|style| {
                                    style
                                        .bg(col(palette.hover()))
                                        .text_color(col(palette.secondary_text()))
                                })
                            })
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener({
                                    let menu_channel = id.clone();
                                    move |this, event: &MouseDownEvent, _window, cx| {
                                        this.conversation_menu = Some(ConversationMenu {
                                            server_index: this.selected.unwrap_or(0),
                                            kind: ConversationMenuKind::Channel(
                                                menu_channel.clone(),
                                            ),
                                            position: event.position,
                                        });
                                        this.focus_conversation_menu = true;
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.select_channel(row_id.clone(), cx);
                            }))
                            .focus_ring(palette)
                            .child(
                                div()
                                    .w(px(12.0))
                                    .flex()
                                    .justify_center()
                                    .text_color(col(palette.muted()))
                                    .child("#"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(if is_selected {
                                        gpui::FontWeight::SEMIBOLD
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .child(name.clone()),
                            );
                        if let Some(marker) = marker {
                            row = row.child(channel_marker_badge(palette, id, marker));
                        }
                        sidebar = sidebar.child(row);
                    }
                }
                sidebar = sidebar.child(ui::section_label(palette.muted(), "VOICE CHANNELS"));
                if voice_rows.is_empty() {
                    let (state_id, state_label) = match sidebar_status {
                        Some(status) => (
                            "sidebar-state-voice",
                            server_status_label(status, "Loading voice channels…"),
                        ),
                        None => ("sidebar-empty-voice", "No voice channels."),
                    };
                    sidebar = sidebar.child(
                        div()
                            .id(state_id)
                            .debug_selector(move || state_id.into())
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child(state_label),
                    );
                }
                if !presence_known && self.selected.is_some() {
                    sidebar = sidebar.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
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
                            .debug_selector({
                                let id = row_id.clone();
                                move || format!("voice-channel-{id}")
                            })
                            .role(gpui::Role::Button)
                            .aria_label(format!("Voice channel {name}"))
                            .aria_selected(in_call)
                            .focusable()
                            .tab_stop(true)
                            .w_full()
                            .px_2()
                            .py_1()
                            .rounded(px(8.0))
                            .cursor_pointer()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .when(in_call, |this| {
                                this.bg(col(palette.selection_fill()))
                                    .text_color(col(palette.text))
                                    .hover(|style| style.bg(col(palette.hover())))
                            })
                            .when(!in_call, |this| {
                                this.text_color(col(palette.secondary_text()))
                                    .hover(|style| {
                                        style.bg(col(palette.hover())).text_color(col(palette.text))
                                    })
                            })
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
                            .focus_ring(palette)
                            .child(
                                div()
                                    .w(px(12.0))
                                    .flex()
                                    .justify_center()
                                    .text_color(col(if in_call {
                                        palette.text
                                    } else {
                                        palette.muted()
                                    }))
                                    .child(
                                        gpui::svg()
                                            .data(include_bytes!("../assets/volume-2.svg"))
                                            .size(px(14.0))
                                            .text_color(col(if in_call {
                                                palette.success()
                                            } else {
                                                palette.muted()
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(if in_call {
                                        gpui::FontWeight::SEMIBOLD
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .child(name.clone()),
                            )
                            .child(
                                div()
                                    .rounded(px(6.0))
                                    .px_2()
                                    .py_1()
                                    .text_xs()
                                    .when(in_call, |this| {
                                        this.bg(col(palette.surface))
                                            .text_color(col(palette.success()))
                                    })
                                    .when(!in_call, |this| this.text_color(col(palette.muted())))
                                    .child(if in_call { "In call" } else { "Join" }),
                            ),
                    );
                    if let Some((_, Some(parts))) = presence_rows.iter().find(|(pid, _)| pid == id)
                    {
                        let roster_server = self.selected.and_then(|index| self.servers.get(index));
                        for (member_id, display_name, speaking, muted, sharing_screen) in parts {
                            let avatar =
                                member_avatar_image(roster_server, &self.thumbnails, member_id);
                            let Some(roster) = roster_server else {
                                continue;
                            };
                            let is_self = roster.self_id == *member_id;
                            sidebar = sidebar.child(participant_row(
                                palette,
                                &roster.origin,
                                member_id,
                                display_name,
                                *speaking,
                                *muted,
                                *sharing_screen,
                                avatar.as_ref(),
                                is_self,
                                cx,
                            ));
                        }
                    }
                }

                if self.gain_error.as_ref().is_some_and(|origin| {
                    self.selected
                        .and_then(|index| self.servers.get(index))
                        .is_some_and(|server| &server.origin == origin)
                }) {
                    sidebar = sidebar.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(col(palette.danger()))
                            .child("Could not save volume levels on this device."),
                    );
                }

                let dm_sidebar = div()
                    .id("dm-sidebar-scroll")
                    .w(px(252.0))
                    .h_full()
                    .min_h_0()
                    .overflow_y_scroll()
                    .bg(col(palette.window_fill()))
                    .border_r_1()
                    .border_color(col(palette.hairline()))
                    .child(dm_list_panel(
                        palette,
                        &direct_rows,
                        &picker_members,
                        &dm_filter_options,
                        dm_filter_active.as_ref(),
                        self.dm_picker_open,
                        direct_list_error.as_ref(),
                        direct_open_id.as_deref(),
                        self.selected,
                        direct_lists_loaded,
                        cx,
                    ));
                let left_sidebar = if self.dm_view { dm_sidebar } else { sidebar };

                let selected_index = self.selected.unwrap_or(0);
                let mut members_sidebar = div()
                    .id("members-sidebar")
                    .debug_selector(|| "members-sidebar".into())
                    .w(px(184.0))
                    .flex_none()
                    .h_full()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .overflow_y_scroll()
                    .bg(col(palette.window_fill()))
                    .border_l_1()
                    .border_color(col(palette.hairline()))
                    .child(ui::section_label(palette.muted(), "MEMBERS"));
                if member_rows.is_empty() {
                    let (state_id, state_label) = match sidebar_status {
                        Some(status) => (
                            "members-state",
                            server_status_label(status, "Loading members…"),
                        ),
                        None => ("members-empty-state", "No members."),
                    };
                    members_sidebar = members_sidebar.child(
                        div()
                            .id(state_id)
                            .debug_selector(move || state_id.into())
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child(state_label),
                    );
                }
                let member_origin = self
                    .servers
                    .get(selected_index)
                    .map(|server| server.origin.clone());
                for member in &member_rows {
                    let member_id = member.id.clone();
                    let member_debug = member_id.clone();
                    let is_self = member.is_self;
                    let online = member.online;
                    let presence_label = match online {
                        Some(true) => "online",
                        Some(false) => "offline",
                        None => "presence unavailable",
                    };
                    let member_label = format!("{} — {presence_label}", member.display_name);
                    let clickable = member_origin.is_some();
                    let mut row = div()
                        .id(format!("member-{member_id}"))
                        .debug_selector(move || format!("member-{member_debug}"))
                        .aria_label(member_label)
                        .when(clickable, |this| {
                            this.role(gpui::Role::Button).focusable().tab_stop(true)
                        })
                        .w_full()
                        .px_2()
                        .py_1()
                        .rounded(px(8.0))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .text_color(col(palette.secondary_text()))
                        .child(avatar_element(
                            member.avatar.as_ref(),
                            &member.id,
                            &member.display_name,
                            24.0,
                            true,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_sm()
                                .font_weight(if is_self {
                                    gpui::FontWeight::SEMIBOLD
                                } else {
                                    gpui::FontWeight::MEDIUM
                                })
                                .text_color(col(if is_self {
                                    palette.muted()
                                } else {
                                    palette.text
                                }))
                                .child(member.display_name.clone()),
                        );
                    if let Some(online) = online {
                        let status_id = member_id.clone();
                        row = row.child(
                            div()
                                .id(format!("member-status-{member_id}"))
                                .debug_selector(move || format!("member-status-{status_id}"))
                                .role(gpui::Role::Label)
                                .aria_label(if online { "Online" } else { "Offline" })
                                .size(px(8.0))
                                .rounded_full()
                                .border_1()
                                .border_color(col(if online {
                                    palette.success()
                                } else {
                                    palette.outline()
                                }))
                                .bg(col(if online {
                                    palette.success()
                                } else {
                                    palette.input_bg()
                                })),
                        );
                    }
                    if is_self {
                        row = row.child(
                            div()
                                .rounded(px(4.0))
                                .bg(col(palette.surface))
                                .px_1()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child("(You)"),
                        );
                    }
                    if let Some(origin) = member_origin.clone() {
                        let click_id = member_id.clone();
                        row = row
                            .cursor_pointer()
                            .hover(|style| {
                                style.bg(col(palette.hover())).text_color(col(palette.text))
                            })
                            .on_click(cx.listener(
                                move |this, event: &gpui::ClickEvent, _window, cx| {
                                    this.open_profile_popup(
                                        origin.clone(),
                                        click_id.clone(),
                                        event.position(),
                                        cx,
                                    );
                                },
                            ));
                    }
                    row = row.focus_ring(palette);
                    members_sidebar = members_sidebar.child(row);
                }

                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(rail)
                    .when(!self.show_join && (self.dm_view || server_view), |this| {
                        this.child(left_sidebar)
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .h_full()
                            .min_h_0()
                            .min_w_0()
                            .child(pane),
                    )
                    .when(!self.show_join && !self.dm_view && server_view, |this| {
                        this.child(members_sidebar)
                    })
            }
        } else {
            if self.servers.is_empty() {
                div().flex().flex_col().flex_1().min_h_0().child(pane)
            } else {
                let compact_server_admin = self
                    .selected
                    .and_then(|index| self.servers.get(index))
                    .and_then(|server| server.membership.as_ref())
                    .is_some_and(|membership| membership.is_admin);
                let top = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .bg(col(palette.canvas()))
                    .border_b_1()
                    .border_color(col(palette.hairline()))
                    .child(
                        rail_button("dm-view-narrow", "Direct messages", self.dm_view)
                            .child(brand_mark(tile_size * 0.68))
                            .on_click(cx.listener(|this, _, _, cx| this.open_dm_view(cx))),
                    )
                    .child(
                        div()
                            .id("compact-server-scroll")
                            .debug_selector(|| "compact-server-scroll".into())
                            .track_scroll(&self.server_rail_scroll[rail_scroll])
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_1()
                            .py_1()
                            .flex_1()
                            .min_w_0()
                            .overflow_x_scroll()
                            .children(
                                groups
                                    .iter()
                                    .map(|group| render_narrow_group(self, group, cx)),
                            ),
                    )
                    .when(compact_server_admin, |this| {
                        this.child(
                            rail_button("open-server-settings", "Server settings", false)
                                .child(
                                    gpui::svg()
                                        .data(include_bytes!("../assets/sliders.svg"))
                                        .size(px(16.0))
                                        .text_color(col(palette.secondary_text())),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_server_settings(window, cx)
                                })),
                        )
                    })
                    .child(
                        rail_button("add-server-narrow", "Add server", false)
                            .when(self.show_join, |button| ui::disabled(button, palette))
                            .text_lg()
                            .child("+")
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.show_join {
                                    this.open_join(cx);
                                }
                            })),
                    )
                    .child(
                        rail_button("settings-open-narrow", "Settings", self.show_settings)
                            .track_focus(&self.settings_button_focus)
                            .child(
                                gpui::svg()
                                    .data(include_bytes!("../assets/settings.svg"))
                                    .size(px(16.0))
                                    .text_color(col(palette.secondary_text())),
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_settings(window, cx)),
                            ),
                    );
                let compact_status = self
                    .selected
                    .and_then(|index| self.servers.get(index))
                    .and_then(|server| server.status());
                let chip_rows: Vec<(String, String, bool)> =
                    match self.selected.and_then(|index| self.servers.get(index)) {
                        Some(server) => server
                            .text_channels()
                            .map(|c| (c.id.clone(), c.name.clone(), false))
                            .chain(
                                server
                                    .archived_channels()
                                    .map(|c| (c.id.clone(), c.name.clone(), true)),
                            )
                            .collect(),
                        None => Vec::new(),
                    };
                let selected_id_now = self
                    .selected
                    .and_then(|index| self.servers.get(index))
                    .filter(|server| server.chat.direct.open.is_none())
                    .and_then(|server| server.chat.conversation.as_ref())
                    .map(|c| c.channel_id.clone());
                let mut chips = div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .gap_1()
                    .px_3()
                    .py_2()
                    .bg(col(palette.window_fill()))
                    .border_b_1()
                    .border_color(col(palette.hairline()));
                if chip_rows.is_empty() {
                    let (state_id, state_label) = match compact_status {
                        Some(status) => (
                            "compact-state-text",
                            server_status_label(status, "Loading channels…"),
                        ),
                        None => ("compact-empty-text", "No text channels."),
                    };
                    chips = chips.child(
                        div()
                            .id(state_id)
                            .debug_selector(move || state_id.into())
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child(state_label),
                    );
                }
                for (id, name, archived) in &chip_rows {
                    let row_id = id.clone();
                    let is_selected = selected_id_now.as_deref() == Some(id.as_str());
                    let marker = self.channel_marker(self.selected.unwrap_or(0), id);
                    let archived = *archived;
                    let mut chip = div()
                        .id(format!("chip-{row_id}"))
                        .debug_selector({
                            let id = row_id.clone();
                            move || format!("chip-{id}")
                        })
                        .role(gpui::Role::Button)
                        .aria_label(format!(
                            "{}{name}",
                            if archived {
                                "Archived text channel "
                            } else {
                                "Text channel "
                            }
                        ))
                        .focusable()
                        .tab_stop(true)
                        .max_w(px(220.0))
                        .px_2()
                        .py_1()
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .text_sm()
                        .font_weight(if is_selected {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::NORMAL
                        })
                        .when(is_selected, |this| {
                            this.bg(col(palette.selection_fill()))
                                .text_color(col(palette.text))
                        })
                        .when(!is_selected, |this| {
                            this.text_color(col(palette.secondary_text()))
                                .hover(|style| {
                                    style.bg(col(palette.hover())).text_color(col(palette.text))
                                })
                        })
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener({
                                let menu_channel = id.clone();
                                move |this, event: &MouseDownEvent, _window, cx| {
                                    this.conversation_menu = Some(ConversationMenu {
                                        server_index: this.selected.unwrap_or(0),
                                        kind: ConversationMenuKind::Channel(menu_channel.clone()),
                                        position: event.position,
                                    });
                                    this.focus_conversation_menu = true;
                                    cx.notify();
                                }
                            }),
                        )
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.select_channel(row_id.clone(), cx);
                        }))
                        .focus_ring(palette)
                        .child(
                            div()
                                .text_color(col(if is_selected {
                                    palette.text
                                } else {
                                    palette.muted()
                                }))
                                .child("#"),
                        )
                        .child(div().min_w_0().truncate().child(name.clone()))
                        .when(archived, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(col(palette.muted()))
                                    .child("Archived"),
                            )
                        });
                    if let Some(marker) = marker {
                        chip = chip.child(channel_marker_badge(palette, id, marker));
                    }
                    chips = chips.child(chip);
                }
                let dm_section = div()
                    .id("dm-narrow-scroll")
                    .max_h(px(220.0))
                    .overflow_y_scroll()
                    .bg(col(palette.window_fill()))
                    .border_b_1()
                    .border_color(col(palette.hairline()))
                    .child(dm_list_panel(
                        palette,
                        &direct_rows,
                        &picker_members,
                        &dm_filter_options,
                        dm_filter_active.as_ref(),
                        self.dm_picker_open,
                        direct_list_error.as_ref(),
                        direct_open_id.as_deref(),
                        self.selected,
                        direct_lists_loaded,
                        cx,
                    ));
                let mut voice_section = div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .bg(col(palette.window_fill()))
                    .border_b_1()
                    .border_color(col(palette.hairline()))
                    .child(ui::section_label(palette.muted(), "VOICE CHANNELS"));
                let narrow_voice_rows: Vec<(String, String)> =
                    match self.selected.and_then(|index| self.servers.get(index)) {
                        Some(server) => server
                            .voice_channels()
                            .map(|c| (c.id.clone(), c.name.clone()))
                            .collect(),
                        None => Vec::new(),
                    };
                if narrow_voice_rows.is_empty() {
                    let (state_id, state_label) = match compact_status {
                        Some(status) => (
                            "compact-state-voice",
                            server_status_label(status, "Loading voice channels…"),
                        ),
                        None => ("compact-empty-voice", "No voice channels."),
                    };
                    voice_section = voice_section.child(
                        div()
                            .id(state_id)
                            .debug_selector(move || state_id.into())
                            .px_2()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child(state_label),
                    );
                } else {
                    let mut voice_chips = div().flex().flex_row().flex_wrap().gap_1().px_2();
                    let selected_index = self.selected.unwrap_or(0);
                    for (id, name) in &narrow_voice_rows {
                        let row_id = id.clone();
                        let row_name = name.clone();
                        let in_call = active_voice_in_selected.as_deref() == Some(id.as_str());
                        voice_chips = voice_chips.child(
                            div()
                                .id(format!("voice-chip-{row_id}"))
                                .debug_selector({
                                    let id = row_id.clone();
                                    move || format!("voice-chip-{id}")
                                })
                                .role(gpui::Role::Button)
                                .aria_label(format!(
                                    "Voice channel {name}{}",
                                    if in_call { " (in call)" } else { "" }
                                ))
                                .focusable()
                                .tab_stop(true)
                                .max_w(px(220.0))
                                .px_2()
                                .py_1()
                                .rounded(px(8.0))
                                .cursor_pointer()
                                .border_1()
                                .text_xs()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .when(in_call, |this| {
                                    this.bg(col(palette.selection_fill()))
                                        .border_color(col(palette.accent))
                                        .text_color(col(palette.text))
                                })
                                .when(!in_call, |this| {
                                    this.bg(col(palette.surface))
                                        .border_color(col(palette.hairline()))
                                        .text_color(col(palette.secondary_text()))
                                        .hover(|style| {
                                            style
                                                .bg(col(palette.hover()))
                                                .text_color(col(palette.text))
                                        })
                                })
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
                                .focus_ring(palette)
                                .child(div().min_w_0().truncate().child(if in_call {
                                    format!("{name} · In call")
                                } else {
                                    name.clone()
                                })),
                        );
                    }
                    voice_section = voice_section.child(voice_chips);
                }
                if !presence_known && self.selected.is_some() {
                    voice_section = voice_section.child(
                        div()
                            .px_2()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("Presence unavailable"),
                    );
                }
                for (_pid, entry) in &presence_rows {
                    if let Some(parts) = entry {
                        let roster_server = self.selected.and_then(|index| self.servers.get(index));
                        for (member_id, display_name, speaking, muted, sharing_screen) in parts {
                            let avatar =
                                member_avatar_image(roster_server, &self.thumbnails, member_id);
                            let Some(roster) = roster_server else {
                                continue;
                            };
                            let is_self = roster.self_id == *member_id;
                            voice_section = voice_section.child(participant_row(
                                palette,
                                &roster.origin,
                                member_id,
                                display_name,
                                *speaking,
                                *muted,
                                *sharing_screen,
                                avatar.as_ref(),
                                is_self,
                                cx,
                            ));
                        }
                    }
                }
                if self.gain_error.as_ref().is_some_and(|origin| {
                    self.selected
                        .and_then(|index| self.servers.get(index))
                        .is_some_and(|server| &server.origin == origin)
                }) {
                    voice_section = voice_section.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(col(palette.danger()))
                            .child("Could not save volume levels on this device."),
                    );
                }
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .child(top)
                    .when(!self.show_join && !self.dm_view && server_view, |this| {
                        this.child(chips)
                    })
                    .when(!self.show_join && self.dm_view, |this| {
                        this.child(dm_section)
                    })
                    .when(!self.show_join && !self.dm_view && server_view, |this| {
                        this.child(voice_section)
                    })
                    .child(div().flex().flex_col().flex_1().min_h_0().child(pane))
            }
        };
        let voice_bar = (self.voice.active().is_some() || self.voice.notice().is_some())
            .then(|| self.render_voice_bar(palette, wide, cx));
        let decorations = window.window_decorations();
        let custom_chrome = !window.is_fullscreen()
            && (cfg!(target_os = "windows")
                || matches!(decorations, gpui::Decorations::Client { .. }));
        let titlebar = custom_chrome.then(|| render_window_titlebar(palette, window, cx));
        let resize_handles = match decorations {
            gpui::Decorations::Client { tiling } if !window.is_fullscreen() => {
                Some(render_resize_handles(tiling, cx))
            }
            _ => None,
        };

        let mut overlays: Vec<gpui::AnyElement> = Vec::new();
        if let Some(menu) = self.message_menu.clone()
            && menu.index < self.servers.len()
        {
            let (buttons, item_count) = self.message_buttons(menu.index, menu.id, palette, cx);
            self.message_menu_item_count = item_count;
            if buttons.is_empty() {
                self.message_menu = None;
            } else {
                let menu_view = div()
                    .id("message-menu")
                    .debug_selector(|| "message-menu".into())
                    .role(gpui::Role::MenuListPopup)
                    .aria_label("Message actions")
                    .track_focus(&self.message_menu_focus)
                    .focus(|this| this.border_color(col(palette.accent)))
                    .on_key_down(cx.listener(|this, event, window, cx| {
                        this.handle_message_menu_key(event, window, cx);
                    }))
                    .flex()
                    .flex_col()
                    .min_w(px(216.0))
                    .p_1()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(col(palette.outline()))
                    .bg(col(palette.surface))
                    .shadow_lg()
                    .occlude()
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        this.message_menu = None;
                        cx.notify();
                    }))
                    .children(buttons);
                overlays.push(
                    deferred(
                        anchored()
                            .position(menu.position)
                            .snap_to_window_with_margin(px(8.0))
                            .child(menu_view),
                    )
                    .with_priority(20)
                    .into_any_element(),
                );
            }
        }

        if let Some(menu) = self.render_member_volume_menu(palette, cx) {
            overlays.push(menu);
        }
        if let Some(menu) = self.render_server_menu(palette, cx) {
            overlays.push(menu);
        }
        if let Some(dialog) = self.render_folder_dialog(palette, cx) {
            overlays.push(dialog);
        }
        if let Some(popup) = self.render_profile_popup(palette, cx) {
            let backdrop = div()
                .id("profile-backdrop")
                .debug_selector(|| "profile-backdrop".into())
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                        this.profile_popup = None;
                        cx.notify();
                    }),
                );
            overlays.push(deferred(backdrop).with_priority(20).into_any_element());
            overlays.push(popup);
        } else if self.profile_popup.is_some() {
            self.profile_popup = None;
        }

        if let Some(modal) = self.render_image_modal(palette, window.viewport_size(), cx) {
            overlays.push(modal);
        } else if self.image_modal.is_some() {
            self.image_modal = None;
            self.focus_composer = true;
        }
        if let Some(dialog) = self.render_settings_dialog(palette, !wide, cx) {
            overlays.push(dialog);
        }
        if let Some(menu) = self.render_conversation_menu(palette, cx) {
            overlays.push(menu);
        }
        if let Some(switcher) = self.render_quick_switcher(palette, cx) {
            overlays.push(switcher);
        }

        div()
            .track_focus(&self.image_modal_focus)
            .capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key != "tab" {
                    return;
                }
                if this.conversation_menu.is_some() {
                    window.focus(&this.conversation_mark_focus, cx);
                } else if this.show_settings {
                    this.trap_settings_tab(event.keystroke.modifiers.shift, window, cx);
                } else if this.quick_switcher.open
                    || this.message_menu.is_some()
                    || this.profile_popup.is_some()
                    || this.image_modal.is_some()
                {
                    return;
                } else if this.show_join && !this.joining && !this.screen_viewing() {
                    this.focus_join_form(event.keystroke.modifiers.shift, window, cx);
                } else {
                    if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
                    if let Some(focused) = window.focused(cx)
                        && let Some(index) = this
                            .server_tile_focus
                            .iter()
                            .position(|tile| *tile == focused)
                    {
                        this.server_rail_scroll[rail_scroll].scroll_to_item(index);
                    }
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let capturing_shortcut = this.capture_voice_shortcut.is_some();
                let modal_open = this.screen_focus_blocked();
                if (capturing_shortcut || (!this.text_input_focused(window, cx) && !modal_open))
                    && this.handle_voice_shortcut_key_down(event, cx)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                let key = event.keystroke.key.as_str();
                let modifiers = &event.keystroke.modifiers;
                let primary = if cfg!(target_os = "macos") {
                    modifiers.platform
                } else {
                    modifiers.control
                };
                if let Some(shortcut) = platform_shortcut(key, modifiers) {
                    match shortcut {
                        PlatformShortcut::Quit => {
                            this.flush_drafts(cx);
                            save_window_bounds(&this.profile_dir, window);
                            cx.quit();
                        }
                        PlatformShortcut::CloseWindow => {
                            this.flush_drafts(cx);
                            save_window_bounds(&this.profile_dir, window);
                            window.remove_window();
                        }
                        PlatformShortcut::Minimize => window.minimize_window(),
                        PlatformShortcut::Hide => cx.hide(),
                        PlatformShortcut::Fullscreen => window.toggle_fullscreen(),
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if primary && !modifiers.alt && !modifiers.shift && key == "k" {
                    this.open_quick_switcher(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if primary
                    && !modifiers.alt
                    && !modifiers.shift
                    && key == "c"
                    && !this.text_input_focused(window, cx)
                    && let Some(text) = this.message_text_context.selected_text()
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                    cx.stop_propagation();
                    return;
                }
                if primary && !modifiers.alt && !modifiers.shift && (key == "," || key == "comma") {
                    this.toggle_settings(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if modifiers.alt
                    && modifiers.shift
                    && !primary
                    && !modifiers.control
                    && key == "m"
                    && !this.show_settings
                    && this.image_modal.is_none()
                    && !this.quick_switcher.open
                    && this.message_menu.is_none()
                    && this.profile_popup.is_none()
                    && this.conversation_menu.is_none()
                {
                    this.toggle_selected_conversation_unread(cx);
                    cx.stop_propagation();
                    return;
                }
                if modifiers.alt
                    && modifiers.shift
                    && !primary
                    && !modifiers.control
                    && (key == "up" || key == "down")
                    && !this.show_settings
                    && this.image_modal.is_none()
                    && !this.quick_switcher.open
                    && this.message_menu.is_none()
                    && this.profile_popup.is_none()
                    && this.conversation_menu.is_none()
                {
                    this.cycle_unread_conversation(if key == "up" { -1 } else { 1 }, cx);
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.image_modal.is_some() {
                    this.image_modal = None;
                    this.focus_composer = true;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.quick_switcher.open {
                    this.close_quick_switcher(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.folder_dialog.is_some() {
                    this.close_folder_dialog(cx);
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.server_menu.is_some() {
                    this.server_menu = None;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.show_settings {
                    this.close_settings(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.conversation_menu.is_some() {
                    this.conversation_menu = None;
                    this.focus_composer = true;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.message_menu.is_some() {
                    if let Some(menu) = this.message_menu.take() {
                        this.focused_message = Some(FocusedMessage {
                            index: menu.index,
                            id: menu.id,
                        });
                        this.focus_message_row = true;
                    }
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.profile_popup.is_some() {
                    this.profile_popup = None;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.gain_menu.is_some() {
                    this.gain_menu = None;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.inline_autocomplete.is_some() {
                    this.inline_autocomplete = None;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.mention_picker_open {
                    this.mention_picker_open = false;
                    this.focus_composer = true;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.emote_picker_open {
                    this.emote_picker_open = false;
                    this.emote_search.update(cx, |input, cx| input.clear(cx));
                    this.focus_composer = true;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.call_device_menu.is_some() {
                    this.focus_call_device_button = this.call_device_menu.take();
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.dm_filter.is_some() {
                    this.dm_filter = None;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.pending_reply.is_some() {
                    this.cancel_reply();
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.screen_picker.is_some() {
                    this.close_screen_picker(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if key == "escape" && this.screen_viewing() {
                    this.stop_watching_screen(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
            }))
            .on_key_up(cx.listener(|this, event: &KeyUpEvent, window, cx| {
                if this.handle_voice_shortcut_key_up(event, cx) {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _event: &gpui::MouseUpEvent, _window, cx| {
                    if this.attachment_drop_hovered {
                        this.attachment_drop_hovered = false;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseDownEvent, _window, cx| {
                    if this.message_text_context.selected_text().is_some() {
                        this.message_text_context.clear();
                        cx.notify();
                    }
                }),
            )
            .font_family("Helvetica")
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(col(palette.background))
            .text_color(col(palette.text))
            .when_some(titlebar, |root, bar| root.child(bar))
            .when_some(voice_bar, |root, bar| root.child(bar))
            .child(body)
            .when_some(resize_handles, |root, handles| root.child(handles))
            .children(overlays)
    }
}

fn load_dm_reads(directory: &std::path::Path) -> HashMap<String, i64> {
    if directory.as_os_str().is_empty() {
        return HashMap::new();
    }
    std::fs::read(directory.join("dm-reads.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn load_channel_reads(directory: &std::path::Path) -> HashMap<String, i64> {
    if directory.as_os_str().is_empty() {
        return HashMap::new();
    }
    std::fs::read(directory.join("channel-reads.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

#[derive(serde::Serialize, serde::Deserialize)]
struct SavedWindowBounds {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
}

fn load_window_bounds(directory: &std::path::Path) -> Option<Bounds<Pixels>> {
    if directory.as_os_str().is_empty() {
        return None;
    }
    let saved: SavedWindowBounds = std::fs::read(directory.join("window.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())?;
    if !saved.x.is_finite()
        || !saved.y.is_finite()
        || !saved.width.is_finite()
        || !saved.height.is_finite()
        || saved.width < 480.0
        || saved.height < 320.0
    {
        return None;
    }
    Some(Bounds::new(
        point(px(saved.x), px(saved.y)),
        size(px(saved.width), px(saved.height)),
    ))
}

fn save_window_bounds(directory: &std::path::Path, window: &Window) {
    if directory.as_os_str().is_empty() {
        return;
    }
    let bounds = window.window_bounds().get_bounds();
    let saved = SavedWindowBounds {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
    };
    if let Ok(bytes) = serde_json::to_vec(&saved) {
        let _ = std::fs::write(directory.join("window.json"), bytes);
    }
}

fn install_close_handler(
    window: &Window,
    state: Entity<ShellState>,
    profile_dir: PathBuf,
    cx: &mut App,
) {
    window.on_window_should_close(cx, move |window, cx| {
        let _ = state.update(cx, |state, cx| state.flush_drafts(cx));
        save_window_bounds(&profile_dir, window);
        true
    });
}

pub fn run(profile: Profile) -> Result<(), String> {
    // Tungstenite traces the serialized upgrade request, including
    // sensitive headers; keep trace logging off if a logger is connected.
    log::set_max_level(log::max_level().min(log::LevelFilter::Debug));
    let profile_dir = profile.directory().to_path_buf();
    if let Ok(executable) = std::env::current_exe() {
        update::cleanup_stale_artifacts(&executable);
    }
    media::cleanup_stale_video_files(&media::video_temp_dir(&profile_dir));
    let dm_reads = load_dm_reads(&profile_dir);
    let saved_window_bounds = load_window_bounds(&profile_dir);
    let (audio_settings, audio_load_failed) = match profile.load_audio_settings() {
        Ok(settings) => (settings, false),
        Err(_) => (AudioSettings::default(), true),
    };
    let worker =
        Worker::start(profile, audio_settings.clone()).map_err(|error| error.to_string())?;
    let commands = worker.commands;
    let _ = commands.send(Command::OpenProfile);
    let replies = worker.replies;

    application().run(move |cx: &mut App| {
        cx.set_app_identity("local.voice.desktop", "Voice");
        crate::app_icon::apply_dock_icon();
        cx.set_quit_mode(QuitMode::LastWindowClosed);
        let bounds = saved_window_bounds
            .unwrap_or_else(|| Bounds::centered(None, size(px(1100.0), px(750.0)), cx));
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Voice".into()),
                    appears_transparent: cfg!(target_os = "windows"),
                    ..Default::default()
                }),
                app_id: Some("voice".into()),
                icon: {
                    #[cfg(target_os = "linux")]
                    {
                        crate::app_icon::window_icon()
                    }
                    #[cfg(not(target_os = "linux"))]
                    {
                        None
                    }
                },
                ..Default::default()
            },
            move |window, cx| {
                let window_profile_dir = profile_dir.clone();
                let state = cx.new(|cx| {
                    let state = ShellState::new(
                        commands.clone(),
                        audio_settings.clone(),
                        audio_load_failed,
                        profile_dir.clone(),
                        dm_reads.clone(),
                        cx,
                    );
                    cx.on_app_quit(|state, cx| {
                        state.flush_drafts(cx);
                        async {}
                    })
                    .detach();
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
                            view.clear_screen_session(cx);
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
                                        let changed = view.periodic_tick(cx);
                                        view.maybe_auto_check_update(cx);
                                        view.maybe_auto_check_release_manifest(cx);
                                        if changed {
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
                });
                install_close_handler(window, state.clone(), window_profile_dir, cx);
                state
            },
        )
        .detach_and_log_err(cx);
        cx.activate(true);
    });
    Ok(())
}

#[cfg(test)]
mod tests;
