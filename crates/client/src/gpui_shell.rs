//! Desktop client UI built on GPUI: server rail, channel sidebar, chat
//! and direct voice/settings surfaces, palette theming, and the
//! worker-reply bridge.

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::StreamExt as _;
use gpui::prelude::*;
use gpui::{
    App, Bounds, ClipboardEntry, ClipboardItem, Context, Div, Entity, EventEmitter, ExternalPaths,
    FileDropEvent, FocusHandle, Focusable, HighlightStyle, Hsla, Image, ImageFormat,
    InteractiveText, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ObjectFit,
    PathPromptOptions, Pixels, Point, QuitMode, RenderImage, ScrollAnchor, ScrollEvent,
    ScrollHandle, StyledImage, StyledText, Task, TitlebarOptions, UnderlineStyle, Window,
    WindowBounds, WindowOptions, anchored, canvas, deferred, div, img, point, px, quad, rgb, size,
};
use gpui_platform::application;
use time::{Date, OffsetDateTime, UtcOffset};
use tokio::sync::mpsc::UnboundedSender;
use uuid::Uuid;
use voice_protocol::{
    Attachment, AttachmentDraft, AttachmentKind, AttachmentSettings, Channel, ChannelKind,
    ChannelSummary, DirectConversation, DirectMessage, Emote, Home, JoinRequest, LinkPreview,
    Membership, ReplyPreview, ResetPasswordRequest, ServerTheme, SignInRequest, TextEvent,
    TextMessage, TextRequest, UpgradeRequest, VoiceParticipant,
};

use crate::{
    api::{ApiError, AttachmentError, ORIGIN_ERROR, Origin, UploadTarget},
    audio::{self, AudioSettings, DeviceChoice, DeviceLists, LocalPlayback, MicTest, SampleState},
    call::{VoiceBar, VoiceChannel},
    media,
    profile::{Profile, ProfileError},
    text, update, video, voice,
    worker::{
        AdminAction, AdminData, AppearanceAction, AppearanceKind, AppearanceResult, Command,
        JoinFailure, ReadyServer, Reply, ResetPasswordFailure, SignInFailure, Worker,
    },
};

mod composer;
mod emotes;
mod markdown;
mod media_viewer;
mod message_actions;
mod message_updates;
mod profile;
mod ui;

use composer::{
    DRAFT_SAVE_DEBOUNCE, DraftTarget, InlineEmoteOption, InlineTrigger, InlineTriggerKind,
    detect_inline_trigger, inline_emote_options, load_drafts, mention_options, parse_draft_key,
    save_drafts,
};
use emotes::{
    emote_picker_element, filter_builtin_emoji, filter_custom_emotes, valid_emote_asset_url,
    valid_emote_name,
};
use markdown::message_body_element;
use media_viewer::{ImageModal, download_error_element};
use message_actions::{MessageDelete, MessageEdit, MessageMenu, MessageThread};
use profile::ProfilePopup;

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
    const DEFAULT: Self = Self {
        accent: (150, 160, 255),
        background: (12, 14, 19),
        surface: (22, 26, 35),
        text: (236, 240, 248),
    };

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

struct EditLast;

impl EventEmitter<EditLast> for TextInput {}

struct Dismiss;

impl EventEmitter<Dismiss> for TextInput {}

struct PasteImage(Image);

impl EventEmitter<PasteImage> for TextInput {}

struct Edited;

impl EventEmitter<Edited> for TextInput {}

struct PasteFiles(ExternalPaths);

impl EventEmitter<PasteFiles> for TextInput {}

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

#[derive(Clone, Default)]
struct MultilineMetrics {
    width: Pixels,
    style: Option<gpui::TextStyle>,
    content_height: Pixels,
}

struct MultilineCaretPaint {
    caret: Point<Pixels>,
    line_height: Pixels,
    visible: bool,
}

fn multiline_line_ranges(shaped: &[gpui::WrappedLine]) -> Vec<(usize, usize)> {
    let mut ranges = Vec::new();
    let mut hard_start = 0usize;
    for line in shaped {
        let hard_len = line.text.len();
        let mut starts = vec![0usize];
        for boundary in line.wrap_boundaries() {
            if let Some(glyph) = line
                .runs()
                .get(boundary.run_ix)
                .and_then(|run| run.glyphs.get(boundary.glyph_ix))
            {
                let within = glyph.index.min(hard_len);
                if within > *starts.last().unwrap_or(&0) {
                    starts.push(within);
                }
            }
        }
        for (index, start) in starts.iter().enumerate() {
            let end = starts.get(index + 1).copied().unwrap_or(hard_len);
            ranges.push((hard_start + *start, hard_start + end));
        }
        hard_start += hard_len + 1;
    }
    if ranges.is_empty() {
        ranges.push((0, 0));
    }
    ranges
}

fn multiline_caret_point(
    shaped: &[gpui::WrappedLine],
    index: usize,
    line_height: Pixels,
) -> Point<Pixels> {
    let mut hard_start = 0usize;
    let mut y = Pixels::ZERO;
    for line in shaped {
        let hard_len = line.text.len();
        let hard_end = hard_start + hard_len;
        if index <= hard_end {
            let within = index.saturating_sub(hard_start).min(hard_len);
            if let Some(position) = line.position_for_index(within, line_height) {
                return point(position.x, y + position.y);
            }
        }
        y += line.size(line_height).height;
        hard_start = hard_end + 1;
    }
    point(Pixels::ZERO, y)
}

/// Composer input (GPUI port of the egui TextEdit usage): typing,
/// selection, Enter-to-send via [`Submit`], 8192-char limit, and optional
/// wrapping multiline composer support.
struct TextInput {
    focus: FocusHandle,
    content: String,
    cursor: usize,
    anchor: Option<usize>,
    placeholder: String,
    masked: bool,
    surface: Rgb,
    text_rgb: Rgb,
    muted: Rgb,
    accent: Rgb,
    selection: Rgb,
    outline: Rgb,
    undo_stack: Vec<(String, usize)>,
    hscroll: ScrollHandle,
    vscroll: ScrollHandle,
    metrics: Rc<RefCell<MultilineMetrics>>,
    multiline: bool,
    framed: bool,
    accepts_file_paste: bool,
    element_id: &'static str,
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
            masked: false,
            surface: default.input_bg(),
            text_rgb: default.text,
            muted: default.muted(),
            accent: default.accent,
            selection: default.selection_fill(),
            outline: default.outline(),
            undo_stack: Vec::new(),
            hscroll: ScrollHandle::new(),
            vscroll: ScrollHandle::new(),
            metrics: Rc::new(RefCell::new(MultilineMetrics::default())),
            multiline: false,
            framed: true,
            accepts_file_paste: false,
            element_id: "composer-input",
        }
    }

    fn set_frameless(&mut self) {
        self.framed = false;
    }

    fn set_multiline(&mut self) {
        self.multiline = true;
    }

    fn set_accepts_file_paste(&mut self) {
        self.accepts_file_paste = true;
    }

    fn set_element_id(&mut self, id: &'static str) {
        self.element_id = id;
    }

    fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    fn apply_palette(&mut self, palette: Palette) {
        self.surface = palette.input_bg();
        self.text_rgb = palette.text;
        self.muted = palette.muted();
        self.accent = palette.accent;
        self.selection = palette.selection_fill();
        self.outline = palette.outline();
    }

    fn value(&self) -> &str {
        &self.content
    }

    fn clear(&mut self, cx: &mut Context<Self>) {
        self.undo_stack.clear();
        self.content.clear();
        self.cursor = 0;
        self.anchor = None;
        self.vscroll.set_offset(point(Pixels::ZERO, Pixels::ZERO));
        cx.notify();
    }

    fn set_content(&mut self, content: String, placeholder: String, cx: &mut Context<Self>) {
        self.undo_stack.clear();
        self.content = content;
        self.cursor = self.content.len();
        self.anchor = None;
        self.placeholder = placeholder;
        self.vscroll.set_offset(point(Pixels::ZERO, Pixels::ZERO));
        self.keep_caret_visible(None);
        cx.notify();
    }

    fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.replace_selection(text);
        self.keep_caret_visible(None);
        cx.notify();
    }

    fn replace_range(&mut self, start: usize, end: usize, text: &str, cx: &mut Context<Self>) {
        let start = start.min(self.content.len());
        let end = end.min(self.content.len()).max(start);
        if !self.content.is_char_boundary(start) || !self.content.is_char_boundary(end) {
            return;
        }
        self.anchor = Some(start);
        self.cursor = end;
        self.replace_selection(text);
        self.keep_caret_visible(None);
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
        let normalized: String;
        let text = if self.multiline {
            if text.contains('\r') {
                normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                &normalized
            } else {
                text
            }
        } else if text.contains('\n') || text.contains('\r') {
            normalized = text.replace("\r\n", " ").replace(['\r', '\n'], " ");
            &normalized
        } else {
            text
        };
        let text: String = text.chars().take(room).collect();
        self.content.replace_range(start..end, &text);
        self.cursor = start + text.len();
        self.anchor = None;
    }

    fn keep_caret_visible(&mut self, window: Option<&Window>) {
        if !self.multiline {
            return;
        }
        if let Some(window) = window
            && let Some((caret_y, line_height, content_height)) = self.caret_extent(window)
        {
            let viewport = content_height.min(px(120.0));
            let scroll_max = (content_height - viewport).max(px(0.0));
            let current = self.vscroll.offset();
            let visible_top = -current.y;
            let visible_bottom = visible_top + viewport;
            let mut offset_y = current.y;
            if caret_y < visible_top {
                offset_y = -caret_y;
            } else if caret_y + line_height > visible_bottom {
                offset_y = -(caret_y + line_height - viewport);
            }
            offset_y = offset_y.clamp(-scroll_max, px(0.0));
            if offset_y != current.y {
                self.vscroll.set_offset(point(current.x, offset_y));
            }
            return;
        }
        if self.cursor == self.content.len() {
            self.vscroll.scroll_to_bottom();
        }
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

    fn hard_line_ranges(&self) -> Vec<(usize, usize)> {
        let mut ranges = Vec::new();
        let mut start = 0usize;
        for line in self.content.split('\n') {
            let end = start + line.len();
            ranges.push((start, end));
            start = end + 1;
        }
        if ranges.is_empty() {
            ranges.push((0, 0));
        }
        ranges
    }

    fn visual_line_ranges(&self, window: Option<&Window>) -> Vec<(usize, usize)> {
        if self.content.is_empty() {
            return vec![(0, 0)];
        }
        if let Some(window) = window
            && let Some(ranges) = self.shape_visual_lines(window)
        {
            return ranges;
        }
        self.hard_line_ranges()
    }

    fn shaped_content(&self, window: &Window) -> Option<(Vec<gpui::WrappedLine>, Pixels)> {
        let (style, width) = {
            let metrics = self.metrics.borrow();
            (metrics.style.clone()?, metrics.width)
        };
        if width <= px(0.0) {
            return None;
        }
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line_height = window.pixel_snap(
            style
                .line_height
                .to_pixels(font_size.into(), window.rem_size()),
        );
        if self.content.is_empty() {
            return Some((Vec::new(), line_height));
        }
        let runs = vec![style.to_run(self.content.len())];
        let shaped = window
            .text_system()
            .shape_text(
                self.content.clone().into(),
                font_size,
                &runs,
                Some(width),
                None,
            )
            .ok()?;
        Some((shaped.into_iter().collect(), line_height))
    }

    fn shape_visual_lines(&self, window: &Window) -> Option<Vec<(usize, usize)>> {
        let (shaped, _) = self.shaped_content(window)?;
        Some(multiline_line_ranges(&shaped))
    }

    fn caret_extent(&self, window: &Window) -> Option<(Pixels, Pixels, Pixels)> {
        let (shaped, line_height) = self.shaped_content(window)?;
        let caret_y = if self.content.is_empty() {
            Pixels::ZERO
        } else {
            multiline_caret_point(&shaped, self.cursor, line_height).y
        };
        let mut content_height = Pixels::ZERO;
        for line in &shaped {
            content_height += line.size(line_height).height;
        }
        if content_height < line_height {
            content_height = line_height;
        }
        Some((caret_y, line_height, content_height))
    }

    fn move_vertical(&mut self, window: Option<&Window>, delta: isize, extend: bool) {
        let ranges = self.visual_line_ranges(window);
        let cursor = self.cursor;
        let current = ranges
            .iter()
            .position(|&(start, end)| cursor >= start && cursor <= end)
            .unwrap_or_else(|| {
                if cursor <= ranges.first().map_or(0, |range| range.0) {
                    0
                } else {
                    ranges.len().saturating_sub(1)
                }
            });
        let target = current as isize + delta;
        if target < 0 || target >= ranges.len() as isize {
            return;
        }
        let (start, end) = ranges[current];
        let column = self.content[start..cursor.clamp(start, end)]
            .chars()
            .count();
        let (target_start, target_end) = ranges[target as usize];
        let line = &self.content[target_start..target_end];
        let byte = line
            .char_indices()
            .nth(column)
            .map(|(index, _)| index)
            .unwrap_or(line.len());
        self.move_cursor(target_start + byte, extend);
    }

    fn move_line_edge(&mut self, window: Option<&Window>, end: bool, extend: bool) {
        if !self.multiline {
            self.move_cursor(if end { self.content.len() } else { 0 }, extend);
            return;
        }
        let ranges = self.visual_line_ranges(window);
        let cursor = self.cursor;
        let current = ranges
            .iter()
            .position(|&(start, stop)| cursor >= start && cursor <= stop)
            .unwrap_or_else(|| {
                if cursor <= ranges.first().map_or(0, |range| range.0) {
                    0
                } else {
                    ranges.len().saturating_sub(1)
                }
            });
        let (start, stop) = ranges[current];
        self.move_cursor(if end { stop } else { start }, extend);
    }

    fn handle_key(
        &mut self,
        event: &KeyDownEvent,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let command = keystroke.modifiers.control || keystroke.modifiers.platform;
        let shift = keystroke.modifiers.shift;
        if keystroke.modifiers.alt && !command && matches!(key, "up" | "down") {
            cx.stop_propagation();
            return;
        }
        match key {
            "enter" => {
                if self.multiline && shift {
                    self.replace_selection("\n");
                } else {
                    cx.emit(Submit);
                }
            }
            "escape" => cx.emit(Dismiss),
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
            "up" if !command && !shift && self.content.is_empty() => cx.emit(EditLast),
            "up" if !command && self.multiline && !self.content.is_empty() => {
                self.move_vertical(window, -1, shift);
            }
            "down" if !command && self.multiline && !self.content.is_empty() => {
                self.move_vertical(window, 1, shift);
            }
            "up" if command && self.multiline => self.move_cursor(0, shift),
            "down" if command && self.multiline => {
                self.move_cursor(self.content.len(), shift);
            }
            "home" if command => self.move_cursor(0, shift),
            "end" if command => self.move_cursor(self.content.len(), shift),
            "home" => self.move_line_edge(window, false, shift),
            "end" => self.move_line_edge(window, true, shift),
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
                if let Some(item) = cx.read_from_clipboard() {
                    let pasted_files = if self.accepts_file_paste {
                        item.entries().iter().find_map(|entry| {
                            if let ClipboardEntry::ExternalPaths(paths) = entry {
                                Some(paths.clone())
                            } else {
                                None
                            }
                        })
                    } else {
                        None
                    };
                    if let Some(paths) = pasted_files {
                        cx.emit(PasteFiles(paths));
                    } else if let Some(text) = item.text() {
                        self.replace_selection(&text);
                    } else if let Some(image) = item.entries().iter().find_map(|entry| {
                        if let ClipboardEntry::Image(image) = entry {
                            Some(image.clone())
                        } else {
                            None
                        }
                    }) {
                        cx.emit(PasteImage(image));
                    }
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
        self.keep_caret_visible(window);
        cx.emit(Edited);
        cx.notify();
    }
}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let framed = self.framed;
        let element_id = self.element_id;
        let mut input = div()
            .id(element_id)
            .debug_selector(move || element_id.into())
            .track_focus(&self.focus)
            .tab_stop(true)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_key(event, Some(window), cx)
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    cx.stop_propagation();
                }),
            )
            .w_full()
            .text_size(px(15.0));
        if self.multiline {
            let line_height = px(20.0);
            let max_height = px(120.0);
            let (sel_start, sel_end) = self.selected_range();
            let mut highlights = Vec::new();
            if focused && sel_start < sel_end {
                highlights.push((
                    sel_start..sel_end,
                    HighlightStyle {
                        background_color: Some(col(self.selection)),
                        ..Default::default()
                    },
                ));
            }
            let display = if self.content.is_empty() {
                div()
                    .w_full()
                    .min_w_0()
                    .text_color(col(self.muted))
                    .child(self.placeholder.clone())
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .min_w_0()
                    .text_color(col(self.text_rgb))
                    .child(StyledText::new(self.content.clone()).with_highlights(highlights))
                    .into_any_element()
            };
            let text_for_layout = self.content.clone();
            let cursor_for_layout = self.cursor;
            let metrics = self.metrics.clone();
            let caret_accent = self.accent;
            let caret_visible = focused;
            let caret_canvas = canvas(
                move |bounds, window, _cx| {
                    let style = window.text_style().clone();
                    let font_size = style.font_size.to_pixels(window.rem_size());
                    let line_height = window.pixel_snap(
                        style
                            .line_height
                            .to_pixels(font_size.into(), window.rem_size()),
                    );
                    let mut content_height = line_height;
                    let mut caret = point(Pixels::ZERO, Pixels::ZERO);
                    if !text_for_layout.is_empty() {
                        let runs = vec![style.to_run(text_for_layout.len())];
                        if let Ok(shaped) = window.text_system().shape_text(
                            text_for_layout.clone().into(),
                            font_size,
                            &runs,
                            Some(bounds.size.width),
                            None,
                        ) {
                            let shaped: Vec<_> = shaped.into_iter().collect();
                            let mut height = Pixels::ZERO;
                            for line in &shaped {
                                height += line.size(line_height).height;
                            }
                            if height > Pixels::ZERO {
                                content_height = height;
                            }
                            caret = multiline_caret_point(&shaped, cursor_for_layout, line_height);
                        }
                    }
                    {
                        let mut state = metrics.borrow_mut();
                        state.width = bounds.size.width;
                        state.style = Some(style);
                        state.content_height = content_height;
                    }
                    MultilineCaretPaint {
                        caret,
                        line_height,
                        visible: caret_visible,
                    }
                },
                move |bounds, paint, window, _cx| {
                    if paint.visible {
                        let height = (paint.line_height - px(2.0)).max(px(12.0));
                        let origin = point(
                            bounds.origin.x + paint.caret.x,
                            bounds.origin.y + paint.caret.y + px(1.0),
                        );
                        window.paint_quad(quad(
                            Bounds {
                                origin,
                                size: size(px(1.5), height),
                            },
                            px(0.0),
                            col(caret_accent),
                            px(0.0),
                            gpui::transparent_black(),
                            Default::default(),
                        ));
                    }
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full();
            let text_area = div()
                .relative()
                .w_full()
                .min_w_0()
                .child(display)
                .child(caret_canvas);
            let viewport = div()
                .id(format!("{element_id}-viewport"))
                .flex()
                .flex_col()
                .w_full()
                .min_w_0()
                .max_h(max_height)
                .track_scroll(&self.vscroll)
                .overflow_y_scroll()
                .child(text_area);
            let metrics_for_scroll = self.metrics.clone();
            let vscroll = self.vscroll.clone();
            let scrollbar_accent = self.accent;
            let scrollbar_canvas = canvas(
                move |_bounds, _window, _cx| {},
                move |bounds, (), window, _cx| {
                    let state = metrics_for_scroll.borrow();
                    if state.content_height <= max_height || bounds.size.height <= px(0.0) {
                        return;
                    }
                    let track = f32::from(bounds.size.height);
                    let content = f32::from(state.content_height);
                    if content <= track {
                        return;
                    }
                    let thumb_height = (track * (track / content)).clamp(18.0, track);
                    let max_scroll = (content - track).max(0.0);
                    let offset = (-f32::from(vscroll.offset().y)).clamp(0.0, max_scroll);
                    let fraction = if max_scroll > 0.0 {
                        offset / max_scroll
                    } else {
                        0.0
                    };
                    let y = bounds.origin.y + px((track - thumb_height) * fraction);
                    window.paint_quad(quad(
                        Bounds {
                            origin: point(bounds.origin.x, y),
                            size: size(px(3.0), px(thumb_height)),
                        },
                        px(1.5),
                        col(scrollbar_accent),
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));
                },
            )
            .size_full();
            let scrollbar = div()
                .id(format!("{element_id}-scrollbar"))
                .debug_selector(move || format!("{element_id}-scrollbar"))
                .absolute()
                .top_0()
                .right(px(2.0))
                .w(px(3.0))
                .h_full()
                .child(scrollbar_canvas);
            let viewport_wrap = div()
                .relative()
                .w_full()
                .min_w_0()
                .child(viewport)
                .child(scrollbar);
            input = input.flex().flex_col().min_w_0().line_height(line_height);
            if framed {
                input = input
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(col(if focused { self.accent } else { self.outline }))
                    .bg(col(self.surface))
                    .px_3()
                    .py_2();
            }
            input.child(viewport_wrap)
        } else {
            let (sel_start, sel_end) = self.selected_range();
            let mut segments: Vec<gpui::AnyElement> = Vec::new();
            if self.content.is_empty() {
                if focused {
                    segments.push(
                        div()
                            .w(px(1.0))
                            .h(px(18.0))
                            .bg(col(self.accent))
                            .into_any_element(),
                    );
                }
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
                    if focused && a == self.cursor {
                        segments.push(
                            div()
                                .w(px(1.0))
                                .h(px(18.0))
                                .bg(col(self.accent))
                                .into_any_element(),
                        );
                    }
                    if a < b {
                        let selected = focused && a >= sel_start && a < sel_end;
                        let text = if self.masked {
                            "\u{2022}".repeat(self.content[a..b].chars().count())
                        } else {
                            self.content[a..b].to_owned()
                        };
                        let run = div().text_color(col(self.text_rgb)).child(text);
                        segments.push(if selected {
                            run.bg(col(self.selection)).into_any_element()
                        } else {
                            run.into_any_element()
                        });
                    }
                }
                if focused && self.cursor == self.content.len() {
                    segments.push(
                        div()
                            .w(px(1.0))
                            .h(px(18.0))
                            .bg(col(self.accent))
                            .into_any_element(),
                    );
                }
            }
            input = input
                .flex()
                .flex_row()
                .items_center()
                .track_scroll(&self.hscroll)
                .overflow_x_scroll();
            if framed {
                input = input
                    .rounded(px(9.0))
                    .border_1()
                    .border_color(col(if focused { self.accent } else { self.outline }))
                    .bg(col(self.surface))
                    .px_3()
                    .py_2();
            } else {
                input = input.h(px(20.0));
            }
            input.child(div().flex().flex_row().items_center().children(segments))
        }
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
    DirectOpen,
    DirectList,
    DirectHistory {
        conversation_id: String,
        read_id: u64,
    },
    MigrationHistory {
        conversation_id: String,
    },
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

struct PendingAttachmentDisplay {
    id: String,
    name: String,
    size: u64,
    status: String,
    failed: bool,
    can_retry: bool,
    can_cancel: bool,
}

enum SendStatus {
    Uploading,
    Pending(Instant),
    Unconfirmed,
    Failed(String),
}

struct PendingSend {
    id: String,
    channel_id: String,
    body: String,
    reply_to_id: Option<i64>,
    mentions: Vec<String>,
    attachments: Vec<PendingAttachment>,
    status: SendStatus,
}

struct DirectPending {
    id: String,
    conversation_id: String,
    body: String,
    reply_to_id: Option<i64>,
    attachments: Vec<PendingAttachment>,
    status: SendStatus,
}

struct ActiveAudio {
    key: String,
    paused: bool,
    control: Box<dyn media::AudioControl>,
}

struct VideoPlayback {
    temp: media::TempVideoFile,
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

fn capture_unread_divider<'a>(
    messages: impl Iterator<Item = (i64, &'a str)>,
    self_id: &str,
    marker: Option<i64>,
) -> Option<i64> {
    messages
        .filter(|(id, author_id)| *author_id != self_id && marker.is_none_or(|read| *id > read))
        .map(|(id, _)| id)
        .min()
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
    visit_read_marker: Option<i64>,
    visit_unread_captured: bool,
    unread_divider: Option<i64>,
    unseen_count: usize,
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
            visit_read_marker: None,
            visit_unread_captured: false,
            unread_divider: None,
            unseen_count: 0,
        }
    }

    fn begin_visit(&mut self, read_marker: Option<i64>) {
        self.visit_read_marker = read_marker;
        self.visit_unread_captured = false;
        self.unread_divider = None;
        self.unseen_count = 0;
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
    pending: Vec<DirectPending>,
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
            pending: Vec::new(),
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
    visit_read_marker: Option<i64>,
    visit_unread_captured: bool,
    unread_divider: Option<i64>,
    unseen_count: usize,
}

impl Conversation {
    fn begin_visit(&mut self, read_marker: Option<i64>) {
        self.visit_read_marker = read_marker;
        self.visit_unread_captured = false;
        self.unread_divider = None;
        self.unseen_count = 0;
    }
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

struct ShellState {
    servers: Vec<ShellServer>,
    selected: Option<usize>,
    loaded: bool,
    profile_error: Option<ProfileError>,
    worker_stopped: bool,
    show_join: bool,
    joining: bool,
    join_mode: JoinMode,
    join_error: Option<String>,
    focus_join: Option<JoinField>,
    focus_upgrade: Option<UpgradeField>,
    join_origin: Entity<TextInput>,
    join_invite: Entity<TextInput>,
    join_display_name: Entity<TextInput>,
    join_username: Entity<TextInput>,
    join_reset_token: Entity<TextInput>,
    join_password: Entity<TextInput>,
    remember_me: bool,
    plaintext_credentials: Vec<Origin>,
    account_checked_origin: Option<Origin>,
    upgrade_origin: Option<Origin>,
    upgrade_error: Option<String>,
    upgrade_username: Entity<TextInput>,
    upgrade_password: Entity<TextInput>,
    display_name_input: Entity<TextInput>,
    display_name_origin: Option<Origin>,
    display_name_error: Option<String>,
    focus_display_name: bool,
    admin_origin: Option<Origin>,
    admin_members: Vec<Membership>,
    admin_token: Option<String>,
    admin_error: Option<String>,
    admin_attachment_error: Option<String>,
    admin_attachment_notice: Option<String>,
    admin_attachment_limits_for: Option<Origin>,
    admin_attachment_saved_request: bool,
    attachment_upload_limit: Entity<TextInput>,
    attachment_storage_limit: Entity<TextInput>,
    admin_emote_name: Entity<TextInput>,
    admin_emote_file: Option<(String, Vec<u8>)>,
    admin_emote_picking: bool,
    admin_emote_busy: Option<Origin>,
    admin_emote_error: Option<String>,
    admin_emote_notice: Option<String>,
    admin_emote_delete_confirm: Option<String>,
    admin_denied_origin: Option<Origin>,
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
    quick_switcher_input: Entity<TextInput>,
    quick_switcher_open: bool,
    quick_switcher_selected: usize,
    focus_quick_switcher: bool,
    quick_switcher_return_focus: Option<FocusHandle>,
    quick_switcher_scroll: ScrollHandle,
    read_marker_rollbacks: HashMap<String, ReadMarkerRollback>,
    conversation_menu: Option<ConversationMenu>,
    drafts: HashMap<String, String>,
    draft_save_due: Option<Instant>,
    draft_observed: Option<(Option<String>, String)>,
    pending_drafts: HashMap<String, (String, String)>,
    inline_autocomplete: Option<InlineAutocomplete>,
    focus_composer: bool,
    voice: VoiceBar,
    call_devices: Option<(String, String)>,
    show_settings: bool,
    settings_section: SettingsSection,
    settings_focus: FocusHandle,
    settings_return_focus: Option<FocusHandle>,
    settings_scroll: ScrollHandle,
    focus_settings: bool,
    sign_out_confirm: Option<Origin>,
    sign_out_pending: Option<Origin>,
    sign_out_error: Option<(Origin, String)>,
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
    video_opener: fn(&std::path::Path) -> Result<media::OpenVideo, String>,
    highlight_message: Option<i64>,
    dm_filter: Option<Origin>,
    dm_view: bool,
    dm_picker_open: bool,
    member_gains: HashMap<String, f32>,
    gain_open: Option<(Origin, String)>,
    gain_error: Option<Origin>,
    update_config: Option<update::UpdateConfig>,
    update_status: UpdateUi,
    update_auto_checked: bool,
    update_serial: u64,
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
        let member_gains = Profile::new(profile_dir.clone())
            .load_member_gains()
            .unwrap_or_default();
        let (update_config, update_status) = match update::config() {
            Ok(Some(config)) => (Some(config), UpdateUi::Idle),
            Ok(None) => (None, UpdateUi::Disabled),
            Err(error) => (None, UpdateUi::Failed(error)),
        };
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
        let input = |cx: &mut Context<Self>, masked: bool, placeholder: &str| {
            cx.new(|cx| {
                let mut input = TextInput::new(cx);
                input.masked = masked;
                input.placeholder = placeholder.to_owned();
                input
            })
        };
        let join_origin = input(cx, false, "https://voice.example.com");
        let join_invite = input(cx, true, "");
        let join_display_name = input(cx, false, "");
        let join_username = input(cx, false, "");
        let join_reset_token = input(cx, true, "");
        let join_password = input(cx, true, "");
        let upgrade_username = input(cx, false, "");
        let upgrade_password = input(cx, true, "");
        let display_name_input = input(cx, false, "Display name");
        let theme_accent = input(cx, false, "#rrggbb");
        let theme_background = input(cx, false, "#rrggbb");
        let theme_surface = input(cx, false, "#rrggbb");
        let theme_text = input(cx, false, "#rrggbb");
        let attachment_upload_limit = input(cx, false, "Upload limit (MiB)");
        let attachment_storage_limit = input(cx, false, "Storage limit (MiB)");
        let admin_emote_name = input(cx, false, "e.g. party");
        admin_emote_name.update(cx, |input, _cx| {
            input.set_element_id("admin-emote-name-input")
        });
        let emote_search = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.set_frameless();
            input.set_element_id("emote-search-input");
            input.placeholder = "Search emotes".into();
            input
        });
        let quick_switcher_input = cx.new(|cx| {
            let mut input = TextInput::new(cx);
            input.set_frameless();
            input.set_element_id("quick-switcher-input");
            input.placeholder = "Jump to server, channel, or DM".into();
            input
        });
        cx.subscribe(&quick_switcher_input, |this, _input, _: &Submit, cx| {
            this.select_quick_switcher_current(cx);
        })
        .detach();
        cx.subscribe(&quick_switcher_input, |this, _input, _: &Edited, cx| {
            this.quick_switcher_selected = 0;
            this.quick_switcher_scroll
                .set_offset(point(px(0.0), px(0.0)));
            cx.notify();
        })
        .detach();
        cx.observe(&quick_switcher_input, |this, _input, cx| {
            if this.quick_switcher_open {
                cx.notify();
            }
        })
        .detach();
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
        cx.observe(&admin_emote_name, |_this, _input, cx| {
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
        let mut state = Self {
            servers: Vec::new(),
            selected: None,
            loaded: false,
            profile_error: None,
            worker_stopped: false,
            show_join: false,
            joining: false,
            join_mode: JoinMode::Join,
            join_error: None,
            focus_join: None,
            focus_upgrade: None,
            join_origin,
            join_invite,
            join_display_name,
            join_username,
            join_reset_token,
            join_password,
            remember_me: true,
            plaintext_credentials: Vec::new(),
            account_checked_origin: None,
            upgrade_origin: None,
            upgrade_error: None,
            upgrade_username,
            upgrade_password,
            display_name_input,
            display_name_origin: None,
            display_name_error: None,
            focus_display_name: false,
            admin_origin: None,
            admin_members: Vec::new(),
            admin_token: None,
            admin_error: None,
            admin_attachment_error: None,
            admin_attachment_notice: None,
            admin_attachment_limits_for: None,
            admin_attachment_saved_request: false,
            attachment_upload_limit,
            attachment_storage_limit,
            admin_emote_name,
            admin_emote_file: None,
            admin_emote_picking: false,
            admin_emote_busy: None,
            admin_emote_error: None,
            admin_emote_notice: None,
            admin_emote_delete_confirm: None,
            admin_denied_origin: None,
            form_palette: Palette::DEFAULT,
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
            quick_switcher_input,
            quick_switcher_open: false,
            quick_switcher_selected: 0,
            focus_quick_switcher: false,
            quick_switcher_return_focus: None,
            quick_switcher_scroll: ScrollHandle::new(),
            read_marker_rollbacks: HashMap::new(),
            conversation_menu: None,
            drafts,
            draft_save_due: None,
            draft_observed: None,
            pending_drafts: HashMap::new(),
            inline_autocomplete: None,
            focus_composer: false,
            voice: VoiceBar::default(),
            call_devices: None,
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
            dm_filter: None,
            dm_view: open_dms,
            dm_picker_open: false,
            member_gains,
            gain_open: None,
            gain_error: None,
            update_config,
            update_status,
            update_auto_checked: false,
            update_serial: 0,
            composer_non_empty: false,
        };
        state.sync_theme_form(cx);
        state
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

    fn apply_update_and_restart(
        &mut self,
        available: update::AvailableUpdate,
        staged: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.voice.target().is_some() {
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

    fn update_panel(&mut self, palette: Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let version = update::current_version();
        let in_call = self.voice.target().is_some();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .pt_3()
            .border_t_1()
            .border_color(col(palette.outline()))
            .child(
                div()
                    .font_weight(gpui::FontWeight::BOLD)
                    .child("Application updates"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child(format!("Voice {version}")),
            );
        let check_button = |label: &'static str, cx: &mut Context<ShellState>| {
            ui::button(palette, "update-check", label, ui::ButtonKind::Secondary).on_click(
                cx.listener(|this, _ev, _w, cx| {
                    this.start_update_check(cx);
                }),
            )
        };
        match &self.update_status {
            UpdateUi::Disabled => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Automatic updates are not configured for this build."),
                );
            }
            UpdateUi::Idle => {
                if self.update_config.is_some() {
                    panel = panel.child(check_button("Check for updates", cx));
                }
            }
            UpdateUi::UpToDate => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(format!("Voice {version} is up to date.")),
                );
                if self.update_config.is_some() {
                    panel = panel.child(check_button("Check for updates", cx));
                }
            }
            UpdateUi::Checking => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Checking for updates…"),
                );
            }
            UpdateUi::Downloading(available) => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(format!("Downloading Voice {}…", available.version)),
                );
            }
            UpdateUi::Ready { update, staged } => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .child(format!("Voice {} is ready to install.", update.version)),
                );
                if !update.notes.trim().is_empty() {
                    let notes: String = update.notes.trim().chars().take(400).collect();
                    panel = panel.child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child(notes),
                    );
                }
                if in_call {
                    panel = panel.child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child("Leave your voice call before restarting."),
                    );
                }
                let update = update.clone();
                let staged = staged.clone();
                panel = panel.child(
                    ui::button(
                        palette,
                        "update-restart",
                        "Restart to update",
                        ui::ButtonKind::Primary,
                    )
                    .when(in_call, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.apply_update_and_restart(update.clone(), staged.clone(), cx);
                    })),
                );
            }
            UpdateUi::Restarting => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Restarting Voice…"),
                );
            }
            UpdateUi::Failed(error) => {
                panel = panel.child(
                    div()
                        .text_sm()
                        .text_color(col((219, 105, 105)))
                        .child(error.clone()),
                );
                if self.update_config.is_some() {
                    panel = panel.child(check_button("Try again", cx));
                }
            }
        }
        panel.into_any_element()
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

    fn remove_pending_draft_for_send(&mut self, send_id: &str) -> bool {
        let Some(key) = self
            .pending_drafts
            .iter()
            .find(|(_, (pending_id, _))| pending_id == send_id)
            .map(|(key, _)| key.clone())
        else {
            return false;
        };
        self.pending_drafts.remove(&key);
        true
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

    fn clear_confirmed_drafts(&mut self, send_ids: &[String], cx: &mut Context<Self>) {
        let current_key = self.draft_key_for_active();
        let current = self.composer.read(cx).content.clone();
        let mut changed = false;
        for send_id in send_ids {
            let Some(key) = self
                .pending_drafts
                .iter()
                .find(|(_, (pending_id, _))| pending_id == send_id)
                .map(|(key, _)| key.clone())
            else {
                continue;
            };
            let (_, body) = self.pending_drafts.remove(&key).unwrap();
            let active_same = current_key.as_deref() == Some(key.as_str());
            let still_draft = if active_same {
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

    fn mark_dm_read(&mut self, index: usize, conversation_id: &str, message_id: Option<i64>) {
        let Some(message_id) = message_id else {
            return;
        };
        if self.selected != Some(index) {
            return;
        }
        if !self.servers[index]
            .chat
            .direct
            .open
            .as_ref()
            .is_some_and(|open| open.conversation_id == conversation_id)
        {
            return;
        }
        self.send_direct_mark_read(index, conversation_id, Some(message_id));
    }

    fn mark_channel_read(&mut self, index: usize, channel_id: &str, message_id: Option<i64>) {
        let Some(message_id) = message_id else {
            return;
        };
        if self.selected != Some(index) || self.dm_view {
            return;
        }
        let selected_here = self.servers[index].chat.direct.open.is_none()
            && self.servers[index]
                .chat
                .conversation
                .as_ref()
                .is_some_and(|conversation| conversation.channel_id == channel_id);
        if selected_here {
            self.send_channel_mark_read(index, channel_id, Some(message_id));
        }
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

    fn note_selected_channel_message(&mut self, index: usize, channel_id: &str, message_id: i64) {
        if self.selected != Some(index) || self.dm_view {
            return;
        }
        if self.servers[index].chat.direct.open.is_none()
            && self.servers[index]
                .chat
                .conversation
                .as_ref()
                .is_some_and(|conversation| conversation.channel_id == channel_id)
        {
            self.mark_channel_read(index, channel_id, Some(message_id));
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

    fn cancel_pending_attachment(
        &mut self,
        index: usize,
        send_id: &str,
        attachment_id: &str,
        direct: bool,
        cx: &mut Context<Self>,
    ) {
        let mut dispatch = false;
        let mut remove_item = false;
        if direct {
            let Some(position) = self.servers[index]
                .chat
                .direct
                .pending
                .iter()
                .position(|item| item.id == send_id)
            else {
                return;
            };
            let item = &mut self.servers[index].chat.direct.pending[position];
            item.attachments
                .retain(|attachment| attachment.id != attachment_id);
            if item.attachments.is_empty() {
                if item.body.trim().is_empty() {
                    remove_item = true;
                } else if !matches!(
                    item.status,
                    SendStatus::Pending(_) | SendStatus::Unconfirmed
                ) {
                    item.status = SendStatus::Uploading;
                    dispatch = true;
                }
            } else if item
                .attachments
                .iter()
                .all(|attachment| attachment.uploaded.is_some())
            {
                if !matches!(
                    item.status,
                    SendStatus::Pending(_) | SendStatus::Unconfirmed
                ) {
                    dispatch = true;
                }
            } else if matches!(item.status, SendStatus::Failed(_))
                && item
                    .attachments
                    .iter()
                    .all(|attachment| attachment.failed.is_none())
            {
                item.status = SendStatus::Uploading;
            }
            if remove_item {
                self.servers[index].chat.direct.pending.remove(position);
            }
        } else {
            let Some(position) = self.servers[index]
                .chat
                .pending
                .iter()
                .position(|item| item.id == send_id)
            else {
                return;
            };
            let item = &mut self.servers[index].chat.pending[position];
            item.attachments
                .retain(|attachment| attachment.id != attachment_id);
            if item.attachments.is_empty() {
                if item.body.trim().is_empty() {
                    remove_item = true;
                } else if !matches!(
                    item.status,
                    SendStatus::Pending(_) | SendStatus::Unconfirmed
                ) {
                    item.status = SendStatus::Uploading;
                    dispatch = true;
                }
            } else if item
                .attachments
                .iter()
                .all(|attachment| attachment.uploaded.is_some())
            {
                if !matches!(
                    item.status,
                    SendStatus::Pending(_) | SendStatus::Unconfirmed
                ) {
                    dispatch = true;
                }
            } else if matches!(item.status, SendStatus::Failed(_))
                && item
                    .attachments
                    .iter()
                    .all(|attachment| attachment.failed.is_none())
            {
                item.status = SendStatus::Uploading;
            }
            if remove_item {
                self.servers[index].chat.pending.remove(position);
            }
        }
        if dispatch {
            self.dispatch_pending(index, send_id, direct);
        }
        cx.notify();
    }

    fn retry_pending_attachment(
        &mut self,
        index: usize,
        send_id: &str,
        attachment_id: &str,
        direct: bool,
        cx: &mut Context<Self>,
    ) {
        let target_available = if direct {
            self.servers[index]
                .chat
                .direct
                .pending
                .iter()
                .find(|item| item.id == send_id)
                .is_some_and(|item| self.pending_direct_available(index, &item.conversation_id))
        } else {
            self.servers[index]
                .chat
                .pending
                .iter()
                .find(|item| item.id == send_id)
                .is_some_and(|item| self.pending_channel_available(index, &item.channel_id))
        };
        if !target_available {
            return;
        }
        let origin = self.servers[index].origin.clone();
        let target = if direct {
            let Some(item) = self.servers[index]
                .chat
                .direct
                .pending
                .iter_mut()
                .find(|item| item.id == send_id)
            else {
                return;
            };
            let Some(attachment) = item
                .attachments
                .iter_mut()
                .find(|attachment| attachment.id == attachment_id)
            else {
                return;
            };
            if attachment.failed.is_none() || attachment.uploaded.is_some() || attachment.uploading
            {
                return;
            }
            attachment.failed = None;
            attachment.uploading = true;
            item.status = SendStatus::Uploading;
            (
                UploadTarget::Direct(item.conversation_id.clone()),
                (
                    attachment.id.clone(),
                    attachment.name.clone(),
                    attachment.content_type.clone(),
                    attachment.bytes.clone(),
                ),
            )
        } else {
            let Some(item) = self.servers[index]
                .chat
                .pending
                .iter_mut()
                .find(|item| item.id == send_id)
            else {
                return;
            };
            let Some(attachment) = item
                .attachments
                .iter_mut()
                .find(|attachment| attachment.id == attachment_id)
            else {
                return;
            };
            if attachment.failed.is_none() || attachment.uploaded.is_some() || attachment.uploading
            {
                return;
            }
            attachment.failed = None;
            attachment.uploading = true;
            item.status = SendStatus::Uploading;
            (
                UploadTarget::Channel(item.channel_id.clone()),
                (
                    attachment.id.clone(),
                    attachment.name.clone(),
                    attachment.content_type.clone(),
                    attachment.bytes.clone(),
                ),
            )
        };
        let (target, (client_id, name, content_type, bytes)) = target;
        if self
            .commands
            .send(Command::UploadAttachment {
                origin,
                client_id: client_id.clone(),
                target,
                name,
                content_type,
                bytes,
            })
            .is_err()
        {
            if let Some((attachments, status)) =
                self.pending_attachments_mut(index, send_id, direct)
            {
                if let Some(attachment) = attachments.iter_mut().find(|item| item.id == client_id) {
                    attachment.uploading = false;
                    attachment.failed = Some("The background worker stopped.".to_owned());
                }
                *status = SendStatus::Failed("The background worker stopped.".to_owned());
            }
        }
        cx.notify();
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
            match (self.video_opener)(&path) {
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

    fn jump_to_reply(&mut self, index: usize, target_id: i64) -> bool {
        if !self.message_is_loaded(index, target_id) {
            return false;
        }
        self.highlight_message = Some(target_id);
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
            *existing = conversation;
        } else {
            list.push(conversation);
        }
        Self::sort_direct_conversations(list);
        self.refresh_direct_last_deadlines(index, Instant::now());
        self.refresh_open_visit_markers(index);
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
        let mut open = DirectChat::new(conversation_id.clone());
        open.begin_visit(read_marker);
        self.servers[index].chat.direct.open = Some(open);
        self.dm_picker_open = false;
        self.servers[index].chat.direct.warning = None;
        self.prune_media_state();
        if self.selected == Some(index)
            && let Some(last) = conversation.last_message.as_ref()
            && conversation
                .last_read_message_id
                .is_none_or(|read| last.id > read)
        {
            self.mark_dm_read(index, &conversation_id, Some(last.id));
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

    fn quick_switcher_filtered(&self, query: &str) -> Vec<QuickSwitcherEntry> {
        let query = query.trim().to_lowercase();
        self.quick_switcher_entries()
            .into_iter()
            .filter(|entry| query.is_empty() || entry.label.to_lowercase().contains(&query))
            .collect()
    }

    fn open_quick_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.quick_switcher_open {
            return;
        }
        if self.show_settings {
            self.dismiss_settings();
            self.quick_switcher_return_focus = None;
        } else {
            self.quick_switcher_return_focus = window.focused(cx);
        }
        self.quick_switcher_open = true;
        self.quick_switcher_selected = 0;
        self.conversation_menu = None;
        self.message_menu = None;
        self.profile_popup = None;
        self.quick_switcher_scroll
            .set_offset(point(px(0.0), px(0.0)));
        self.quick_switcher_input
            .update(cx, |input, cx| input.clear(cx));
        self.focus_quick_switcher = true;
        cx.notify();
    }

    fn close_quick_switcher(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.quick_switcher_open {
            return;
        }
        let return_focus = self.quick_switcher_return_focus.take();
        self.quick_switcher_open = false;
        self.quick_switcher_selected = 0;
        self.quick_switcher_input
            .update(cx, |input, cx| input.clear(cx));
        if let Some(handle) = return_focus {
            window.focus(&handle, cx);
        } else {
            self.focus_composer = true;
        }
        cx.notify();
    }

    fn dismiss_quick_switcher(&mut self, cx: &mut Context<Self>) {
        if !self.quick_switcher_open {
            return;
        }
        self.quick_switcher_open = false;
        self.quick_switcher_selected = 0;
        self.quick_switcher_return_focus = None;
        self.quick_switcher_input
            .update(cx, |input, cx| input.clear(cx));
        cx.notify();
    }

    fn select_quick_switcher_current(&mut self, cx: &mut Context<Self>) {
        if !self.quick_switcher_open {
            return;
        }
        let query = self.quick_switcher_input.read(cx).value().to_owned();
        let entries = self.quick_switcher_filtered(&query);
        let Some(index) = (!entries.is_empty()).then(|| {
            self.quick_switcher_selected
                .min(entries.len().saturating_sub(1))
        }) else {
            self.dismiss_quick_switcher(cx);
            self.dismiss_settings();
            self.focus_composer = true;
            cx.notify();
            return;
        };
        self.select_quick_switcher_entry(index, cx);
    }

    fn select_quick_switcher_entry(&mut self, selected: usize, cx: &mut Context<Self>) {
        let query = self.quick_switcher_input.read(cx).value().to_owned();
        let entries = self.quick_switcher_filtered(&query);
        let Some(entry) = entries.get(selected).cloned() else {
            self.dismiss_quick_switcher(cx);
            self.dismiss_settings();
            self.focus_composer = true;
            cx.notify();
            return;
        };
        self.quick_switcher_open = false;
        self.quick_switcher_selected = 0;
        self.quick_switcher_return_focus = None;
        self.dismiss_settings();
        self.quick_switcher_input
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
        if !self.quick_switcher_open {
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
            let query = self.quick_switcher_input.read(cx).value().to_owned();
            let count = self.quick_switcher_filtered(&query).len();
            if count > 0 {
                let delta = if key == "up" { -1 } else { 1 };
                self.quick_switcher_selected = ((self.quick_switcher_selected as isize + delta)
                    .rem_euclid(count as isize))
                    as usize;
                self.quick_switcher_scroll
                    .scroll_to_item(self.quick_switcher_selected);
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
        self.switch_server(index, cx);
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

    fn retry_direct_pending(&mut self, index: usize, send_id: &str) {
        let available = self.servers[index]
            .chat
            .direct
            .pending
            .iter()
            .find(|item| item.id == send_id)
            .is_some_and(|item| self.pending_direct_available(index, &item.conversation_id));
        if !available {
            return;
        }
        if let Some((conversation_id, body)) = self.servers[index]
            .chat
            .direct
            .pending
            .iter()
            .find(|item| item.id == send_id)
            .map(|item| (item.conversation_id.clone(), item.body.clone()))
            .filter(|(_, body)| !body.is_empty())
        {
            let key = Self::dm_draft_key(&self.servers[index].origin, &conversation_id);
            self.pending_drafts.insert(key, (send_id.to_owned(), body));
            self.schedule_draft_save();
        }
        let all_uploaded = self.servers[index]
            .chat
            .direct
            .pending
            .iter()
            .find(|item| item.id == send_id)
            .is_some_and(|item| {
                item.attachments
                    .iter()
                    .all(|attachment| attachment.uploaded.is_some())
            });
        if !all_uploaded {
            self.spawn_pending_uploads(index, send_id, true);
            return;
        }
        self.dispatch_pending(index, send_id, true);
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
            .filter(|item| {
                !matches!(item.status, SendStatus::Pending(_) | SendStatus::Uploading)
                    && item
                        .attachments
                        .iter()
                        .all(|attachment| attachment.uploaded.is_some())
            })
            .map(|item| item.id.clone())
            .chain(
                server
                    .chat
                    .direct
                    .pending
                    .iter()
                    .filter(|item| {
                        !matches!(item.status, SendStatus::Pending(_) | SendStatus::Uploading)
                            && item
                                .attachments
                                .iter()
                                .all(|attachment| attachment.uploaded.is_some())
                    })
                    .map(|item| item.id.clone()),
            )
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
        let mut conversation = Conversation {
            channel_id,
            ..Conversation::default()
        };
        conversation.begin_visit(read_marker);
        self.servers[index].chat.conversation = Some(conversation);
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
        let mut conversation = Conversation {
            channel_id: channel_id.clone(),
            ..Conversation::default()
        };
        conversation.begin_visit(read_marker);
        self.servers[index].chat.conversation = Some(conversation);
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

    fn spawn_pending_uploads(&mut self, index: usize, send_id: &str, direct: bool) {
        let origin = self.servers[index].origin.clone();
        let mut requests: Vec<(String, String, String, Vec<u8>)> = Vec::new();
        let mut ready = false;
        let target: UploadTarget;
        if direct {
            let Some(item) = self.servers[index]
                .chat
                .direct
                .pending
                .iter_mut()
                .find(|item| item.id == send_id)
            else {
                return;
            };
            target = UploadTarget::Direct(item.conversation_id.clone());
            if item.attachments.is_empty()
                || item
                    .attachments
                    .iter()
                    .all(|attachment| attachment.uploaded.is_some())
            {
                ready = true;
            } else {
                item.status = SendStatus::Uploading;
                for attachment in &mut item.attachments {
                    if attachment.uploaded.is_none() && !attachment.uploading {
                        attachment.uploading = true;
                        attachment.failed = None;
                        requests.push((
                            attachment.id.clone(),
                            attachment.name.clone(),
                            attachment.content_type.clone(),
                            attachment.bytes.clone(),
                        ));
                    }
                }
            }
        } else {
            let Some(item) = self.servers[index]
                .chat
                .pending
                .iter_mut()
                .find(|item| item.id == send_id)
            else {
                return;
            };
            target = UploadTarget::Channel(item.channel_id.clone());
            if item.attachments.is_empty()
                || item
                    .attachments
                    .iter()
                    .all(|attachment| attachment.uploaded.is_some())
            {
                ready = true;
            } else {
                item.status = SendStatus::Uploading;
                for attachment in &mut item.attachments {
                    if attachment.uploaded.is_none() && !attachment.uploading {
                        attachment.uploading = true;
                        attachment.failed = None;
                        requests.push((
                            attachment.id.clone(),
                            attachment.name.clone(),
                            attachment.content_type.clone(),
                            attachment.bytes.clone(),
                        ));
                    }
                }
            }
        }
        if ready {
            self.dispatch_pending(index, send_id, direct);
            return;
        }
        for (client_id, name, content_type, bytes) in requests {
            if self
                .commands
                .send(Command::UploadAttachment {
                    origin: origin.clone(),
                    client_id: client_id.clone(),
                    target: target.clone(),
                    name,
                    content_type,
                    bytes,
                })
                .is_err()
            {
                if let Some((attachments, status)) =
                    self.pending_attachments_mut(index, send_id, direct)
                {
                    if let Some(attachment) =
                        attachments.iter_mut().find(|item| item.id == client_id)
                    {
                        attachment.uploading = false;
                        attachment.failed = Some("The background worker stopped.".to_owned());
                    }
                    *status = SendStatus::Failed("The background worker stopped.".to_owned());
                }
                return;
            }
        }
    }

    fn pending_channel_available(&self, index: usize, channel_id: &str) -> bool {
        let Some(server) = self.servers.get(index) else {
            return false;
        };
        server
            .channels
            .iter()
            .find(|channel| channel.id == channel_id)
            .map_or(server.channels.is_empty(), |channel| !channel.archived)
    }

    fn pending_direct_available(&self, index: usize, conversation_id: &str) -> bool {
        let Some(server) = self.servers.get(index) else {
            return false;
        };
        if !server.chat.direct.list_loaded {
            return true;
        }
        server
            .chat
            .direct
            .conversations
            .iter()
            .find(|conversation| conversation.id == conversation_id)
            .is_some_and(|conversation| conversation.available)
    }

    fn pending_attachments_mut(
        &mut self,
        index: usize,
        send_id: &str,
        direct: bool,
    ) -> Option<(&mut Vec<PendingAttachment>, &mut SendStatus)> {
        if direct {
            let item = self.servers[index]
                .chat
                .direct
                .pending
                .iter_mut()
                .find(|item| item.id == send_id)?;
            Some((&mut item.attachments, &mut item.status))
        } else {
            let item = self.servers[index]
                .chat
                .pending
                .iter_mut()
                .find(|item| item.id == send_id)?;
            Some((&mut item.attachments, &mut item.status))
        }
    }

    fn dispatch_pending(&mut self, index: usize, send_id: &str, direct: bool) {
        let Conn::Online(epoch) = self.servers[index].chat.connection else {
            if let Some((_, status)) = self.pending_attachments_mut(index, send_id, direct) {
                *status = SendStatus::Unconfirmed;
            }
            return;
        };
        let (target_available, blocked_message) = if direct {
            let Some(item) = self.servers[index]
                .chat
                .direct
                .pending
                .iter()
                .find(|item| item.id == send_id)
            else {
                return;
            };
            (
                self.pending_direct_available(index, &item.conversation_id),
                "This direct conversation is no longer available.",
            )
        } else {
            let Some(item) = self.servers[index]
                .chat
                .pending
                .iter()
                .find(|item| item.id == send_id)
            else {
                return;
            };
            (
                self.pending_channel_available(index, &item.channel_id),
                "This channel is archived and cannot receive messages.",
            )
        };
        if !target_available {
            if let Some((_, status)) = self.pending_attachments_mut(index, send_id, direct) {
                *status = SendStatus::Failed(blocked_message.to_owned());
            }
            return;
        }
        let origin = self.servers[index].origin.clone();
        let generation = self.servers[index].generation;
        let request = if direct {
            let Some(item) = self.servers[index]
                .chat
                .direct
                .pending
                .iter_mut()
                .find(|item| item.id == send_id)
            else {
                return;
            };
            if !item
                .attachments
                .iter()
                .all(|attachment| attachment.uploaded.is_some())
            {
                return;
            }
            item.status = SendStatus::Pending(Instant::now() + CONFIRM_TIMEOUT);
            TextRequest::DirectSend {
                conversation_id: item.conversation_id.clone(),
                send_id: item.id.clone(),
                body: item.body.clone(),
                reply_to_id: item.reply_to_id,
                attachments: item
                    .attachments
                    .iter()
                    .filter_map(|attachment| {
                        attachment.uploaded.as_ref().map(|draft| draft.id.clone())
                    })
                    .collect(),
            }
        } else {
            let Some(item) = self.servers[index]
                .chat
                .pending
                .iter_mut()
                .find(|item| item.id == send_id)
            else {
                return;
            };
            if !item
                .attachments
                .iter()
                .all(|attachment| attachment.uploaded.is_some())
            {
                return;
            }
            item.status = SendStatus::Pending(Instant::now() + CONFIRM_TIMEOUT);
            TextRequest::Send {
                channel_id: item.channel_id.clone(),
                send_id: item.id.clone(),
                body: item.body.clone(),
                reply_to_id: item.reply_to_id,
                mentions: item.mentions.clone(),
                attachments: item
                    .attachments
                    .iter()
                    .filter_map(|attachment| {
                        attachment.uploaded.as_ref().map(|draft| draft.id.clone())
                    })
                    .collect(),
            }
        };
        if self
            .commands
            .send(Command::Text(
                origin,
                generation,
                text::Command::Request { epoch, request },
            ))
            .is_err()
        {
            if let Some((_, status)) = self.pending_attachments_mut(index, send_id, direct) {
                *status = SendStatus::Failed("The background worker stopped.".to_owned());
            }
        }
    }

    fn apply_attachment_uploaded(
        &mut self,
        index: usize,
        client_id: &str,
        result: Result<AttachmentDraft, AttachmentError>,
        cx: &mut Context<Self>,
    ) {
        let update = |attachments: &mut [PendingAttachment], status: &mut SendStatus| -> bool {
            let Some(attachment) = attachments.iter_mut().find(|item| item.id == client_id) else {
                return false;
            };
            attachment.uploading = false;
            match result {
                Ok(draft) => {
                    attachment.uploaded = Some(draft);
                    attachment.bytes.clear();
                    attachment.failed = None;
                }
                Err(error) => {
                    let message = error.message().to_owned();
                    attachment.failed = Some(message.clone());
                    *status = SendStatus::Failed(message);
                    return false;
                }
            }
            let ready = attachments
                .iter()
                .all(|attachment| attachment.uploaded.is_some());
            if !ready
                && let Some(error) = attachments
                    .iter()
                    .find_map(|attachment| attachment.failed.clone())
            {
                *status = SendStatus::Failed(error);
            }
            ready
        };
        let channel_pos = self.servers[index].chat.pending.iter().position(|item| {
            item.attachments
                .iter()
                .any(|attachment| attachment.id == client_id)
        });
        if let Some(position) = channel_pos {
            let (send_id, ready) = {
                let item = &mut self.servers[index].chat.pending[position];
                let ready = update(&mut item.attachments, &mut item.status);
                (item.id.clone(), ready)
            };
            if ready {
                self.dispatch_pending(index, &send_id, false);
            }
            cx.notify();
            return;
        }
        let direct_pos = self.servers[index]
            .chat
            .direct
            .pending
            .iter()
            .position(|item| {
                item.attachments
                    .iter()
                    .any(|attachment| attachment.id == client_id)
            });
        if let Some(position) = direct_pos {
            let (send_id, ready) = {
                let item = &mut self.servers[index].chat.direct.pending[position];
                let ready = update(&mut item.attachments, &mut item.status);
                (item.id.clone(), ready)
            };
            if ready {
                self.dispatch_pending(index, &send_id, true);
            }
            cx.notify();
        }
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
                            media::TempVideoFile::create(&bytes, &media_type)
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
                            Ok(temp) => match (state.video_opener)(temp.path()) {
                                Ok(launch) => {
                                    state
                                        .video_playbacks
                                        .insert(task_key.clone(), VideoPlayback { temp, launch });
                                    state.media_errors.remove(&task_key);
                                }
                                Err(message) => {
                                    state.media_errors.insert(task_key.clone(), message);
                                }
                            },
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
        if self.servers[index].chat.direct.open.is_some() {
            if !self.direct_available(index) {
                return;
            }
            let (epoch, conversation_id, origin, generation) = {
                let server = &self.servers[index];
                let Conn::Online(epoch) = server.chat.connection else {
                    return;
                };
                let Some(open) = server.chat.direct.open.as_ref() else {
                    return;
                };
                (
                    epoch,
                    open.conversation_id.clone(),
                    server.origin.clone(),
                    server.generation,
                )
            };
            let reply_to_id = self.pending_reply.take().map(|reply| reply.id);
            self.pending_mentions.clear();
            self.mention_picker_open = false;
            self.emote_picker_open = false;
            let staged = std::mem::take(&mut self.staged_attachments);
            let attachments: Vec<PendingAttachment> = staged
                .into_iter()
                .map(PendingAttachment::from_staged)
                .collect();
            let has_attachments = !attachments.is_empty();
            let item = DirectPending {
                id: Uuid::new_v4().to_string(),
                conversation_id: conversation_id.clone(),
                body: body.clone(),
                reply_to_id,
                attachments,
                status: if has_attachments {
                    SendStatus::Uploading
                } else {
                    SendStatus::Pending(Instant::now() + CONFIRM_TIMEOUT)
                },
            };
            let send_id = item.id.clone();
            if !body.is_empty()
                && let Some(key) = self.draft_key_for_active()
            {
                self.pending_drafts
                    .insert(key, (send_id.clone(), body.clone()));
            }
            self.inline_autocomplete = None;
            if !has_attachments {
                let _ = self.commands.send(Command::Text(
                    origin,
                    generation,
                    text::Command::Request {
                        epoch,
                        request: TextRequest::DirectSend {
                            conversation_id,
                            send_id: item.id.clone(),
                            body,
                            reply_to_id,
                            attachments: Vec::new(),
                        },
                    },
                ));
            }
            if let Some(open) = self.servers[index].chat.direct.open.as_mut() {
                open.scroll.scroll_to_bottom();
            }
            self.servers[index].chat.direct.pending.push(item);
            if has_attachments {
                self.spawn_pending_uploads(index, &send_id, true);
            }
            self.servers[index].chat.direct.warning = None;
            self.attachment_error = None;
            let composer = self.composer.clone();
            composer.update(cx, |input, cx| {
                let placeholder = input.placeholder.clone();
                input.set_content(String::new(), placeholder, cx);
            });
            self.focus_composer = true;
            cx.notify();
            return;
        }
        if self.servers[index].selected_channel_archived() {
            return;
        }
        let (epoch, origin, generation, channel_id) = {
            let server = &self.servers[index];
            let Conn::Online(epoch) = server.chat.connection else {
                return;
            };
            let Some(conversation) = &server.chat.conversation else {
                return;
            };
            (
                epoch,
                server.origin.clone(),
                server.generation,
                conversation.channel_id.clone(),
            )
        };
        let reply_to_id = self.pending_reply.take().map(|reply| reply.id);
        let mentions: Vec<String> = self
            .pending_mentions
            .drain(..)
            .map(|chip| chip.id)
            .collect();
        self.mention_picker_open = false;
        self.emote_picker_open = false;
        let staged = std::mem::take(&mut self.staged_attachments);
        let attachments: Vec<PendingAttachment> = staged
            .into_iter()
            .map(PendingAttachment::from_staged)
            .collect();
        let has_attachments = !attachments.is_empty();
        let item = PendingSend {
            id: Uuid::new_v4().to_string(),
            channel_id: channel_id.clone(),
            body: body.clone(),
            reply_to_id,
            mentions: mentions.clone(),
            attachments,
            status: if has_attachments {
                SendStatus::Uploading
            } else {
                SendStatus::Pending(Instant::now() + CONFIRM_TIMEOUT)
            },
        };
        let send_id = item.id.clone();
        if !body.is_empty()
            && let Some(key) = self.draft_key_for_active()
        {
            self.pending_drafts
                .insert(key, (send_id.clone(), body.clone()));
        }
        self.inline_autocomplete = None;
        if !has_attachments {
            let _ = self.commands.send(Command::Text(
                origin,
                generation,
                text::Command::Request {
                    epoch,
                    request: TextRequest::Send {
                        channel_id,
                        send_id: item.id.clone(),
                        body,
                        reply_to_id,
                        mentions,
                        attachments: Vec::new(),
                    },
                },
            ));
        }
        self.servers[index].chat.pending.push(item);
        if has_attachments {
            self.spawn_pending_uploads(index, &send_id, false);
        }
        self.attachment_error = None;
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
        let available = self.servers[index]
            .chat
            .pending
            .iter()
            .find(|item| item.id == send_id)
            .is_some_and(|item| self.pending_channel_available(index, &item.channel_id));
        if !available {
            return;
        }
        if let Some((channel_id, body)) = self.servers[index]
            .chat
            .pending
            .iter()
            .find(|item| item.id == send_id)
            .map(|item| (item.channel_id.clone(), item.body.clone()))
            .filter(|(_, body)| !body.is_empty())
        {
            let key = Self::draft_key(&self.servers[index].origin, &channel_id);
            self.pending_drafts.insert(key, (send_id.to_owned(), body));
            self.schedule_draft_save();
        }
        let all_uploaded = self.servers[index]
            .chat
            .pending
            .iter()
            .find(|item| item.id == send_id)
            .is_some_and(|item| {
                item.attachments
                    .iter()
                    .all(|attachment| attachment.uploaded.is_some())
            });
        if !all_uploaded {
            self.spawn_pending_uploads(index, send_id, false);
            return;
        }
        self.dispatch_pending(index, send_id, false);
    }

    fn expire_pending_all(&mut self) -> bool {
        let now = Instant::now();
        let mut changed = self.fail_unconfirmed_mutations(None, now);
        for index in 0..self.servers.len() {
            let mut expired = self.prune_expired_chat_messages(index, now);
            let server = &mut self.servers[index];
            for item in &mut server.chat.pending {
                if let SendStatus::Pending(deadline) = item.status
                    && now >= deadline
                {
                    item.status = SendStatus::Unconfirmed;
                    expired = true;
                }
            }
            for item in &mut server.chat.direct.pending {
                if let SendStatus::Pending(deadline) = item.status
                    && now >= deadline
                {
                    item.status = SendStatus::Unconfirmed;
                    expired = true;
                }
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

    fn refresh_open_visit_markers(&mut self, index: usize) {
        let channel_id = self.servers[index]
            .chat
            .conversation
            .as_ref()
            .filter(|conversation| !conversation.visit_unread_captured)
            .map(|conversation| conversation.channel_id.clone());
        if let Some(channel_id) = channel_id {
            let marker = self.servers[index]
                .chat
                .channel_summaries
                .get(&channel_id)
                .and_then(|summary| summary.last_read_message_id);
            if let Some(conversation) = self.servers[index]
                .chat
                .conversation
                .as_mut()
                .filter(|conversation| conversation.channel_id == channel_id)
            {
                conversation.visit_read_marker = marker;
            }
        }
    }

    fn note_scrolled(&mut self, index: usize) {
        if self.selected != Some(index) {
            return;
        }
        if let Some(open) = self.servers[index].chat.direct.open.as_mut() {
            let at_bottom = open.scroll.offset().y <= -open.scroll.max_offset().y + px(2.0);
            if at_bottom {
                open.unseen_count = 0;
            }
            return;
        }
        let at_bottom = self.at_bottom(index);
        if at_bottom && let Some(conversation) = self.servers[index].chat.conversation.as_mut() {
            conversation.unseen_count = 0;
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
            open.unseen_count = 0;
        } else if let Some(conversation) = self.servers[index].chat.conversation.as_mut() {
            conversation.unseen_count = 0;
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
                if own || was_bottom {
                    c.unseen_count = 0;
                } else if channel_visible {
                    c.unseen_count += 1;
                }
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
                    let mut next = Conversation {
                        channel_id,
                        ..Conversation::default()
                    };
                    next.begin_visit(channel_read_marker);
                    *conversation = next;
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
                    let mut next = DirectChat::new(std::mem::take(&mut open.conversation_id));
                    next.begin_visit(direct_read_marker);
                    *open = next;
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
                server.chat.connection = Conn::Offline(message.to_owned());
                server.chat.voice_presence = None;
                server.chat.online_members = None;
                server.chat.expected.clear();
                server.chat.typing_peers.clear();
                server.chat.typing_sent = None;
                if let Some(conversation) = &mut server.chat.conversation {
                    conversation.awaiting = None;
                }
                for item in &mut server.chat.pending {
                    if matches!(item.status, SendStatus::Pending(_)) {
                        item.status = SendStatus::Unconfirmed;
                    }
                }
                server.chat.direct.list_awaiting = false;
                server.chat.direct.opening = None;
                if let Some(open) = &mut server.chat.direct.open {
                    open.awaiting = None;
                }
                for item in &mut server.chat.direct.pending {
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
                        if !reveal_older {
                            conversation.messages.clear();
                        }
                        conversation
                            .messages
                            .extend(messages.into_iter().map(|m| (m.id, m.into())));
                        if !reveal_older && !conversation.visit_unread_captured {
                            conversation.unread_divider = capture_unread_divider(
                                conversation.messages.values().map(|visible| {
                                    (visible.message.id, visible.message.author_id.as_str())
                                }),
                                &self_id,
                                conversation.visit_read_marker,
                            );
                            conversation.visit_unread_captured = true;
                        }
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
                    self.mark_channel_read(index, &channel_id, read_id);
                }
            }
            TextEvent::Message { message } => {
                let channel_id = message.channel_id.clone();
                let message_id = message.id;
                self.insert_message(index, message);
                self.note_selected_channel_message(index, &channel_id, message_id);
            }
            TextEvent::Accepted { send_id, message } => {
                let cleared_send_id = send_id.clone();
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
                    let channel_id = message.channel_id.clone();
                    let message_id = message.id;
                    self.insert_message(index, message);
                    self.note_selected_channel_message(index, &channel_id, message_id);
                }
                self.clear_confirmed_drafts(&[cleared_send_id], cx);
            }
            TextEvent::Reconciled { confirmed } => {
                self.servers[index].chat.expected.pop_front();
                let confirmed_ids = confirmed.clone();
                let confirmed: std::collections::HashSet<&str> =
                    confirmed.iter().map(String::as_str).collect();
                self.servers[index]
                    .chat
                    .pending
                    .retain(|item| !confirmed.contains(item.id.as_str()));
                self.servers[index]
                    .chat
                    .direct
                    .pending
                    .retain(|item| !confirmed.contains(item.id.as_str()));
                self.clear_confirmed_drafts(&confirmed_ids, cx);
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
                } else if let Some(item) = self.servers[index]
                    .chat
                    .direct
                    .pending
                    .iter_mut()
                    .find(|item| item.id == id)
                {
                    item.status = SendStatus::Failed(message);
                }
                if self.remove_pending_draft_for_send(&id) {
                    self.schedule_draft_save();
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
                None => {}
            },
            TextEvent::Channels { channels } => {
                let changed = self.set_channels(index, channels, cx);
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
                self.refresh_open_visit_markers(index);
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
                self.refresh_open_visit_markers(index);
            }
            TextEvent::ChannelActivity {
                channel_id,
                message_id,
                mentions_caller,
                unread_count,
                mention_count,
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
                self.note_selected_channel_message(index, &channel_id, message_id);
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
                self.prune_direct_drafts(&origin, &conversations);
                let read_target = {
                    let server = &mut self.servers[index];
                    server.chat.direct.list_awaiting = false;
                    server.chat.direct.list_loaded = true;
                    server.chat.direct.list_error = None;
                    server.chat.direct.conversations = conversations;
                    Self::sort_direct_conversations(&mut server.chat.direct.conversations);
                    server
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
                        .and_then(|conversation| {
                            (conversation.unread_count > 0)
                                .then(|| conversation.last_message.as_ref())
                                .flatten()
                                .map(|message| (conversation.id.clone(), message.id))
                        })
                };
                self.refresh_direct_last_deadlines(index, Instant::now());
                self.refresh_open_visit_markers(index);
                let open_conversation = self.servers[index]
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .filter(|open| !open.visit_unread_captured)
                    .map(|open| open.conversation_id.clone());
                if let Some(conversation_id) = open_conversation {
                    let marker = self.servers[index]
                        .chat
                        .direct
                        .conversations
                        .iter()
                        .find(|conversation| conversation.id == conversation_id)
                        .and_then(|conversation| conversation.last_read_message_id);
                    if let Some(open) = self.servers[index]
                        .chat
                        .direct
                        .open
                        .as_mut()
                        .filter(|open| open.conversation_id == conversation_id)
                    {
                        open.visit_read_marker = marker;
                    }
                }
                self.prune_message_actions();
                if self.selected == Some(index)
                    && let Some((conversation_id, message_id)) = read_target
                {
                    self.mark_dm_read(index, &conversation_id, Some(message_id));
                }
                self.migrate_dm_reads(index);
            }
            TextEvent::DirectConversationUpdated { conversation } => {
                let origin = self.servers[index].origin.clone();
                let conversation_id = conversation.id.clone();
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
                self.upsert_direct_conversation(index, conversation);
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
                    let newest = messages.last().map(|message| {
                        (
                            message.id,
                            message.author_id.clone(),
                            message.sent_at_unix_ms,
                        )
                    });
                    if latest {
                        let first = messages.first().map(|message| message.id);
                        let overlaps = messages.is_empty()
                            || messages.iter().any(|message| {
                                open.messages.contains_key(&message.id) || message.id <= before_max
                            });
                        if !open.loaded {
                            open.messages.clear();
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
                    if latest && !open.visit_unread_captured {
                        open.unread_divider = capture_unread_divider(
                            open.messages.values().map(|visible| {
                                (visible.message.id, visible.message.author_id.as_str())
                            }),
                            &self_id,
                            open.visit_read_marker,
                        );
                        open.visit_unread_captured = true;
                    }
                    if latest {
                        if let Some((id, author_id, _)) = newest {
                            if id > before_max && (author_id == self_id || was_bottom) {
                                open.scroll.scroll_to_bottom();
                            }
                            latest_message_id = Some(id);
                        }
                    }
                    true
                };
                if matched {
                    self.prune_message_actions();
                    self.servers[index].chat.direct.warning = None;
                    if self.selected == Some(index) && before.is_none() {
                        self.mark_dm_read(index, &conversation_id, latest_message_id);
                        self.migrate_dm_from_open_history(index, &conversation_id);
                    }
                    self.prune_media_state();
                }
            }
            TextEvent::DirectAccepted { send_id, message } => {
                let cleared_send_id = send_id.clone();
                let removed = self.servers[index]
                    .chat
                    .direct
                    .pending
                    .iter()
                    .position(|item| item.id == send_id)
                    .map(|pos| self.servers[index].chat.direct.pending.remove(pos));
                let open_id = self.servers[index]
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .map(|open| open.conversation_id.clone());
                if let Some(item) = &removed
                    && message.is_none()
                    && open_id.as_deref() == Some(item.conversation_id.as_str())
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
                        .filter(|open| open.conversation_id == conversation_id && open.loaded)
                    {
                        let was_bottom =
                            open.scroll.offset().y <= -open.scroll.max_offset().y + px(2.0);
                        let own = message.author_id == self_id;
                        open.messages
                            .insert(message.id, DirectVisible::from(message));
                        if own || was_bottom {
                            open.scroll.scroll_to_bottom();
                            open.unseen_count = 0;
                        } else if visible {
                            open.unseen_count += 1;
                        }
                        inserted = true;
                    }
                    if inserted {
                        self.servers[index].chat.typing_peers.remove(&author_id);
                    }
                    if inserted && self.selected == Some(index) {
                        self.mark_dm_read(index, &conversation_id, Some(message_id));
                    }
                }
                self.clear_confirmed_drafts(&[cleared_send_id], cx);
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

    fn palette(&self) -> Palette {
        if self.show_join {
            return Palette::DEFAULT;
        }
        self.selected
            .and_then(|index| self.servers.get(index))
            .map(|server| resolve_palette(server.theme.as_ref()))
            .unwrap_or(Palette::DEFAULT)
    }

    fn upsert_home(&mut self, origin: Origin, ready: ReadyServer, cx: &mut Context<Self>) -> usize {
        if self.admin_denied_origin.as_ref() == Some(&origin) {
            self.admin_denied_origin = None;
        }
        let generation = ready.generation;
        let Home {
            server_name,
            membership,
            members,
            channels,
            server_icon,
            theme,
            upload_max_bytes,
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
        self.leave_dm_view(cx);
        self.show_join = true;
        self.dismiss_settings();
        self.stop_device_tests();
        if self.join_error.is_none() && !self.joining {
            self.focus_join = Some(JoinField::Origin);
        }
        cx.notify();
    }

    fn reset_join_form(&mut self, cx: &mut Context<Self>) {
        self.joining = false;
        self.join_mode = JoinMode::Join;
        self.join_error = None;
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
        self.join_error = Some(message.into());
        self.focus_join = Some(field);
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
        self.admin_attachment_error = None;
        self.admin_attachment_notice = None;
        let sent = self
            .commands
            .send(Command::Admin(
                origin,
                AdminAction::SetAttachmentLimits(AttachmentSettings {
                    upload_max_bytes: upload,
                    storage_max_bytes: storage,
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
                || self.admin_error.is_some()
                || self.admin_attachment_error.is_some()
            {
                self.admin_origin = None;
                self.admin_members.clear();
                self.admin_token = None;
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
            self.admin_error = None;
            self.admin_attachment_error = None;
            self.admin_attachment_notice = None;
            self.admin_attachment_limits_for = None;
            self.admin_attachment_saved_request = false;
            self.attachment_upload_limit
                .update(cx, |input, cx| input.clear(cx));
            self.attachment_storage_limit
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
            if admin_should.is_some() {
                let _ = self
                    .commands
                    .send(Command::Admin(origin.clone(), AdminAction::Members));
                let _ = self.commands.send(Command::Admin(
                    origin.clone(),
                    AdminAction::AttachmentLimits,
                ));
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

    fn sync_form_palette(&mut self, palette: Palette, cx: &mut Context<Self>) {
        if self.form_palette == palette {
            return;
        }
        self.form_palette = palette;
        for entity in [
            &self.join_origin,
            &self.join_invite,
            &self.join_display_name,
            &self.join_username,
            &self.join_reset_token,
            &self.join_password,
            &self.upgrade_username,
            &self.upgrade_password,
            &self.display_name_input,
            &self.theme_accent,
            &self.theme_background,
            &self.theme_surface,
            &self.theme_text,
            &self.admin_emote_name,
            &self.emote_search,
            &self.quick_switcher_input,
        ] {
            entity.update(cx, |input, _cx| input.apply_palette(palette));
        }
    }

    fn remove_unrecognized(&mut self, origin: &Origin, cx: &mut Context<Self>) {
        self.voice.membership_ended(origin);
        let Some(index) = self.servers.iter().position(|s| &s.origin == origin) else {
            return;
        };
        self.servers.remove(index);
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
                    self.join_error = Some(ApiError::MembershipUnknown.message().to_owned());
                    self.focus_join = Some(JoinField::Invite);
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

    fn dismiss_settings(&mut self) {
        let was_open = self.show_settings;
        self.show_settings = false;
        if was_open {
            self.stop_device_tests();
        }
        self.settings_return_focus = None;
        self.focus_settings = false;
        self.sign_out_confirm = None;
        self.sign_out_error = None;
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

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_settings {
            self.close_settings(window, cx);
            return;
        }
        if self.quick_switcher_open {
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
        if self.tick_count % 20 == 0 {
            for index in 0..self.servers.len() {
                if matches!(self.servers[index].chat.connection, Conn::Online(_)) {
                    self.request_direct_list(index);
                }
            }
            if let Some(index) = self.selected
                && matches!(self.servers[index].chat.connection, Conn::Online(_))
                && self.servers[index].chat.direct.open.is_some()
            {
                self.read_direct(index, None);
            }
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
            // egui replaces the form with a loading view while joining.
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .bg(col(palette.surface))
                .text_color(col(palette.text))
                .child(div().p_6().child("Joining server…"));
        }
        let tab = |label: &'static str, target: JoinMode, cx: &mut Context<ShellState>| {
            div()
                .id(format!("join-tab-{label}"))
                .cursor_pointer()
                .border_1()
                .border_color(col(palette.outline()))
                .rounded_md()
                .px_3()
                .py_1()
                .when(mode == target, |this| {
                    this.bg(col(palette.selection_fill()))
                })
                .text_color(col(palette.text))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    if this.join_mode != target {
                        this.join_mode = target;
                        this.join_error = None;
                        cx.notify();
                    }
                }))
                .child(label)
        };
        let field = |label: &'static str, input: &Entity<TextInput>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(label),
                )
                .child(input.clone())
        };
        let mut content = div().flex().flex_col().gap_2().w_full().max_w(px(560.0));
        content = content
            .child(div().text_xl().child(match mode {
                JoinMode::Join => "Join a server",
                JoinMode::SignIn => "Sign in",
                JoinMode::ResetPassword => "Reset password",
            }))
            .child(div().text_color(col(palette.muted())).child(match mode {
                JoinMode::Join => "Use the server address and invite code from your host.",
                JoinMode::SignIn => "Use your username and password for this server.",
                JoinMode::ResetPassword => {
                    "Use your username, reset token from your administrator, and a new password."
                }
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .gap_2()
                    .child(tab("Sign in", JoinMode::SignIn, cx))
                    .child(tab("Join with an invite", JoinMode::Join, cx))
                    .child(tab("Reset password", JoinMode::ResetPassword, cx)),
            )
            .child(field("Server address", &self.join_origin));
        if mode == JoinMode::Join {
            content = content
                .child(field("Invite code", &self.join_invite))
                .child(field("Display name", &self.join_display_name));
        }
        content = content.child(field("Username", &self.join_username));
        if mode == JoinMode::ResetPassword {
            content = content.child(field("Reset token", &self.join_reset_token));
        }
        content = content.child(field(
            if mode == JoinMode::ResetPassword {
                "New password"
            } else {
                "Password"
            },
            &self.join_password,
        ));
        if let Some(error) = &self.join_error {
            content = content.child(
                div()
                    .text_sm()
                    .text_color(col((219, 105, 105)))
                    .child(error.clone()),
            );
        }
        let submit_label = match mode {
            JoinMode::Join => "Join server",
            JoinMode::SignIn => "Sign in",
            JoinMode::ResetPassword => "Reset password",
        };
        content = content.child(
            div()
                .id("join-submit")
                .cursor_pointer()
                .rounded_md()
                .w(px(180.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(col(palette.selection_fill()))
                .border_1()
                .border_color(col(palette.outline()))
                .text_color(col(palette.text))
                .px_3()
                .py_2()
                .on_click(cx.listener(|this, _ev, _w, cx| {
                    this.submit_join(cx);
                }))
                .child(submit_label),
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
                    .id("join-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_row()
                    .justify_center()
                    .p_6()
                    .child(content),
            )
    }

    fn audio_panel(&mut self, palette: Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let in_call = self.voice.target().is_some();
        let label = |text: &'static str| ui::section_label(palette.muted(), text).px_0().pt_0();
        let mut content = div()
            .id("settings-audio")
            .debug_selector(|| "settings-audio".into())
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Audio settings"),
            )
            .child(div().text_sm().text_color(col(palette.muted())).child(
                "Device selections apply on the next call. Settings are saved on this device.",
            ));
        if self.audio_load_failed {
            content = content.child(
                div()
                    .id("audio-load-error")
                    .debug_selector(|| "audio-load-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child("Saved audio settings could not be read; defaults are in use."),
            );
        }
        if self.audio_save_failed {
            content = content.child(
                div()
                    .id("audio-save-error")
                    .debug_selector(|| "audio-save-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child("Could not save audio settings on this device."),
            );
        }
        let lists = self.device_lists.clone().unwrap_or(DeviceLists {
            inputs: Vec::new(),
            outputs: Vec::new(),
            default_input: None,
            default_output: None,
        });
        let devices = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Devices"))
            .child(div().text_sm().child("Microphone"))
            .children(device_rows(
                true,
                &self.audio_settings.input,
                &lists.inputs,
                palette,
                cx,
            ))
            .child(div().text_sm().child("Playback device"))
            .children(device_rows(
                false,
                &self.audio_settings.output,
                &lists.outputs,
                palette,
                cx,
            ));
        content = content.child(devices);

        let noise_on = self.audio_settings.noise_suppression;
        let noise = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Noise suppression"))
            .child(
                div()
                    .id("noise-toggle")
                    .debug_selector(|| "noise-toggle".into())
                    .role(gpui::Role::CheckBox)
                    .aria_label("Noise suppression")
                    .aria_toggled(if noise_on {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .rounded(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .focus(|this| this.bg(col(palette.hover())))
                    .child(
                        div()
                            .size(px(18.0))
                            .border_1()
                            .border_color(col(palette.outline()))
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(col(palette.accent_text()))
                            .when(noise_on, |this| this.child("✓")),
                    )
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.audio_settings.noise_suppression =
                            !this.audio_settings.noise_suppression;
                        this.apply_audio_settings(cx);
                    })),
            )
            .child(div().text_sm().text_color(col(palette.muted())).child(
                "Reduce steady background noise in outgoing microphone audio. Applies immediately.",
            ));
        content = content.child(noise);

        let mut tests = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Device tests"));
        if in_call {
            tests = tests.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Available outside a call."),
            );
        }
        let mic_on = self.mic_test.is_some();
        tests = tests.child(
            ui::focusable_button(
                palette,
                "mic-test-toggle",
                if mic_on {
                    "Stop microphone test"
                } else {
                    "Test microphone"
                },
                ui::ButtonKind::Secondary,
            )
            .when(in_call, |this| ui::disabled(this, palette))
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.toggle_mic_test(cx);
            })),
        );
        if self.mic_level_rx.is_some() {
            let level = self.mic_level.clamp(0.0, 1.0);
            tests = tests.child(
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
            tests = tests.child(
                div()
                    .id("mic-test-error")
                    .debug_selector(|| "mic-test-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if !in_call {
            if let Some(test_state) = self.mic_test.as_ref().map(|t| t.sample_state()) {
                let recording = test_state == SampleState::Recording;
                let playing = self.test_playback.is_some();
                tests = tests.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Compare the same 3-second sample. It stays on this device and is discarded when the test closes."),
                );
                tests = tests.child(
                    ui::focusable_button(
                        palette,
                        "record-sample-btn",
                        "Record sample",
                        ui::ButtonKind::Secondary,
                    )
                    .when(playing || recording, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        if this.test_playback.is_none()
                            && this
                                .mic_test
                                .as_ref()
                                .is_some_and(|t| t.sample_state() != SampleState::Recording)
                        {
                            if let Some(test) = &this.mic_test {
                                test.record();
                            }
                            cx.notify();
                        }
                    })),
                );
                if recording {
                    tests = tests.child(div().child("Recording…"));
                } else if test_state == SampleState::Ready {
                    tests = tests.child(
                        div()
                            .flex()
                            .flex_row()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "play-raw-btn",
                                    "Play without suppression",
                                    ui::ButtonKind::Secondary,
                                )
                                .when(playing, |this| ui::disabled(this, palette))
                                .on_click(cx.listener(
                                    |this, _ev, _w, cx| {
                                        if this.test_playback.is_some() {
                                            return;
                                        }
                                        this.playback_error = None;
                                        let result = this.mic_test.as_ref().map(|test| {
                                            test.play_sample(&this.audio_settings.output, false)
                                        });
                                        match result {
                                            Some(Ok(handle)) => this.test_playback = Some(handle),
                                            Some(Err(error)) => this.playback_error = Some(error),
                                            None => {}
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "play-suppressed-btn",
                                    "Play with suppression",
                                    ui::ButtonKind::Secondary,
                                )
                                .when(playing, |this| ui::disabled(this, palette))
                                .on_click(cx.listener(
                                    |this, _ev, _w, cx| {
                                        if this.test_playback.is_some() {
                                            return;
                                        }
                                        this.playback_error = None;
                                        let result = this.mic_test.as_ref().map(|test| {
                                            test.play_sample(&this.audio_settings.output, true)
                                        });
                                        match result {
                                            Some(Ok(handle)) => this.test_playback = Some(handle),
                                            Some(Err(error)) => this.playback_error = Some(error),
                                            None => {}
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
                }
            }
            let playing = self.test_playback.is_some();
            let recording = self
                .mic_test
                .as_ref()
                .is_some_and(|t| t.sample_state() == SampleState::Recording);
            tests = tests.child(
                ui::focusable_button(
                    palette,
                    "test-speakers-btn",
                    "Test speakers",
                    ui::ButtonKind::Secondary,
                )
                .when(playing || recording, |this| ui::disabled(this, palette))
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
                })),
            );
            if playing {
                tests = tests.child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().child("Playing local audio…"))
                        .child(
                            ui::focusable_button(
                                palette,
                                "stop-playback-btn",
                                "Stop playback",
                                ui::ButtonKind::Secondary,
                            )
                            .on_click(cx.listener(
                                |this, _ev, _w, cx| {
                                    this.test_playback = None;
                                    cx.notify();
                                },
                            )),
                        ),
                );
            }
            if let Some(error) = &self.playback_error {
                tests = tests.child(
                    div()
                        .id("playback-error")
                        .debug_selector(|| "playback-error".into())
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(error.clone()),
                );
            }
        }
        content = content.child(tests);

        if in_call {
            let mut active = div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .rounded(px(12.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
                .p_4()
                .child(label("In use now"));
            if let Some((input, output)) = &self.call_devices {
                active = active
                    .child(format!("Microphone: {input}"))
                    .child(format!("Playback: {output}"));
            }
            content = content.child(active);
        }
        content.into_any_element()
    }

    fn notifications_panel(
        &mut self,
        palette: Palette,
        _cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        div()
            .id("settings-notifications")
            .debug_selector(|| "settings-notifications".into())
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Notifications"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Desktop notification preferences"),
            )
            .child(
                div()
                    .id("notifications-pending")
                    .debug_selector(|| "notifications-pending".into())
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.window_fill()))
                    .p_4()
                    .text_sm()
                    .text_color(col(palette.secondary_text()))
                    .child("Per-server notification levels, mention and direct-message alerts, and unread badges will appear here."),
            )
            .into_any_element()
    }

    fn shortcuts_panel(&self, palette: Palette) -> gpui::AnyElement {
        let primary = if cfg!(target_os = "macos") {
            "Cmd"
        } else {
            "Ctrl"
        };
        let shortcuts = [
            (format!("{primary}+K"), "Open quick switcher"),
            (format!("{primary}+,"), "Open settings"),
            ("Alt+Shift+Down".to_owned(), "Next unread conversation"),
            ("Alt+Shift+Up".to_owned(), "Previous unread conversation"),
            (
                "Enter".to_owned(),
                "Send message / open selected switcher result",
            ),
            ("Shift+Enter".to_owned(), "Insert a new line"),
            ("Up / Down".to_owned(), "Move picker or switcher selection"),
            (
                "Right click".to_owned(),
                "Mark a channel or direct message read/unread",
            ),
            ("Esc".to_owned(), "Close the topmost menu or overlay"),
        ];
        let mut panel = div()
            .id("settings-shortcuts")
            .debug_selector(|| "settings-shortcuts".into())
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .child(
                div()
                    .text_lg()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child("Keyboard shortcuts"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Global shortcuts work from anywhere; navigation shortcuts do not fire while you are typing in a field."),
            );
        for (keys, action) in shortcuts {
            panel = panel.child(
                div()
                    .id(format!("shortcut-row-{}", action.replace(' ', "-")))
                    .aria_label(format!("{keys}: {action}"))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.window_fill()))
                    .px_3()
                    .py_2()
                    .child(
                        div()
                            .min_w(px(138.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(col(palette.outline()))
                            .bg(col(palette.input_bg()))
                            .px_2()
                            .py_1()
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(col(palette.text))
                            .child(keys),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .text_color(col(palette.secondary_text()))
                            .child(action),
                    ),
            );
        }
        panel.into_any_element()
    }

    fn render_settings_dialog(
        &mut self,
        palette: Palette,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.show_settings {
            return None;
        }
        self.account_ensure(cx);
        let selected_is_admin = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| server.membership.as_ref())
            .is_some_and(|membership| membership.is_admin);
        let mut section = self.settings_section;
        if section == SettingsSection::Server && !selected_is_admin {
            section = SettingsSection::Account;
        }
        let nav_button =
            |label: &'static str, target: SettingsSection, cx: &mut Context<ShellState>| {
                let active = section == target;
                div()
                    .id(format!("settings-tab-{label}"))
                    .debug_selector(move || format!("settings-tab-{label}"))
                    .role(gpui::Role::Button)
                    .aria_label(label)
                    .aria_selected(active)
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .rounded(px(8.0))
                    .border_1()
                    .px_3()
                    .py_2()
                    .text_sm()
                    .font_weight(if active {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .when(active, |this| {
                        this.bg(col(palette.selection_fill()))
                            .border_color(col(palette.accent))
                            .text_color(col(palette.text))
                    })
                    .when(!active, |this| {
                        this.border_color(col(palette.hairline()))
                            .text_color(col(palette.secondary_text()))
                            .hover(|style| {
                                style
                                    .bg(col(palette.hover()))
                                    .border_color(col(palette.outline()))
                                    .text_color(col(palette.text))
                            })
                    })
                    .focus(|this| this.border_color(col(palette.accent)))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        if this.settings_section != target {
                            if this.settings_section == SettingsSection::Audio {
                                this.stop_device_tests();
                            }
                            this.settings_section = target;
                            this.settings_scroll
                                .set_offset(gpui::point(px(0.0), px(0.0)));
                            this.sign_out_confirm = None;
                            this.sign_out_error = None;
                            this.admin_remove_confirm = None;
                            cx.notify();
                        }
                    }))
                    .child(label)
            };
        let mut nav = div().flex().gap_1().p_3();
        nav = if compact {
            nav.flex_row()
                .flex_wrap()
                .items_center()
                .w_full()
                .border_b_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
        } else {
            nav.flex_col()
                .flex_none()
                .w(px(188.0))
                .border_r_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
        };
        nav = nav
            .child(nav_button("Account", SettingsSection::Account, cx))
            .child(nav_button("Audio", SettingsSection::Audio, cx))
            .child(nav_button(
                "Notifications",
                SettingsSection::Notifications,
                cx,
            ))
            .child(nav_button("Shortcuts", SettingsSection::Shortcuts, cx));
        if selected_is_admin {
            nav = nav.child(nav_button("Server", SettingsSection::Server, cx));
        }

        let mut content = div()
            .id("settings-content")
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .max_w(px(640.0));
        content = match section {
            SettingsSection::Account => content
                .child(self.account_panel(palette, cx))
                .child(self.update_panel(palette, cx)),
            SettingsSection::Audio => content.child(self.audio_panel(palette, cx)),
            SettingsSection::Notifications => content.child(self.notifications_panel(palette, cx)),
            SettingsSection::Shortcuts => content.child(self.shortcuts_panel(palette)),
            SettingsSection::Server => content.child(self.server_panel(palette, cx)),
        };
        let scroll = div()
            .id("settings-scroll")
            .debug_selector(|| "settings-scroll".into())
            .flex()
            .flex_col()
            .items_center()
            .flex_1()
            .min_h_0()
            .track_scroll(&self.settings_scroll)
            .overflow_y_scroll()
            .p_5()
            .child(content);
        let body = if compact {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(nav)
                .child(scroll)
        } else {
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_h_0()
                .child(nav)
                .child(scroll)
        };
        let header =
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_5()
                .py_4()
                .border_b_1()
                .border_color(col(palette.hairline()))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .text_xl()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child("Settings"),
                        )
                        .child(div().text_xs().text_color(col(palette.muted())).child(
                            match section {
                                SettingsSection::Account => "Account and memberships",
                                SettingsSection::Audio => "Devices, noise suppression, and tests",
                                SettingsSection::Notifications => "Desktop notifications",
                                SettingsSection::Shortcuts => {
                                    "Quick switcher and keyboard shortcuts"
                                }
                                SettingsSection::Server => "Server administration",
                            },
                        )),
                )
                .child(
                    ui::focusable_button(
                        palette,
                        "settings-close",
                        "Close",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|this, _ev, window, cx| {
                        this.close_settings(window, cx);
                    })),
                );
        let card = div()
            .id("settings-dialog")
            .debug_selector(|| "settings-dialog".into())
            .role(gpui::Role::Dialog)
            .aria_label("Settings")
            .track_focus(&self.settings_focus)
            .tab_group()
            .tab_stop(true)
            .flex()
            .flex_col()
            .w(gpui::relative(0.94))
            .max_w(px(920.0))
            .h(gpui::relative(0.92))
            .max_h(px(720.0))
            .min_h(px(0.0))
            .rounded(px(14.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .text_color(col(palette.text))
            .shadow_lg()
            .overflow_hidden()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_this, _event, _window, cx| {
                    cx.stop_propagation();
                }),
            )
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_settings(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .child(body);
        let backdrop = div()
            .id("settings-backdrop")
            .debug_selector(|| "settings-backdrop".into())
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .occlude()
            .bg(rgb(0x000000).opacity(0.55))
            .flex()
            .items_center()
            .justify_center()
            .p_4()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _event, window, cx| {
                    this.close_settings(window, cx);
                }),
            )
            .child(card);
        Some(deferred(backdrop).with_priority(24).into_any_element())
    }

    fn account_panel(&mut self, palette: Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        self.account_ensure(cx);
        let appearance_locked = self.appearance_busy.is_some() || self.appearance_picking.is_some();
        let selected_index = self.selected;
        let selected_signed_out = self
            .selected
            .and_then(|index| self.servers.get(index))
            .is_some_and(|server| server.signed_out);
        let label = |text: &'static str| ui::section_label(palette.muted(), text).px_0().pt_0();
        let mut panel = div()
            .id("settings-account")
            .debug_selector(|| "settings-account".into())
            .flex()
            .flex_col()
            .gap_4()
            .w_full();

        let remember = self.remember_me;
        let mut preferences = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(label("Preferences"))
            .child(
                div()
                    .id("remember-me")
                    .debug_selector(|| "remember-me".into())
                    .role(gpui::Role::CheckBox)
                    .aria_label("Remember me on this device")
                    .aria_toggled(if remember {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .focusable()
                    .tab_stop(true)
                    .cursor_pointer()
                    .rounded(px(8.0))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .focus(|this| this.bg(col(palette.hover())))
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.remember_me = !this.remember_me;
                        if !this.remember_me {
                            this.plaintext_credentials.clear();
                        }
                        let remember = this.remember_me;
                        let _ = this.commands.send(Command::SetRememberMe(remember));
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(18.0))
                            .border_1()
                            .border_color(col(palette.outline()))
                            .rounded_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_color(col(palette.accent_text()))
                            .when(remember, |this| this.child("✓")),
                    )
                    .child(div().child("Remember me on this device")),
            );
        if self.remember_me {
            for origin in &self.plaintext_credentials {
                preferences = preferences.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(format!(
                            "Secure storage is unavailable on this system; the credential for {} is stored in plain text in this profile.",
                            origin.as_str()
                        )),
                );
            }
        }
        panel = panel.child(preferences);

        let rows: Vec<(String, String, bool, Option<String>, Option<&'static str>)> = self
            .servers
            .iter()
            .enumerate()
            .map(|(index, server)| {
                (
                    server
                        .name
                        .clone()
                        .unwrap_or_else(|| server.address().to_owned()),
                    server.address().to_owned(),
                    self.selected == Some(index),
                    server
                        .membership
                        .as_ref()
                        .map(|membership| membership.display_name.clone()),
                    server.status(),
                )
            })
            .collect();
        let mut servers_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .child(label("Servers"));
        if rows.is_empty() {
            servers_section = servers_section.child(
                div()
                    .text_color(col(palette.muted()))
                    .child("No servers joined yet. Use + to join a server."),
            );
        }
        for (name, address, current, display_name, status) in rows {
            let mut entry = div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .rounded(px(10.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
                .p_3()
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(div().font_weight(gpui::FontWeight::BOLD).child(name))
                        .when(current, |this| {
                            this.child(
                                div()
                                    .text_sm()
                                    .text_color(col(palette.muted()))
                                    .child("(current)"),
                            )
                        }),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(address),
                );
            if let Some(display_name) = display_name {
                entry = entry.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(format!("Display name: {display_name}")),
                );
            }
            if let Some(status) = status {
                entry = entry.child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(status),
                );
            }
            servers_section = servers_section.child(entry);
        }
        panel = panel.child(servers_section);

        if selected_signed_out && let Some(index) = selected_index {
            panel = panel
                .child(label("Membership"))
                .child(
                    div()
                        .text_sm()
                        .text_color(col(palette.secondary_text()))
                        .child("This server is signed out on this device."),
                )
                .child(
                    ui::focusable_button(
                        palette,
                        "settings-sign-in",
                        "Sign in",
                        ui::ButtonKind::Primary,
                    )
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.signin_for(index, cx);
                    })),
                );
        }

        let selected_info = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| {
                server.membership.as_ref().map(|membership| {
                    let avatar_image = membership
                        .avatar
                        .as_deref()
                        .and_then(|url| self.thumbnails.get(url))
                        .cloned();
                    (
                        server.origin.clone(),
                        membership.id.clone(),
                        membership.username.clone(),
                        membership.display_name.clone(),
                        membership.avatar.is_some(),
                        avatar_image,
                    )
                })
            });
        if let Some((origin, member_id, username, display_name, has_avatar, avatar_image)) =
            selected_info
        {
            let mut membership = div()
                .flex()
                .flex_col()
                .gap_3()
                .w_full()
                .rounded(px(12.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.window_fill()))
                .p_4();
            let upload_origin = origin.clone();
            let mut avatar_buttons = div().flex().flex_col().gap_1().child(
                ui::focusable_button(
                    palette,
                    "avatar-upload",
                    "Upload thumbnail",
                    ui::ButtonKind::Secondary,
                )
                .when(appearance_locked, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.pick_appearance_file(upload_origin.clone(), AppearanceKind::Avatar, cx);
                })),
            );
            if has_avatar {
                let remove_origin = origin.clone();
                avatar_buttons = avatar_buttons.child(
                    ui::focusable_button(
                        palette,
                        "avatar-remove",
                        "Remove thumbnail",
                        ui::ButtonKind::Secondary,
                    )
                    .when(appearance_locked, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.send_appearance(
                            remove_origin.clone(),
                            AppearanceAction::RemoveAvatar,
                            cx,
                        );
                    })),
                );
            }
            membership = membership.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(avatar_element(
                        avatar_image.as_ref(),
                        &member_id,
                        &display_name,
                        48.0,
                        false,
                    ))
                    .child(avatar_buttons),
            );
            if let Some((error_origin, kind, error)) = &self.appearance_error
                && error_origin == &origin
                && *kind == AppearanceKind::Avatar
            {
                membership = membership.child(
                    div()
                        .id("avatar-error")
                        .debug_selector(|| "avatar-error".into())
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(error.clone()),
                );
            }
            if let Some((notice_origin, kind, notice)) = &self.appearance_notice
                && notice_origin == &origin
                && *kind == AppearanceKind::Avatar
            {
                membership = membership.child(
                    div()
                        .id("avatar-notice")
                        .debug_selector(|| "avatar-notice".into())
                        .text_sm()
                        .text_color(col(palette.success()))
                        .child(notice.clone()),
                );
            }
            membership = membership.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .w_full()
                    .child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child("Display name"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.display_name_input.clone()),
                            )
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "display-name-save",
                                    "Save",
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    |this, _ev, _w, cx| {
                                        this.submit_display_name(cx);
                                    },
                                )),
                            ),
                    ),
            );
            if let Some(error) = &self.display_name_error {
                membership = membership.child(
                    div()
                        .id("display-name-error")
                        .debug_selector(|| "display-name-error".into())
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(error.clone()),
                );
            }
            match username {
                Some(username) => {
                    membership = membership.child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child(format!("Username: @{username}")),
                    );
                }
                None => {
                    membership = membership
                        .child(div().text_sm().text_color(col(palette.muted())).child(
                            "Add a username and password so you can sign in on another device.",
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .w_full()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(col(palette.muted()))
                                        .child("Username"),
                                )
                                .child(self.upgrade_username.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .w_full()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(col(palette.muted()))
                                        .child("Password"),
                                )
                                .child(self.upgrade_password.clone()),
                        );
                    if let Some(error) = &self.upgrade_error {
                        membership = membership.child(
                            div()
                                .id("upgrade-error")
                                .debug_selector(|| "upgrade-error".into())
                                .text_sm()
                                .text_color(col(palette.danger()))
                                .child(error.clone()),
                        );
                    }
                    membership = membership.child(
                        ui::focusable_button(
                            palette,
                            "upgrade-submit",
                            "Add username and password",
                            ui::ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.submit_upgrade(cx);
                        })),
                    );
                }
            }
            if let Some((error_origin, error)) = &self.sign_out_error
                && error_origin == &origin
            {
                membership = membership.child(
                    div()
                        .id("sign-out-error")
                        .debug_selector(|| "sign-out-error".into())
                        .text_sm()
                        .text_color(col(palette.danger()))
                        .child(error.clone()),
                );
            }
            if self.sign_out_pending.as_ref() == Some(&origin) {
                membership = membership.child(
                    div()
                        .id("sign-out-pending")
                        .debug_selector(|| "sign-out-pending".into())
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child("Signing out…"),
                );
            } else if self.sign_out_confirm.as_ref() == Some(&origin) {
                let confirm_origin = origin.clone();
                membership = membership
                    .child(
                        div()
                            .text_sm()
                            .text_color(col(palette.secondary_text()))
                            .child("Sign out of this server on this device?"),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "sign-out-confirm",
                                    "Confirm sign out",
                                    ui::ButtonKind::Danger,
                                )
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        this.submit_sign_out(confirm_origin.clone(), cx);
                                    },
                                )),
                            )
                            .child(
                                ui::focusable_button(
                                    palette,
                                    "sign-out-cancel",
                                    "Cancel",
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    |this, _ev, _w, cx| {
                                        this.sign_out_confirm = None;
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
            } else {
                let confirm_origin = origin.clone();
                membership = membership.child(
                    ui::focusable_button(
                        palette,
                        "sign-out",
                        "Sign out",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.sign_out_confirm = Some(confirm_origin.clone());
                        this.sign_out_error = None;
                        cx.notify();
                    })),
                );
            }
            panel = panel.child(label("Membership")).child(membership);
        }
        panel.into_any_element()
    }

    fn server_panel(&mut self, palette: Palette, cx: &mut Context<Self>) -> gpui::AnyElement {
        let appearance_locked = self.appearance_busy.is_some() || self.appearance_picking.is_some();
        let selected = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| {
                server.membership.as_ref().and_then(|membership| {
                    membership.is_admin.then(|| {
                        (
                            server.origin.clone(),
                            server_display_label(server),
                            server.emotes.clone(),
                            server.tile_label(),
                            server
                                .server_icon
                                .as_deref()
                                .and_then(|url| self.thumbnails.get(url))
                                .cloned(),
                            server.channels.clone(),
                        )
                    })
                })
            });
        let Some((
            origin,
            server_label,
            selected_emotes,
            icon_label,
            icon_image,
            selected_channels,
        )) = selected
        else {
            return div().into_any_element();
        };
        let label = |text: &'static str| ui::section_label(palette.muted(), text).px_0().pt_0();
        let field = |label: &'static str, input: Entity<TextInput>| {
            div()
                .flex()
                .flex_col()
                .gap_1()
                .w_full()
                .child(
                    div()
                        .text_sm()
                        .text_color(col(palette.muted()))
                        .child(label),
                )
                .child(input)
        };
        let mut panel = div()
            .id("settings-server")
            .debug_selector(|| "settings-server".into())
            .flex()
            .flex_col()
            .gap_4()
            .w_full()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(label("Administrator"))
                    .child(
                        div()
                            .text_sm()
                            .text_color(col(palette.muted()))
                            .child(format!("Manage {server_label}.")),
                    ),
            );

        let mut appearance = div()
            .flex()
            .flex_col()
            .gap_3()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Server appearance"));
        let icon_preview = if let Some(icon) = icon_image.as_ref() {
            img(icon.clone())
                .size(px(48.0))
                .rounded(px(12.0))
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        } else {
            div()
                .size(px(48.0))
                .rounded(px(12.0))
                .bg(col(palette.surface))
                .border_1()
                .border_color(col(palette.outline()))
                .flex()
                .items_center()
                .justify_center()
                .text_lg()
                .text_color(col(palette.muted()))
                .child(icon_label)
                .into_any_element()
        };
        let icon_upload_origin = origin.clone();
        let has_icon = self
            .selected
            .and_then(|index| self.servers.get(index))
            .is_some_and(|server| server.server_icon.is_some());
        let mut icon_buttons = div().flex().flex_col().gap_1().child(
            ui::focusable_button(
                palette,
                "server-icon-upload",
                "Upload server icon",
                ui::ButtonKind::Secondary,
            )
            .when(appearance_locked, |this| ui::disabled(this, palette))
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                this.pick_appearance_file(
                    icon_upload_origin.clone(),
                    AppearanceKind::ServerIcon,
                    cx,
                );
            })),
        );
        if has_icon {
            let icon_remove_origin = origin.clone();
            icon_buttons = icon_buttons.child(
                ui::focusable_button(
                    palette,
                    "server-icon-remove",
                    "Remove server icon",
                    ui::ButtonKind::Secondary,
                )
                .when(appearance_locked, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    this.send_appearance(
                        icon_remove_origin.clone(),
                        AppearanceAction::RemoveServerIcon,
                        cx,
                    );
                })),
            );
        }
        appearance = appearance.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .child(icon_preview)
                .child(icon_buttons),
        );
        if let Some((error_origin, kind, error)) = &self.appearance_error
            && error_origin == &origin
            && *kind == AppearanceKind::ServerIcon
        {
            appearance = appearance.child(
                div()
                    .id("server-icon-error")
                    .debug_selector(|| "server-icon-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some((notice_origin, kind, notice)) = &self.appearance_notice
            && notice_origin == &origin
            && *kind == AppearanceKind::ServerIcon
        {
            appearance = appearance.child(
                div()
                    .id("server-icon-notice")
                    .debug_selector(|| "server-icon-notice".into())
                    .text_sm()
                    .text_color(col(palette.success()))
                    .child(notice.clone()),
            );
        }
        appearance = appearance
            .child(label("Server theme"))
            .child(field("Accent", self.theme_accent.clone()))
            .child(field("Background", self.theme_background.clone()))
            .child(field("Surface", self.theme_surface.clone()))
            .child(field("Text", self.theme_text.clone()));
        let apply_origin = origin.clone();
        let clear_origin = origin.clone();
        appearance = appearance.child(
            div()
                .flex()
                .flex_row()
                .gap_2()
                .child(
                    ui::focusable_button(
                        palette,
                        "theme-apply",
                        "Apply theme",
                        ui::ButtonKind::Secondary,
                    )
                    .when(appearance_locked, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        let accent = this.theme_accent.read(cx).value().trim().to_owned();
                        let background = this.theme_background.read(cx).value().trim().to_owned();
                        let surface = this.theme_surface.read(cx).value().trim().to_owned();
                        let text = this.theme_text.read(cx).value().trim().to_owned();
                        this.send_appearance(
                            apply_origin.clone(),
                            AppearanceAction::SetTheme(ServerTheme {
                                accent,
                                background,
                                surface,
                                text,
                            }),
                            cx,
                        );
                    })),
                )
                .child(
                    ui::focusable_button(
                        palette,
                        "theme-clear",
                        "Clear theme",
                        ui::ButtonKind::Secondary,
                    )
                    .when(appearance_locked, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.send_appearance(
                            clear_origin.clone(),
                            AppearanceAction::ClearTheme,
                            cx,
                        );
                    })),
                ),
        );
        if let Some((error_origin, kind, error)) = &self.appearance_error
            && error_origin == &origin
            && *kind == AppearanceKind::Theme
        {
            appearance = appearance.child(
                div()
                    .id("server-theme-error")
                    .debug_selector(|| "server-theme-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some((notice_origin, kind, notice)) = &self.appearance_notice
            && notice_origin == &origin
            && *kind == AppearanceKind::Theme
        {
            appearance = appearance.child(
                div()
                    .id("server-theme-notice")
                    .debug_selector(|| "server-theme-notice".into())
                    .text_sm()
                    .text_color(col(palette.success()))
                    .child(notice.clone()),
            );
        }
        panel = panel.child(appearance);

        let limits_loaded = self.admin_attachment_limits_for.as_ref() == Some(&origin);
        let limits_origin = origin.clone();
        let mut limits = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Attachment limits"))
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Limits are in MiB and apply to new uploads. ZIP archives are accepted; 0 storage disables uploads."),
            )
            .child(field(
                "Per-file upload limit (MiB)",
                self.attachment_upload_limit.clone(),
            ))
            .child(field(
                "Storage limit (MiB, 0 disables uploads)",
                self.attachment_storage_limit.clone(),
            ));
        if let Some(error) = &self.admin_attachment_error {
            limits = limits.child(
                div()
                    .id("attachment-limits-error")
                    .debug_selector(|| "attachment-limits-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some(notice) = &self.admin_attachment_notice {
            limits = limits.child(
                div()
                    .id("attachment-limits-notice")
                    .debug_selector(|| "attachment-limits-notice".into())
                    .text_sm()
                    .text_color(col(palette.success()))
                    .child(notice.clone()),
            );
        }
        limits = limits.child(
            ui::focusable_button(
                palette,
                "attachment-limits-save",
                "Save limits",
                ui::ButtonKind::Secondary,
            )
            .when(!limits_loaded, |this| ui::disabled(this, palette))
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                this.submit_attachment_limits(limits_origin.clone(), cx);
            })),
        );
        panel = panel.child(limits);

        let mut channels_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Channels"))
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Channel management is currently available from the host CLI."),
            );
        if selected_channels.is_empty() {
            channels_section = channels_section.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("No channels."),
            );
        }
        for channel in &selected_channels {
            let kind = match channel.kind {
                ChannelKind::Text => "Text",
                ChannelKind::Voice => "Voice",
            };
            channels_section = channels_section.child(
                div()
                    .id(format!("admin-channel-row-{}", channel.id))
                    .debug_selector({
                        let id = channel.id.clone();
                        move || format!("admin-channel-row-{id}")
                    })
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .child(div().child(channel.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child(format!(
                                "{kind}{}",
                                if channel.archived { " · Archived" } else { "" }
                            )),
                    ),
            );
        }
        panel = panel.child(channels_section);

        let emote_busy = self.admin_emote_busy.is_some() || self.admin_emote_picking;
        let mut emotes_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Custom emotes"))
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Up to 64 active emotes. PNG, JPEG, or WebP at most 256 KiB and 256×256; names match [a-z][a-z0-9_]{1,31}."),
            );
        let mut emote_list = div()
            .id("admin-emote-list")
            .debug_selector(|| "admin-emote-list".into())
            .flex()
            .flex_col()
            .gap_1()
            .w_full();
        if selected_emotes.is_empty() {
            emote_list = emote_list.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("No active emotes yet."),
            );
        }
        for emote in &selected_emotes {
            let emote_id = emote.id.clone();
            let emote_name = emote.name.clone();
            let preview = if let Some(image) = self.thumbnails.get(&emote.url) {
                img(image.clone())
                    .size(px(24.0))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element()
            } else {
                div()
                    .size(px(24.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .into_any_element()
            };
            let mut row = div()
                .id(format!("admin-emote-row-{emote_id}"))
                .debug_selector({
                    let emote_id = emote_id.clone();
                    move || format!("admin-emote-row-{emote_id}")
                })
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .py_1()
                .w_full()
                .child(preview)
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .child(format!(":{emote_name}:")),
                );
            if self.admin_emote_delete_confirm.as_deref() == Some(emote_id.as_str()) {
                row = row.child(
                    div()
                        .text_xs()
                        .text_color(col(palette.muted()))
                        .child("Delete this emote?"),
                );
                let confirm_origin = origin.clone();
                let confirm_id = emote_id.clone();
                row = row
                    .child(
                        ui::focusable_button(
                            palette,
                            format!("emote-delete-confirm-{emote_id}"),
                            "Confirm delete",
                            ui::ButtonKind::Danger,
                        )
                        .when(emote_busy, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.submit_admin_emote_delete(
                                confirm_origin.clone(),
                                confirm_id.clone(),
                                cx,
                            );
                        })),
                    )
                    .child(
                        ui::focusable_button(
                            palette,
                            format!("emote-delete-cancel-{emote_id}"),
                            "Cancel",
                            ui::ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.admin_emote_delete_confirm = None;
                            cx.notify();
                        })),
                    );
            } else {
                let delete_id = emote_id.clone();
                row = row.child(
                    ui::focusable_button(
                        palette,
                        format!("emote-delete-{emote_id}"),
                        "Delete",
                        ui::ButtonKind::Secondary,
                    )
                    .when(emote_busy, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.admin_emote_delete_confirm = Some(delete_id.clone());
                        cx.notify();
                    })),
                );
            }
            emote_list = emote_list.child(row);
        }
        emotes_section = emotes_section.child(emote_list);
        let file_label = self
            .admin_emote_file
            .as_ref()
            .map(|(name, bytes)| format!("{name} · {}", media::format_size(bytes.len() as u64)))
            .unwrap_or_else(|| "No image chosen".to_owned());
        let pick_origin = origin.clone();
        emotes_section = emotes_section
            .child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("Emote name"),
            )
            .child(self.admin_emote_name.clone())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .w_full()
                    .child(
                        ui::focusable_button(
                            palette,
                            "emote-file-pick",
                            if self.admin_emote_file.is_some() {
                                "Change image"
                            } else {
                                "Choose image"
                            },
                            ui::ButtonKind::Secondary,
                        )
                        .when(emote_busy, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.pick_admin_emote_file(pick_origin.clone(), cx);
                        })),
                    )
                    .child(
                        div()
                            .id("emote-file-selected")
                            .debug_selector(|| "emote-file-selected".into())
                            .min_w_0()
                            .flex_1()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child(file_label),
                    ),
            );
        let upload_origin = origin.clone();
        emotes_section = emotes_section.child(
            ui::focusable_button(
                palette,
                "emote-upload",
                "Upload emote",
                ui::ButtonKind::Primary,
            )
            .when(emote_busy, |this| ui::disabled(this, palette))
            .on_click(cx.listener(move |this, _ev, _w, cx| {
                this.submit_admin_emote(upload_origin.clone(), cx);
            })),
        );
        if let Some(error) = &self.admin_emote_error {
            emotes_section = emotes_section.child(
                div()
                    .id("emote-admin-error")
                    .debug_selector(|| "emote-admin-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some(notice) = &self.admin_emote_notice {
            emotes_section = emotes_section.child(
                div()
                    .id("emote-admin-notice")
                    .debug_selector(|| "emote-admin-notice".into())
                    .text_sm()
                    .text_color(col(palette.success()))
                    .child(notice.clone()),
            );
        }
        panel = panel.child(emotes_section);

        let own_id = self
            .selected
            .and_then(|index| self.servers.get(index))
            .map(|server| server.self_id.clone())
            .unwrap_or_default();
        let members: Vec<(String, String, Option<String>, bool)> = self
            .admin_members
            .iter()
            .map(|member| {
                (
                    member.id.clone(),
                    member.display_name.clone(),
                    member.username.clone(),
                    member.is_admin,
                )
            })
            .collect();
        let mut members_section = div()
            .flex()
            .flex_col()
            .gap_2()
            .w_full()
            .rounded(px(12.0))
            .border_1()
            .border_color(col(palette.hairline()))
            .bg(col(palette.window_fill()))
            .p_4()
            .child(label("Members"));
        if let Some(error) = &self.admin_error {
            members_section = members_section.child(
                div()
                    .id("admin-error")
                    .debug_selector(|| "admin-error".into())
                    .text_sm()
                    .text_color(col(palette.danger()))
                    .child(error.clone()),
            );
        }
        if let Some(token) = &self.admin_token {
            members_section = members_section
                .child(
                    div()
                        .text_sm()
                        .child("Reset token — share it privately (valid 1 hour):"),
                )
                .child(div().font_family("Menlo").child(token.clone()))
                .child(
                    ui::focusable_button(
                        palette,
                        "admin-token-done",
                        "Done",
                        ui::ButtonKind::Secondary,
                    )
                    .on_click(cx.listener(|this, _ev, _w, cx| {
                        this.admin_token = None;
                        cx.notify();
                    })),
                );
        }
        for (id, display_name, username, member_admin) in members {
            let own = id == own_id;
            let enabled = !own && username.is_some();
            let mut row =
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child(display_name),
                    )
                    .child(div().text_sm().text_color(col(palette.muted())).child(
                        match &username {
                            Some(username) => format!("@{username}"),
                            None => "no username".to_owned(),
                        },
                    ))
                    .when(member_admin, |this| {
                        this.child(
                            div()
                                .text_sm()
                                .text_color(col(palette.muted()))
                                .child("(administrator)"),
                        )
                    });
            let reset_origin = origin.clone();
            let reset_id = id.clone();
            row = row.child(
                ui::focusable_button(
                    palette,
                    format!("admin-reset-{reset_id}"),
                    "Reset password",
                    ui::ButtonKind::Secondary,
                )
                .when(!enabled, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    if enabled && this.admin_origin.as_ref() == Some(&reset_origin) {
                        let _ = this.commands.send(Command::Admin(
                            reset_origin.clone(),
                            AdminAction::ResetToken(reset_id.clone()),
                        ));
                        cx.notify();
                    }
                })),
            );
            let toggle_origin = origin.clone();
            let toggle_id = id.clone();
            row = row.child(
                ui::focusable_button(
                    palette,
                    format!("admin-toggle-{toggle_id}"),
                    if member_admin {
                        "Revoke admin"
                    } else {
                        "Make admin"
                    },
                    ui::ButtonKind::Secondary,
                )
                .when(!enabled, |this| ui::disabled(this, palette))
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    if enabled && this.admin_origin.as_ref() == Some(&toggle_origin) {
                        let _ = this.commands.send(Command::Admin(
                            toggle_origin.clone(),
                            AdminAction::SetAdmin(toggle_id.clone(), !member_admin),
                        ));
                        cx.notify();
                    }
                })),
            );
            let removable = !own;
            if self.admin_remove_confirm.as_deref() == Some(id.as_str()) {
                let confirm_origin = origin.clone();
                let confirm_id = id.clone();
                row = row
                    .child(
                        div()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("Remove this member?"),
                    )
                    .child(
                        ui::focusable_button(
                            palette,
                            format!("admin-remove-confirm-{id}"),
                            "Confirm remove",
                            ui::ButtonKind::Danger,
                        )
                        .when(!removable, |this| ui::disabled(this, palette))
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            if removable && this.admin_origin.as_ref() == Some(&confirm_origin) {
                                let _ = this.commands.send(Command::Admin(
                                    confirm_origin.clone(),
                                    AdminAction::Remove(confirm_id.clone()),
                                ));
                                this.admin_remove_confirm = None;
                                cx.notify();
                            }
                        })),
                    )
                    .child(
                        ui::focusable_button(
                            palette,
                            format!("admin-remove-cancel-{id}"),
                            "Cancel",
                            ui::ButtonKind::Secondary,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.admin_remove_confirm = None;
                            cx.notify();
                        })),
                    );
            } else {
                let remove_origin = origin.clone();
                let remove_id = id.clone();
                row = row.child(
                    ui::focusable_button(
                        palette,
                        format!("admin-remove-{remove_id}"),
                        "Remove",
                        ui::ButtonKind::Secondary,
                    )
                    .when(!removable, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        if removable && this.admin_origin.as_ref() == Some(&remove_origin) {
                            this.admin_remove_confirm = Some(remove_id.clone());
                            cx.notify();
                        }
                    })),
                );
            }
            members_section = members_section.child(row);
        }
        if self.admin_members.is_empty() && self.admin_error.is_none() {
            members_section = members_section.child(
                div()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("No members loaded."),
            );
        }
        members_section = members_section.child(
            ui::focusable_button(
                palette,
                "admin-refresh",
                "Refresh members",
                ui::ButtonKind::Secondary,
            )
            .on_click(cx.listener(|this, _ev, _w, cx| {
                this.admin_origin = None;
                cx.notify();
            })),
        );
        panel = panel.child(members_section);
        panel.into_any_element()
    }

    fn sync_theme_form(&mut self, cx: &mut Context<Self>) {
        let theme = self
            .selected
            .and_then(|index| self.servers.get(index))
            .and_then(|server| server.theme.as_ref());
        let (accent, background, surface, text) = match theme {
            Some(theme) => (
                theme.accent.clone(),
                theme.background.clone(),
                theme.surface.clone(),
                theme.text.clone(),
            ),
            None => (
                rgb_hex(Palette::DEFAULT.accent),
                rgb_hex(Palette::DEFAULT.background),
                rgb_hex(Palette::DEFAULT.surface),
                rgb_hex(Palette::DEFAULT.text),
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
                            signed_out,
                            removed: None,
                            unavailable: None,
                            chat: ChatData::default(),
                        }
                    })
                    .collect();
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
                            if let Some(server) = self
                                .servers
                                .iter_mut()
                                .find(|server| server.origin == origin)
                            {
                                server.upload_max_bytes = settings.upload_max_bytes;
                            }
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
                        self.admin_attachment_limits_for = None;
                        self.admin_attachment_notice = None;
                        self.admin_denied_origin = Some(origin.clone());
                        let _ = self.commands.send(Command::FetchHome(origin));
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
                if error == ApiError::MembershipUnknown {
                    self.remove_unrecognized(&origin, cx);
                } else {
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
            Reply::Voice { id, update } => {
                self.voice.update(id, update);
            }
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
            Reply::MembershipLost { origin, cleared } => {
                self.voice.membership_ended(&origin);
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
                    self.voice.membership_ended(&origin);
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
                        server.chat = ChatData::default();
                    }
                    if self.admin_origin.as_ref() == Some(&origin) {
                        self.admin_origin = None;
                        self.admin_members.clear();
                        self.admin_token = None;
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
        }
    }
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum QuickSwitcherKind {
    Server,
    TextChannel,
    VoiceChannel,
    Direct,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct QuickSwitcherEntry {
    server_index: usize,
    kind: QuickSwitcherKind,
    id: String,
    label: String,
    subtitle: String,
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
                    .cursor_pointer()
                    .rounded(px(6.0))
                    .px_2()
                    .py_1()
                    .text_xs()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .when(picker_open, |this| {
                        this.bg(col(palette.selection_fill()))
                            .text_color(col(palette.text))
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
                    .child(if picker_open { "Cancel" } else { "New" }),
            ),
    );
    let mut filter_chips = div().flex().flex_row().flex_wrap().gap_1().px_1().pb_1();
    filter_chips = filter_chips.child(
        div()
            .id("dm-filter-all")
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
            .child("All"),
    );
    for (filter_index, label, active) in filter_options {
        let index_copy = *filter_index;
        let active = *active;
        filter_chips = filter_chips.child(
            div()
                .id(format!("dm-filter-{index_copy}"))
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
                .child(div().max_w(px(110.0)).truncate().child(label.clone())),
        );
    }
    panel = panel.child(filter_chips);
    if let Some(error) = list_error {
        panel = panel.child(
            div()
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
        panel = panel.child(
            div()
                .px_2()
                .py_3()
                .text_xs()
                .text_color(col(palette.muted()))
                .child(if !lists_loaded {
                    "Loading direct messages…"
                } else if filter_active.is_some() {
                    "No direct messages on this server."
                } else {
                    "No direct messages yet."
                }),
        );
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
                    .w_full()
                    .px_2()
                    .py_2()
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .when(is_selected, |this| {
                        this.bg(col(palette.selection_fill()))
                            .border_2()
                            .border_color(col(palette.accent))
                            .text_color(col(palette.text))
                    })
                    .when(!is_selected, |this| {
                        this.border_2()
                            .border_color(col(palette.window_fill()))
                            .hover(|style| style.bg(col(palette.hover())))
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
                                cx.notify();
                            }
                        }),
                    )
                    .on_click(cx.listener(move |this, _ev, _w, cx| {
                        this.open_aggregate_dm(row_server_index, row_id.clone(), cx);
                    }))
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
    avatar: Option<&Arc<Image>>,
    is_self: bool,
    gain: f32,
    gain_open: bool,
    cx: &mut Context<ShellState>,
) -> gpui::AnyElement {
    let mut root = div().flex().flex_col().w_full();
    let mut row = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .pl_6()
        .pr_2()
        .py_1()
        .w_full()
        .rounded(px(6.0))
        .hover(|style| style.bg(col(palette.hover())))
        .when(speaking, |this| {
            this.child(
                div()
                    .w(px(8.0))
                    .flex()
                    .justify_center()
                    .text_xs()
                    .text_color(col(palette.success()))
                    .child("●"),
            )
        })
        .when(!speaking, |this| this.child(div().w(px(8.0))))
        .child(avatar_element(avatar, member_id, display_name, 22.0, true))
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
    if muted {
        row = row.child(
            div()
                .rounded(px(4.0))
                .bg(col(palette.surface))
                .px_1()
                .text_xs()
                .text_color(col(palette.muted()))
                .child("muted"),
        );
    }
    if !is_self {
        let toggle_origin = origin.clone();
        let toggle_member = member_id.to_owned();
        row = row.child(
            div()
                .id(format!("gain-toggle-{member_id}"))
                .cursor_pointer()
                .rounded(px(6.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .px_2()
                .py_1()
                .text_xs()
                .when(gain_open, |this| {
                    this.bg(col(palette.selection_fill()))
                        .text_color(col(palette.text))
                })
                .when(!gain_open, |this| {
                    this.text_color(col(palette.muted()))
                        .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)))
                })
                .on_click(cx.listener(move |this, _ev, _w, cx| {
                    let target = (toggle_origin.clone(), toggle_member.clone());
                    this.gain_open = if this.gain_open.as_ref() == Some(&target) {
                        None
                    } else {
                        Some(target)
                    };
                    cx.notify();
                }))
                .child("Volume"),
        );
    }
    root = root.child(row);
    if !is_self && gain_open {
        root = root.child(gain_slider(palette, origin, member_id, gain, cx));
    }
    root.into_any_element()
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
                window.paint_quad(quad(
                    bounds,
                    px(3.0),
                    col(palette.surface),
                    px(1.0),
                    col(palette.text),
                    Default::default(),
                ));
                if fraction > 0.0 {
                    let width: f32 = bounds.size.width.into();
                    let filled = Bounds {
                        origin: bounds.origin,
                        size: size(px(width * fraction), bounds.size.height),
                    };
                    window.paint_quad(quad(
                        filled,
                        px(3.0),
                        col(palette.accent),
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));
                }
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
    let track = div()
        .id(format!("gain-track-{member_id}"))
        .flex_1()
        .min_w(px(36.0))
        .h(px(14.0))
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
                window.paint_quad(quad(
                    bounds,
                    px(3.0),
                    col(palette.surface),
                    px(1.0),
                    col(palette.outline()),
                    Default::default(),
                ));
                let fraction = (gain / audio::MAX_GAIN).clamp(0.0, 1.0);
                if fraction > 0.0 {
                    let width: f32 = bounds.size.width.into();
                    let filled = Bounds {
                        origin: bounds.origin,
                        size: size(px(width * fraction), bounds.size.height),
                    };
                    window.paint_quad(quad(
                        filled,
                        px(3.0),
                        col(palette.accent),
                        px(0.0),
                        gpui::transparent_black(),
                        Default::default(),
                    ));
                }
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
                .text_color(col(palette.muted()))
                .child(format!("{:.0}%", gain * 100.0)),
        )
        .child(reset)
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

fn jump_present_label(unseen: usize) -> String {
    if unseen == 0 {
        "Jump to present".to_owned()
    } else {
        format!("Jump to present · {unseen} new")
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

struct TimestampTooltip {
    text: String,
    palette: Palette,
}

impl Render for TimestampTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded(px(6.0))
            .border_1()
            .border_color(col(self.palette.outline()))
            .bg(col(self.palette.surface))
            .text_xs()
            .text_color(col(self.palette.text))
            .child(self.text.clone())
    }
}

fn timestamp_element(
    palette: Palette,
    index: usize,
    id: i64,
    short: String,
    full: Option<String>,
    meta_color: Rgb,
) -> gpui::AnyElement {
    let mut timestamp = div()
        .id(format!("timestamp-{index}-{id}"))
        .debug_selector(|| format!("timestamp-{index}-{id}"))
        .focusable()
        .role(gpui::Role::Label)
        .text_xs()
        .text_color(col(meta_color))
        .child(short);
    if let Some(full) = full {
        let tooltip_text = full.clone();
        timestamp = timestamp.aria_label(full).tooltip(move |_window, cx| {
            cx.new(|_| TimestampTooltip {
                text: tooltip_text.clone(),
                palette,
            })
            .into()
        });
    }
    timestamp.into_any_element()
}

fn row_action_button(
    palette: Palette,
    id: String,
    label: &'static str,
    aria_label: String,
    keyboard_focusable: bool,
    activate: impl Fn(&mut ShellState, Point<Pixels>, &mut Context<ShellState>) + 'static,
    cx: &mut Context<ShellState>,
) -> gpui::Stateful<Div> {
    let debug_id = id.clone();
    let activate = Rc::new(activate);
    let click_activate = Rc::clone(&activate);
    let key_activate = Rc::clone(&activate);
    div()
        .id(id)
        .debug_selector(move || debug_id.clone())
        .when(keyboard_focusable, |this| this.focusable().tab_stop(true))
        .role(gpui::Role::Button)
        .aria_label(aria_label)
        .cursor_pointer()
        .h(px(24.0))
        .px_2()
        .flex()
        .items_center()
        .rounded(px(5.0))
        .border_1()
        .border_color(col(palette.outline()))
        .bg(col(palette.surface))
        .text_xs()
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(col(palette.text))
        .hover(|style| {
            style
                .bg(col(palette.hover()))
                .border_color(col(palette.outline()))
                .shadow(vec![
                    gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.outline()))
                        .spread_radius(px(1.0)),
                ])
        })
        .focus(|style| {
            style
                .bg(col(palette.selection_fill()))
                .border_color(col(palette.accent))
                .shadow(vec![
                    gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.accent))
                        .spread_radius(px(1.5)),
                ])
        })
        .on_click(
            cx.listener(move |this, event: &gpui::ClickEvent, _window, cx| {
                click_activate(this, event.position(), cx);
            }),
        )
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            let modifiers = &event.keystroke.modifiers;
            if matches!(event.keystroke.key.as_str(), "enter" | "space")
                && !modifiers.control
                && !modifiers.platform
                && !modifiers.alt
                && !modifiers.shift
            {
                key_activate(this, window.mouse_position(), cx);
                cx.stop_propagation();
            }
        }))
        .child(label)
}

fn message_row(
    state: &ShellState,
    palette: Palette,
    index: usize,
    row: MessageRowSnapshot,
    anchor: Option<ScrollAnchor>,
    anchors: &Rc<HashMap<i64, ScrollAnchor>>,
    can_reply: bool,
    highlighted: bool,
    group_start: bool,
    tab_stop: bool,
    keyboard_focused: bool,
    actions_enabled: bool,
    cx: &mut Context<ShellState>,
) -> gpui::AnyElement {
    let MessageRowSnapshot {
        origin,
        id,
        author_id,
        author_name,
        body,
        sent_at_unix_ms,
        edited,
        is_you,
        avatar: avatar_image,
        reply_to,
        attachments,
        preview,
    } = row;
    let body_visible = message_body_visible(&body, !attachments.is_empty());
    let meta_color = if highlighted {
        palette.text
    } else {
        palette.muted()
    };
    let time_offset = sent_at_unix_ms
        .map(local_offset_at)
        .unwrap_or(UtcOffset::UTC);
    let short_timestamp = sent_at_unix_ms.and_then(|ms| short_local_timestamp(ms, time_offset));
    let full_timestamp = sent_at_unix_ms.and_then(|ms| full_local_timestamp(ms, time_offset));
    let header_origin = origin.clone();
    let header_member = author_id.clone();
    let mut header = if group_start {
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_wrap()
            .gap_2()
            .child(
                div()
                    .id(format!("message-author-{index}-{id}"))
                    .debug_selector(move || format!("message-author-{index}-{id}"))
                    .min_w_0()
                    .truncate()
                    .cursor_pointer()
                    .text_sm()
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(col(palette.text))
                    .hover(|style| style.text_color(col(palette.accent_text())))
                    .on_click(
                        cx.listener(move |this, event: &gpui::ClickEvent, _window, cx| {
                            this.open_profile_popup(
                                header_origin.clone(),
                                header_member.clone(),
                                event.position(),
                                cx,
                            );
                        }),
                    )
                    .child(author_name.clone()),
            )
            .when(is_you, |this| {
                this.child(
                    div()
                        .rounded(px(4.0))
                        .bg(col(palette.surface))
                        .px_1()
                        .text_xs()
                        .text_color(col(palette.muted()))
                        .child("(You)"),
                )
            });
        if let Some(short) = short_timestamp {
            header = header.child(timestamp_element(
                palette,
                index,
                id,
                short,
                full_timestamp,
                meta_color,
            ));
        }
        header
    } else {
        div().flex().flex_row().items_center().gap_2()
    };
    if edited {
        header = header.child(
            div()
                .id(format!("edited-{index}-{id}"))
                .debug_selector(|| format!("edited-{index}-{id}"))
                .text_xs()
                .text_color(col(meta_color))
                .child("edited"),
        );
    }
    let header_has_content = group_start || edited;
    let row_group = format!("message-row-{index}-{id}");
    let can_reply_action = can_reply && state.editing.is_none();
    let action_bar = (can_reply_action || actions_enabled).then(|| {
        let mut bar = div()
            .id(format!("message-actions-{index}-{id}"))
            .absolute()
            .top(px(5.0))
            .right(px(8.0))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .p_1()
            .rounded(px(8.0))
            .border_1()
            .border_color(col(palette.outline()))
            .bg(col(palette.surface))
            .shadow_sm()
            .invisible()
            .when(keyboard_focused, |this| this.visible())
            .group_hover(row_group.clone(), |style| style.visible());
        if can_reply_action {
            let reply_author = author_name.clone();
            let reply_body = body.clone();
            bar = bar.child(row_action_button(
                palette,
                format!("reply-{index}-{id}"),
                "Reply",
                format!("Reply to {author_name}"),
                keyboard_focused,
                move |this, _position, cx| {
                    if this.start_reply(index, id, reply_author.clone(), &reply_body) {
                        this.focus_composer = true;
                    }
                    cx.notify();
                },
                cx,
            ));
        }
        if actions_enabled {
            bar = bar.child(row_action_button(
                palette,
                format!("more-{index}-{id}"),
                "More",
                format!("More actions for message from {author_name}"),
                keyboard_focused,
                move |this, position, cx| {
                    let position = this
                        .message_bounds
                        .borrow()
                        .get(&(index, id))
                        .map(|bounds| {
                            gpui::point(bounds.origin.x + px(16.0), bounds.origin.y + px(16.0))
                        })
                        .unwrap_or(position);
                    this.open_message_menu(index, id, position, cx);
                },
                cx,
            ));
        }
        bar
    });
    let mut inner = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap_1()
        .when(header_has_content, |this| this.child(header));
    if let Some(prompt) = state.delete_prompt(index, id, palette, cx) {
        inner = inner.child(prompt);
    }
    if let Some(reply) = reply_to {
        let target_id = reply.id;
        let anchor = anchors.get(&target_id).cloned();
        let mut quote = div()
            .id(format!("reply-quote-{index}-{id}"))
            .flex()
            .flex_col()
            .border_l_2()
            .border_color(col(palette.accent_text()))
            .bg(col(palette.surface))
            .rounded_r(px(6.0))
            .pl_2()
            .pr_2()
            .py_1()
            .text_xs()
            .text_color(col(palette.muted()))
            .child(reply_quote_text(&reply));
        if let Some(anchor) = anchor {
            quote = quote
                .cursor_pointer()
                .hover(|style| style.bg(col(palette.raised())))
                .on_click(cx.listener(move |this, _ev, window, cx| {
                    if this.jump_to_reply(index, target_id) {
                        anchor.scroll_to(window, cx);
                    }
                    cx.notify();
                }));
        }
        inner = inner.child(quote);
    }
    if body_visible {
        inner = inner.child(message_body_element(
            palette,
            format!("message-body-{index}-{id}"),
            body,
            &state.servers[index].emotes,
            &state.thumbnails,
        ));
    }
    if let Some(preview) = preview
        && let Some(card) = preview_card_data(&preview)
    {
        inner = inner.child(preview_card_element(
            palette,
            format!("preview-card-{index}-{id}"),
            card,
        ));
    }
    if !attachments.is_empty() {
        let mut cards = div()
            .id(format!("attachments-{index}-{id}"))
            .debug_selector(|| format!("attachments-{index}-{id}"))
            .flex()
            .flex_col()
            .gap_2()
            .mt_1();
        for (position, attachment) in attachments.into_iter().enumerate() {
            cards = cards.child(attachment_card(
                palette, index, id, position, &origin, attachment, cx,
            ));
        }
        inner = inner.child(cards);
    }
    let avatar_origin = origin.clone();
    let avatar_member = author_id.clone();
    let key_anchors = Rc::clone(anchors);
    let row_bounds = Rc::clone(&state.message_bounds);
    let avatar = if group_start {
        div()
            .id(format!("message-avatar-{index}-{id}"))
            .debug_selector(move || format!("message-avatar-{index}-{id}"))
            .w(px(28.0))
            .flex_none()
            .cursor_pointer()
            .rounded_full()
            .on_click(
                cx.listener(move |this, event: &gpui::ClickEvent, _window, cx| {
                    this.open_profile_popup(
                        avatar_origin.clone(),
                        avatar_member.clone(),
                        event.position(),
                        cx,
                    );
                }),
            )
            .child(avatar_element(
                avatar_image.as_ref(),
                &author_id,
                &author_name,
                28.0,
                false,
            ))
    } else {
        div()
            .id(format!("message-avatar-spacer-{index}-{id}"))
            .w(px(28.0))
            .flex_none()
    };
    div()
        .id(format!("message-{index}-{id}"))
        .debug_selector(|| format!("message-{index}-{id}"))
        .role(gpui::Role::ListItem)
        .aria_label(format!("Message from {author_name}"))
        .group(row_group)
        .relative()
        .flex()
        .flex_row()
        .gap_3()
        .px_2()
        .py_2()
        .when(!group_start, |this| this.py_1())
        .rounded(px(10.0))
        .border_b_1()
        .border_color(col(palette.hairline()))
        .hover(|style| {
            style.bg(col(palette.row_hover())).shadow(vec![
                gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.outline()))
                    .spread_radius(px(1.0)),
            ])
        })
        .when(tab_stop, |this| {
            this.track_focus(&state.message_focus)
                .tab_stop(true)
                .focus(|style| {
                    style.bg(col(palette.selection_fill())).shadow(vec![
                        gpui::BoxShadow::new(px(0.0), px(0.0), col(palette.accent))
                            .spread_radius(px(2.0)),
                    ])
                })
                .on_key_down(cx.listener(move |this, event, window, cx| {
                    if let Some(target) = this.handle_message_row_key(index, id, event, window, cx)
                        && let Some(anchor) = key_anchors.get(&target)
                    {
                        anchor.scroll_to(window, cx);
                    }
                }))
        })
        .when(highlighted, |this| {
            this.bg(col(palette.selection_fill()))
                .border_l_2()
                .border_color(col(palette.accent))
                .pl_2()
        })
        .when(anchor.is_some(), |this| this.anchor_scroll(anchor))
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseDownEvent, _window, cx| {
                this.open_message_menu(index, id, event.position, cx);
            }),
        )
        .child(
            canvas(
                |_, _, _| (),
                move |bounds, _, _, _| {
                    row_bounds.borrow_mut().insert((index, id), bounds);
                },
            )
            .absolute()
            .top_0()
            .left_0()
            .size_full(),
        )
        .when_some(action_bar, |this, bar| this.child(bar))
        .child(avatar)
        .child(inner)
        .into_any_element()
}

fn pending_attachment_list(
    palette: Palette,
    index: usize,
    send_id: &str,
    files: &[PendingAttachmentDisplay],
    direct: bool,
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
            .text_xs()
            .text_color(col(if file.failed {
                palette.danger()
            } else {
                palette.muted()
            }))
            .child(format!(
                "{} · {} · {}",
                file.name,
                media::format_size(file.size),
                file.status
            ));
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
                    this.retry_pending_attachment(
                        index,
                        &retry_send,
                        &retry_attachment,
                        direct,
                        cx,
                    );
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
                    this.cancel_pending_attachment(
                        index,
                        &cancel_send,
                        &cancel_attachment,
                        direct,
                        cx,
                    );
                })),
            );
        }
        list = list.child(item);
    }
    list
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
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(col(palette.hairline()))
                    .bg(col(palette.surface))
                    .px_2()
                    .py_1()
                    .text_xs()
                    .text_color(col(palette.text))
                    .child(format!(
                        "{} · {} · Queued",
                        attachment.name,
                        media::format_size(attachment.bytes.len() as u64)
                    ))
                    .child(
                        div()
                            .id(format!("attachment-remove-{}", attachment.id))
                            .aria_label(format!("Remove {}", attachment.name))
                            .cursor_pointer()
                            .text_color(col(palette.muted()))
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
                        .cursor_pointer()
                        .rounded(px(6.0))
                        .border_1()
                        .border_color(col(palette.hairline()))
                        .px_2()
                        .py_1()
                        .text_xs()
                        .text_color(col(palette.secondary_text()))
                        .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)))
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
                            .cursor_pointer()
                            .text_color(col(palette.muted()))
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
                        .focus(|style| style.bg(col(palette.hover())).text_color(col(palette.text)))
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
    fn render_quick_switcher(
        &mut self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.quick_switcher_open {
            return None;
        }
        let query = self.quick_switcher_input.read(cx).value().to_owned();
        let entries = self.quick_switcher_filtered(&query);
        let selected_index = self
            .quick_switcher_selected
            .min(entries.len().saturating_sub(1));
        let results_scroll = self.quick_switcher_scroll.clone();
        let mut results = div()
            .id("quick-switcher-results")
            .flex()
            .flex_col()
            .gap_1()
            .max_h(px(340.0))
            .track_scroll(&results_scroll)
            .overflow_y_scroll()
            .p_1();
        if entries.is_empty() {
            results = results.child(
                div()
                    .px_3()
                    .py_4()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child("No matching servers, channels, or direct messages."),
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
                        .rounded(px(8.0))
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
                        .py_2()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .hover(|style| style.bg(col(palette.hover())))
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
            .child(self.quick_switcher_input.clone());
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
                    .when(!enabled, |this| ui::disabled(this, palette))
                    .on_click(cx.listener(move |this, _event, _window, cx| {
                        this.activate_conversation_menu(mark_read, cx);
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
}

impl Render for ShellState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
        if self.focus_quick_switcher {
            self.focus_quick_switcher = false;
            if self.quick_switcher_open {
                window.focus(&self.quick_switcher_input.read(cx).focus_handle(cx), cx);
            }
        }
        if self.focus_composer {
            self.focus_composer = false;
            let archived = self
                .selected
                .and_then(|index| self.servers.get(index))
                .map(|server| {
                    server.chat.direct.open.is_none() && server.selected_channel_archived()
                })
                .unwrap_or(true);
            if !archived {
                window.focus(&self.composer_input().read(cx).focus_handle(cx), cx);
            }
        }
        if let Some(field) = self.focus_join.take() {
            let entity = match field {
                JoinField::Origin => &self.join_origin,
                JoinField::Invite => &self.join_invite,
                JoinField::DisplayName => &self.join_display_name,
                JoinField::Username => &self.join_username,
                JoinField::ResetToken => &self.join_reset_token,
                JoinField::Password => &self.join_password,
                JoinField::Submit => {
                    window.focus(&self.join_password.read(cx).focus_handle(cx), cx);
                    &self.join_password
                }
            };
            window.focus(&entity.read(cx).focus_handle(cx), cx);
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
        self.ensure_thumbnails();
        self.ensure_attachment_images();
        let palette = self.palette();
        self.sync_form_palette(palette, cx);
        let default = Palette::DEFAULT;
        let wide = window.bounds().size.width >= px(760.0);

        let tile = |state: &Self, index: usize, cx: &mut Context<Self>| {
            let server = &state.servers[index];
            let selected = state.selected == Some(index) && !state.dm_view;
            let icon = server
                .server_icon
                .as_deref()
                .and_then(|url| state.thumbnails.get(url))
                .cloned();
            div()
                .id(format!("gpui-tile-{index}"))
                .size(px(44.0))
                .rounded(px(12.0))
                .bg(col(default.raised()))
                .when(selected, |this| {
                    this.bg(col(default.selection_fill()))
                        .border_2()
                        .border_color(col(default.accent))
                })
                .when(!selected, |this| {
                    this.border_1()
                        .border_color(col(default.hairline()))
                        .hover(|style| {
                            style
                                .bg(col(default.hover()))
                                .border_color(col(default.outline()))
                        })
                })
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .text_color(col(if selected {
                    default.text
                } else {
                    default.secondary_text()
                }))
                .text_sm()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .on_click(cx.listener(move |this, _event, _window, cx| {
                    this.open_server(index, cx);
                }))
                .child(if let Some(icon) = icon {
                    img(icon)
                        .size(px(36.0))
                        .rounded(px(9.0))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                } else {
                    server.tile_label().into_any_element()
                })
        };

        let pane = {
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
                                    .text_color(col(palette.secondary_text()))
                                    .child("No credential is stored for this server on this device. Sign in again to reconnect."),
                            )
                            .child(
                                ui::button(
                                    palette,
                                    "sign-in-again",
                                    "Sign in",
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(move |this, _ev, _w, cx| {
                                    this.signin_for(signin_idx, cx);
                                })),
                            ),
                    );
                } else if let Some(message) = &server.unavailable {
                    let retry_origin = origin.clone();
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
                                    .child("Server unavailable"),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(col(palette.muted()))
                                    .child("Reconnecting automatically"),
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
                                    .text_color(col(palette.secondary_text()))
                                    .child(message.clone()),
                            )
                            .child(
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
                } else if self.dm_view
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
                            .min_h(px(52.0))
                            .bg(col(palette.surface))
                            .border_b_1()
                            .border_color(col(palette.hairline()))
                            .child(
                                div()
                                    .id(format!("dm-author-avatar-{index}"))
                                    .debug_selector(move || format!("dm-author-avatar-{index}"))
                                    .cursor_pointer()
                                    .rounded_full()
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
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(col(if available {
                                        palette.muted()
                                    } else {
                                        palette.danger()
                                    }))
                                    .child(if available {
                                        "Direct message"
                                    } else {
                                        "Member unavailable"
                                    }),
                            ),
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
                                            .child(
                                                "Text disconnected — reconnecting automatically",
                                            ),
                                    )
                                    .child(
                                        ui::button(
                                            palette,
                                            "dm-reconnect-btn",
                                            "Reconnect now",
                                            ui::ButtonKind::Secondary,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _ev, _w, _cx| {
                                                let _ = this.commands.send(Command::Text(
                                                    reconnect_origin.clone(),
                                                    generation,
                                                    text::Command::Reconnect,
                                                ));
                                            }),
                                        ),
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
                            let avatar =
                                member_avatar_image(Some(server), &self.thumbnails, &author_id)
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
                    let presentations = row_presentations(&visible, open.unread_divider, today);
                    let at_bottom = open.scroll.offset().y <= -open.scroll.max_offset().y + px(2.0);
                    let anchors: Rc<HashMap<i64, ScrollAnchor>> = Rc::new(
                        open.messages
                            .keys()
                            .map(|id| (*id, ScrollAnchor::for_handle(open.scroll.clone())))
                            .collect(),
                    );
                    let online = matches!(server.chat.connection, Conn::Online(_));
                    let pending_rows: Vec<(
                        String,
                        String,
                        Vec<PendingAttachmentDisplay>,
                        String,
                        bool,
                    )> = server
                        .chat
                        .direct
                        .pending
                        .iter()
                        .filter(|item| item.conversation_id == conversation_id)
                        .map(|item| {
                            let (text, retryable) = match &item.status {
                                SendStatus::Uploading => {
                                    ("Uploading attachments…".to_owned(), false)
                                }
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
                    let mut messages_column = div().flex().flex_col().gap_2().px_2().py_3();
                    if open.awaiting.is_some() {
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
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        if let Some(index) = this.selected {
                                            this.read_direct(index, Some(oldest));
                                            cx.notify();
                                        }
                                    },
                                )),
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
                            .on_click(cx.listener(
                                move |this, _ev, _w, cx| {
                                    if let Some(index) = this.selected {
                                        this.read_direct(index, None);
                                        cx.notify();
                                    }
                                },
                            )),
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
                    let actions_enabled =
                        online && self.editing.is_none() && !self.attachment_picking;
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
                            self.highlight_message == Some(id),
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
                            ));
                        }
                        if !files.is_empty() {
                            row = row.child(pending_attachment_list(
                                palette, index, &send_id, &files, true, cx,
                            ));
                        }
                        row = row.child(
                            div()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child(status_text),
                        );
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
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        if let Some(index) = this.selected {
                                            this.retry_direct_pending(index, &retry_id);
                                            cx.notify();
                                        }
                                    },
                                )),
                            );
                        }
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
                                .on_scroll(cx.listener(
                                    move |this, _ev: &ScrollEvent, _window, cx| {
                                        this.note_scrolled(index);
                                        cx.notify();
                                    },
                                )),
                            messages_column,
                        ),
                    );
                    if !at_bottom {
                        column = column.child(
                            div().flex().justify_end().px_4().pb_2().child(
                                ui::button(
                                    palette,
                                    "jump-present-btn",
                                    jump_present_label(open.unseen_count),
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        if let Some(index) = this.selected {
                                            this.jump_to_present(index);
                                            cx.notify();
                                        }
                                    },
                                )),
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
                            include_bytes!("../assets/paperclip.svg"),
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
                            include_bytes!("../assets/smile.svg"),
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
                                palette.accent
                            } else {
                                palette.outline()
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
                            .min_h(px(52.0))
                            .bg(col(palette.surface))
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
                            .child(div().text_xs().text_color(col(palette.muted())).child(
                                if archived {
                                    "Archived channel"
                                } else {
                                    "Text channel"
                                },
                            )),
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
                                            .child(
                                                "Text disconnected — reconnecting automatically",
                                            ),
                                    )
                                    .child(
                                        ui::button(
                                            palette,
                                            "reconnect-btn",
                                            "Reconnect now",
                                            ui::ButtonKind::Secondary,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _ev, _w, _cx| {
                                                let _ = this.commands.send(Command::Text(
                                                    origin.clone(),
                                                    generation,
                                                    text::Command::Reconnect,
                                                ));
                                            }),
                                        ),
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
                        column =
                            column.child(ui::notice(palette, ui::NoticeTone::Info, notice.clone()));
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
                        row_presentations(&visible, conversation.unread_divider, today);
                    let at_bottom = server.chat.scroll.offset().y
                        <= -server.chat.scroll.max_offset().y + px(2.0);
                    let anchors: Rc<HashMap<i64, ScrollAnchor>> = Rc::new(
                        conversation
                            .messages
                            .keys()
                            .map(|id| (*id, ScrollAnchor::for_handle(server.chat.scroll.clone())))
                            .collect(),
                    );
                    let online = matches!(server.chat.connection, Conn::Online(_));
                    let pending_rows: Vec<(
                        String,
                        String,
                        Vec<PendingAttachmentDisplay>,
                        String,
                        bool,
                    )> = server
                        .chat
                        .pending
                        .iter()
                        .filter(|item| item.channel_id == channel_id)
                        .map(|item| {
                            let (text, retryable) = match &item.status {
                                SendStatus::Uploading => {
                                    ("Uploading attachments…".to_owned(), false)
                                }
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
                    let mut messages_column = div().flex().flex_col().gap_2().px_2().py_3();
                    if conversation.awaiting.is_some() {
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
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        if let Some(idx) = this.selected {
                                            this.read_page(idx, Some(oldest));
                                            this.reconcile_server(idx);
                                            cx.notify();
                                        }
                                    },
                                )),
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
                            .on_click(cx.listener(
                                move |this, _ev, _w, cx| {
                                    if let Some(idx) = this.selected {
                                        this.read_page(idx, None);
                                        this.reconcile_server(idx);
                                        cx.notify();
                                    }
                                },
                            )),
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
                    let actions_enabled =
                        online && self.editing.is_none() && !self.attachment_picking;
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
                            self.highlight_message == Some(id),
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
                            ));
                        }
                        if !files.is_empty() {
                            row = row.child(pending_attachment_list(
                                palette, index, &send_id, &files, false, cx,
                            ));
                        }
                        row = row.child(
                            div()
                                .text_xs()
                                .text_color(col(palette.muted()))
                                .child(status_text),
                        );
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
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        if let Some(idx) = this.selected {
                                            this.retry_pending(idx, &retry_id);
                                            cx.notify();
                                        }
                                    },
                                )),
                            );
                        }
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
                                .on_scroll(cx.listener(
                                    move |this, _ev: &ScrollEvent, _window, cx| {
                                        this.note_scrolled(index);
                                        cx.notify();
                                    },
                                )),
                            messages_column,
                        ),
                    );
                    if !at_bottom {
                        column = column.child(
                            div().flex().justify_end().px_4().pb_2().child(
                                ui::button(
                                    palette,
                                    "jump-present-btn",
                                    jump_present_label(conversation.unseen_count),
                                    ui::ButtonKind::Secondary,
                                )
                                .on_click(cx.listener(
                                    move |this, _ev, _w, cx| {
                                        if let Some(index) = this.selected {
                                            this.jump_to_present(index);
                                            cx.notify();
                                        }
                                    },
                                )),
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
                            include_bytes!("../assets/paperclip.svg"),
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
                            include_bytes!("../assets/at-sign.svg"),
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
                            include_bytes!("../assets/smile.svg"),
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
                                palette.accent
                            } else {
                                palette.outline()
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
            column
        };

        let normal = !self.worker_stopped && self.profile_error.is_none();
        let pane = if normal && self.show_join {
            self.render_join_pane(cx)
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

        let body = if wide {
            if self.servers.is_empty() {
                div().flex().flex_col().flex_1().min_h_0().child(pane)
            } else {
                let mut rail_children = vec![
                    div()
                        .size(px(34.0))
                        .rounded(px(10.0))
                        .bg(col(default.accent))
                        .text_color(col(default.accent_ink()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_lg()
                        .font_weight(gpui::FontWeight::BOLD)
                        .child("V")
                        .into_any_element(),
                ];
                rail_children.push(
                    div()
                        .id("dm-view-rail")
                        .size(px(44.0))
                        .rounded(px(12.0))
                        .bg(col(if self.dm_view {
                            default.selection_fill()
                        } else {
                            default.raised()
                        }))
                        .when(self.dm_view, |this| {
                            this.border_2().border_color(col(default.accent))
                        })
                        .when(!self.dm_view, |this| {
                            this.border_1()
                                .border_color(col(default.hairline()))
                                .hover(|style| {
                                    style
                                        .bg(col(default.hover()))
                                        .border_color(col(default.outline()))
                                })
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(col(if self.dm_view {
                            default.text
                        } else {
                            default.secondary_text()
                        }))
                        .text_xs()
                        .font_weight(gpui::FontWeight::BOLD)
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.open_dm_view(cx);
                        }))
                        .child("DM")
                        .into_any_element(),
                );
                for index in 0..self.servers.len() {
                    rail_children.push(tile(self, index, cx).into_any_element());
                }
                rail_children.push(
                    div()
                        .id("add-server-rail")
                        .size(px(44.0))
                        .rounded(px(12.0))
                        .bg(col(default.raised()))
                        .border_1()
                        .border_color(col(default.hairline()))
                        .when(self.show_join, |this| {
                            this.bg(col(default.input_bg()))
                                .border_color(col(default.outline()))
                                .text_color(col(default.muted()))
                        })
                        .when(!self.show_join, |this| {
                            this.hover(|style| {
                                style
                                    .bg(col(default.hover()))
                                    .border_color(col(default.outline()))
                            })
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(col(default.secondary_text()))
                        .text_lg()
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            if !this.show_join {
                                this.open_join(cx);
                            }
                        }))
                        .child("+")
                        .into_any_element(),
                );
                rail_children.push(div().flex_1().into_any_element());
                rail_children.push(
                    div()
                        .id("settings-open-rail")
                        .debug_selector(|| "settings-open-rail".into())
                        .role(gpui::Role::Button)
                        .aria_label("Settings")
                        .focusable()
                        .size(px(44.0))
                        .rounded(px(12.0))
                        .bg(col(if self.show_settings {
                            default.selection_fill()
                        } else {
                            default.raised()
                        }))
                        .when(self.show_settings, |this| {
                            this.border_2().border_color(col(default.accent))
                        })
                        .when(!self.show_settings, |this| {
                            this.border_1()
                                .border_color(col(default.hairline()))
                                .hover(|style| {
                                    style
                                        .bg(col(default.hover()))
                                        .border_color(col(default.outline()))
                                })
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(col(if self.show_settings {
                            default.text
                        } else {
                            default.secondary_text()
                        }))
                        .text_lg()
                        .focus(|this| {
                            this.border_color(col(default.accent))
                                .bg(col(default.hover()))
                        })
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            this.toggle_settings(window, cx);
                        }))
                        .child("\u{2699}")
                        .into_any_element(),
                );
                let rail = div()
                    .w(px(68.0))
                    .h_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .pt_4()
                    .pb_3()
                    .bg(col(default.window_fill()))
                    .border_r_1()
                    .border_color(col(default.hairline()))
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
                let sidebar_initial = sidebar_name
                    .chars()
                    .find(|c| c.is_alphanumeric())
                    .map(|c| c.to_uppercase().to_string())
                    .unwrap_or_else(|| "?".to_owned());
                let mut sidebar = div()
                    .id("sidebar-scroll")
                    .debug_selector(|| "sidebar-scroll".into())
                    .w(px(240.0))
                    .h_full()
                    .min_h_0()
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
                            .child(if let Some(icon) = sidebar_icon {
                                img(icon)
                                    .size(px(28.0))
                                    .rounded(px(8.0))
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element()
                            } else {
                                div()
                                    .size(px(28.0))
                                    .rounded(px(8.0))
                                    .bg(col(palette.raised()))
                                    .border_1()
                                    .border_color(col(palette.hairline()))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(col(palette.accent_text()))
                                    .child(sidebar_initial)
                                    .into_any_element()
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .text_color(col(palette.text))
                                    .child(sidebar_name.clone()),
                            ),
                    )
                    .child(ui::section_label(palette.muted(), "TEXT CHANNELS"));
                for (id, name) in &text_rows {
                    let row_id = id.clone();
                    let debug_row = row_id.clone();
                    let is_selected = selected_id_now.as_deref() == Some(id.as_str());
                    let marker = self.channel_marker(self.selected.unwrap_or(0), id);
                    let mut row = div()
                        .id(format!("channel-{row_id}"))
                        .debug_selector(move || format!("channel-{debug_row}"))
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
                                    cx.notify();
                                }
                            }),
                        )
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.select_channel(row_id.clone(), cx);
                        }))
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
                                        cx.notify();
                                    }
                                }),
                            )
                            .on_click(cx.listener(move |this, _ev, _w, cx| {
                                this.select_channel(row_id.clone(), cx);
                            }))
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
                    sidebar = sidebar.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("None"),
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
                                    .child(if in_call { "●" } else { "○" }),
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
                                    .when(!in_call, |this| {
                                        this.border_1()
                                            .border_color(col(palette.hairline()))
                                            .text_color(col(palette.muted()))
                                    })
                                    .child(if in_call { "In call" } else { "Join" }),
                            ),
                    );
                    if let Some((_, Some(parts))) = presence_rows.iter().find(|(pid, _)| pid == id)
                    {
                        if parts.is_empty() {
                            sidebar = sidebar.child(
                                div()
                                    .px_6()
                                    .py_1()
                                    .text_xs()
                                    .text_color(col(palette.muted()))
                                    .child("Empty"),
                            );
                        }
                        let roster_server = self.selected.and_then(|index| self.servers.get(index));
                        for (member_id, display_name, speaking, muted) in parts {
                            let avatar =
                                member_avatar_image(roster_server, &self.thumbnails, member_id);
                            let Some(roster) = roster_server else {
                                continue;
                            };
                            let is_self = roster.self_id == *member_id;
                            let gain = self.member_gain(&roster.origin, member_id);
                            let gain_open = self.gain_open.as_ref().is_some_and(|(origin, id)| {
                                origin == &roster.origin && id == member_id
                            });
                            sidebar = sidebar.child(participant_row(
                                palette,
                                &roster.origin,
                                member_id,
                                display_name,
                                *speaking,
                                *muted,
                                avatar.as_ref(),
                                is_self,
                                gain,
                                gain_open,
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
                    .w(px(208.0))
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
                    members_sidebar = members_sidebar.child(
                        div()
                            .px_2()
                            .py_1()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("No members."),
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
                    let mut row = div()
                        .id(format!("member-{member_id}"))
                        .debug_selector(move || format!("member-{member_debug}"))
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
                    members_sidebar = members_sidebar.child(row);
                }

                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(rail)
                    .when(!self.show_join, |this| this.child(left_sidebar))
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
                    .when(!self.show_join && !self.dm_view, |this| {
                        this.child(members_sidebar)
                    })
            }
        } else {
            if self.servers.is_empty() {
                div().flex().flex_col().flex_1().min_h_0().child(pane)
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
                    .border_color(col(default.hairline()))
                    .child(
                        div()
                            .size(px(30.0))
                            .rounded(px(9.0))
                            .bg(col(default.accent))
                            .text_color(col(default.accent_ink()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_sm()
                            .font_weight(gpui::FontWeight::BOLD)
                            .child("V"),
                    );
                top = top.child(
                    div()
                        .id("dm-view-narrow")
                        .cursor_pointer()
                        .rounded(px(9.0))
                        .border_1()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .when(self.dm_view, |this| {
                            this.bg(col(default.selection_fill()))
                                .border_color(col(default.accent))
                                .text_color(col(default.text))
                        })
                        .when(!self.dm_view, |this| {
                            this.bg(col(default.raised()))
                                .border_color(col(default.hairline()))
                                .text_color(col(default.secondary_text()))
                                .hover(|style| {
                                    style
                                        .bg(col(default.hover()))
                                        .border_color(col(default.outline()))
                                })
                        })
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.open_dm_view(cx);
                        }))
                        .child("DMs"),
                );
                for index in 0..self.servers.len() {
                    top = top.child(tile(self, index, cx));
                }
                top = top
                    .child(div().flex_1())
                    .child(
                        ui::button(
                            default,
                            "add-server-narrow",
                            "Add server",
                            ui::ButtonKind::Secondary,
                        )
                        .when(self.show_join, |this| ui::disabled(this, default))
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            if !this.show_join {
                                this.open_join(cx);
                            }
                        })),
                    )
                    .child(
                        ui::button(
                            default,
                            "settings-open-narrow",
                            "Settings",
                            ui::ButtonKind::Secondary,
                        )
                        .focusable()
                        .when(self.show_settings, |this| {
                            this.bg(col(default.selection_fill()))
                                .border_color(col(default.accent))
                                .text_color(col(default.text))
                        })
                        .on_click(cx.listener(|this, _ev, window, cx| {
                            this.toggle_settings(window, cx);
                        })),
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
                for (id, name) in &chip_rows {
                    let row_id = id.clone();
                    let is_selected = selected_id_now.as_deref() == Some(id.as_str());
                    let marker = self.channel_marker(self.selected.unwrap_or(0), id);
                    let mut chip = div()
                        .id(format!("chip-{row_id}"))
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
                                    cx.notify();
                                }
                            }),
                        )
                        .on_click(cx.listener(move |this, _ev, _w, cx| {
                            this.select_channel(row_id.clone(), cx);
                        }))
                        .child(
                            div()
                                .text_color(col(if is_selected {
                                    palette.text
                                } else {
                                    palette.muted()
                                }))
                                .child("#"),
                        )
                        .child(name.clone());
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
                    voice_section = voice_section.child(
                        div()
                            .px_2()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("None"),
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
                            .px_2()
                            .text_xs()
                            .text_color(col(palette.muted()))
                            .child("Presence unavailable"),
                    );
                }
                for (_pid, entry) in &presence_rows {
                    if let Some(parts) = entry {
                        let roster_server = self.selected.and_then(|index| self.servers.get(index));
                        for (member_id, display_name, speaking, muted) in parts {
                            let avatar =
                                member_avatar_image(roster_server, &self.thumbnails, member_id);
                            let Some(roster) = roster_server else {
                                continue;
                            };
                            let is_self = roster.self_id == *member_id;
                            let gain = self.member_gain(&roster.origin, member_id);
                            let gain_open = self.gain_open.as_ref().is_some_and(|(origin, id)| {
                                origin == &roster.origin && id == member_id
                            });
                            voice_section = voice_section.child(participant_row(
                                palette,
                                &roster.origin,
                                member_id,
                                display_name,
                                *speaking,
                                *muted,
                                avatar.as_ref(),
                                is_self,
                                gain,
                                gain_open,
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
                    .when(!self.show_join && !self.dm_view, |this| this.child(chips))
                    .when(!self.show_join && self.dm_view, |this| {
                        this.child(dm_section)
                    })
                    .when(!self.show_join && !self.dm_view, |this| {
                        this.child(voice_section)
                    })
                    .child(div().flex().flex_col().flex_1().min_h_0().child(pane))
            }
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
            let bar_fill = if self.voice.active().is_some() {
                call_palette.call_fill()
            } else {
                call_palette.surface
            };
            let mut bar = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .bg(col(bar_fill))
                .border_t_1()
                .border_color(col(call_palette.hairline()))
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
                                    .text_color(col(call_palette.success()))
                                    .child(if call.connected {
                                        "VOICE CONNECTED"
                                    } else {
                                        "JOINING VOICE…"
                                    }),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(format!("{} / {}", call.server_name, call.channel.name)),
                            ),
                    )
                    .child(div().text_xs().text_color(col(call_palette.muted())).child(
                        if other_server {
                            format!("{mic_line} · Other server")
                        } else {
                            mic_line
                        },
                    ));
                if !wide {
                    info = info.flex_shrink_0();
                }
                let mute_label = if call.muted {
                    "Unmute microphone"
                } else {
                    "Mute microphone"
                };
                bar = bar
                    .child(info)
                    .child(
                        ui::button(
                            call_palette,
                            "voice-mute-btn",
                            mute_label,
                            ui::ButtonKind::Secondary,
                        )
                        .when(!call.connected, |this| ui::disabled(this, call_palette))
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.toggle_mute_voice(cx);
                        })),
                    )
                    .child(
                        ui::button(
                            call_palette,
                            "voice-leave-btn",
                            "Leave voice",
                            ui::ButtonKind::Danger,
                        )
                        .on_click(cx.listener(|this, _ev, _w, cx| {
                            this.leave_voice(cx);
                        })),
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
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(col(call_palette.muted()))
                                    .child(origin.as_str().trim_end_matches('/').to_owned()),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(6.0))
                                    .border_1()
                                    .border_color(col(mix(
                                        call_palette.surface,
                                        call_palette.danger(),
                                        0.45,
                                    )))
                                    .text_xs()
                                    .text_color(col(call_palette.danger()))
                                    .child(message.clone()),
                            );
                    }
                    _ => {
                        bar = bar.child(
                            div()
                                .text_xs()
                                .text_color(col(call_palette.muted()))
                                .child("Not in a voice channel"),
                        );
                    }
                }
            } else {
                bar = bar.child(
                    div()
                        .text_xs()
                        .text_color(col(call_palette.muted()))
                        .child("Not in a voice channel"),
                );
            }
            bar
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

        if let Some(modal) = self.render_image_modal(palette, cx) {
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
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                let modifiers = &event.keystroke.modifiers;
                let primary = if cfg!(target_os = "macos") {
                    modifiers.platform
                } else {
                    modifiers.control
                };
                if primary && !modifiers.alt && !modifiers.shift && key == "k" {
                    this.open_quick_switcher(window, cx);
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
                    && (key == "up" || key == "down")
                    && !this.show_settings
                    && this.image_modal.is_none()
                    && !this.quick_switcher_open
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
                if key == "escape" && this.quick_switcher_open {
                    this.close_quick_switcher(window, cx);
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
                if key == "escape" && this.dm_filter.is_some() {
                    this.dm_filter = None;
                    cx.notify();
                    cx.stop_propagation();
                    return;
                }
                if key == "tab" {
                    if this.show_settings {
                        this.trap_settings_tab(event.keystroke.modifiers.shift, window, cx);
                    } else if event.keystroke.modifiers.shift {
                        window.focus_prev(cx);
                    } else {
                        window.focus_next(cx);
                    }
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
            .font_family("Helvetica")
            .size_full()
            .flex()
            .flex_col()
            .bg(col(palette.background))
            .text_color(col(palette.text))
            .child(body)
            .children(overlays)
            .child(voice_bar)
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

pub fn run(profile: Profile) -> Result<(), String> {
    // Tungstenite traces the serialized upgrade request, including
    // sensitive headers; keep trace logging off if a logger is connected.
    log::set_max_level(log::max_level().min(log::LevelFilter::Debug));
    let profile_dir = profile.directory().to_path_buf();
    if let Ok(executable) = std::env::current_exe() {
        update::cleanup_stale_artifacts(&executable);
    }
    let dm_reads = load_dm_reads(&profile_dir);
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
                        profile_dir.clone(),
                        dm_reads.clone(),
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
                                        let changed = view.periodic_tick(cx);
                                        view.maybe_auto_check_update(cx);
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
            input.handle_key(&key_event("a", Some("a"), false, false), None, cx);
            input.handle_key(&key_event("space", Some(" "), false, false), None, cx);
            input.handle_key(&key_event("a", Some("A"), false, true), None, cx);
            assert_eq!(input.content, "a A");
        });
    }

    #[gpui::test]
    fn backspace_selection_and_undo(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInput::new(cx));
        input.update(cx, |input, cx| {
            input.set_content("hello".into(), String::new(), cx);
            input.handle_key(&key_event("backspace", None, false, false), None, cx);
            assert_eq!(input.content, "hell");
            input.handle_key(&key_event("a", None, true, false), None, cx);
            input.handle_key(&key_event("x", Some("x"), false, false), None, cx);
            assert_eq!(input.content, "x");
            input.handle_key(&key_event("z", None, true, false), None, cx);
            assert_eq!(input.content, "hell");
        });
    }

    #[test]
    fn join_form_validation() {
        // Bad origin rejected first for every mode.
        assert!(matches!(
            build_join_command(JoinMode::SignIn, "http://x", "", "", "u", "", "password1"),
            Err((_, JoinField::Origin))
        ));
        // Join mode: each required field maps to its focus target.
        assert!(matches!(
            build_join_command(
                JoinMode::Join,
                "https://v.example",
                " ",
                "D",
                "u",
                "",
                "password1"
            ),
            Err((_, JoinField::Invite))
        ));
        assert!(matches!(
            build_join_command(
                JoinMode::Join,
                "https://v.example",
                "inv",
                "",
                "u",
                "",
                "password1"
            ),
            Err((_, JoinField::DisplayName))
        ));
        assert!(matches!(
            build_join_command(
                JoinMode::Join,
                "https://v.example",
                "inv",
                "D",
                " ",
                "",
                "password1"
            ),
            Err((_, JoinField::Username))
        ));
        for bad in ["1234567", &"x".repeat(129)] {
            assert!(matches!(
                build_join_command(
                    JoinMode::Join,
                    "https://v.example",
                    "inv",
                    "D",
                    "u",
                    "",
                    bad
                ),
                Err((_, JoinField::Password))
            ));
        }
        for good in ["12345678", &"x".repeat(128)] {
            assert!(matches!(
                build_join_command(JoinMode::Join, "https://v.example", "inv", "D", " u ", "", good),
                Ok(Command::Join(_, JoinRequest { username, .. })) if username == "u"
            ));
        }
        // Sign-in mode: empty password reported on Password.
        assert!(matches!(
            build_join_command(
                JoinMode::SignIn,
                "https://v.example",
                "",
                "",
                "user",
                "",
                ""
            ),
            Err((_, JoinField::Password))
        ));
        // Reset mode: token required; password is length-checked (8+).
        assert!(matches!(
            build_join_command(
                JoinMode::ResetPassword,
                "https://v.example",
                "",
                "",
                "user",
                "  ",
                "longpassword"
            ),
            Err((_, JoinField::ResetToken))
        ));
        assert!(matches!(
            build_join_command(
                JoinMode::ResetPassword,
                "https://v.example",
                "",
                "",
                "user",
                "tok",
                "short"
            ),
            Err((_, JoinField::Password))
        ));
        assert!(matches!(
            build_join_command(JoinMode::ResetPassword, "https://v.example", "", "", "user", " tok ", "longpassword"),
            Ok(Command::ResetPassword(_, ResetPasswordRequest { reset_token, .. })) if reset_token == "tok"
        ));
    }

    #[test]
    fn server_status_text_matches_egui() {
        let origin = Origin::parse("https://v.example").unwrap();
        let mut server = ShellServer {
            origin,
            name: None,
            emotes: Vec::new(),
            theme: None,
            server_icon: None,
            channels: Vec::new(),
            members: Vec::new(),
            membership: None,
            self_id: String::new(),
            generation: 0,
            upload_max_bytes: 0,
            signed_out: false,
            removed: None,
            unavailable: None,
            chat: ChatData::default(),
        };
        assert_eq!(server.status(), Some("Loading"));
        server.signed_out = true;
        assert_eq!(server.status(), Some("Signed out"));
        server.signed_out = false;
        server.removed = Some(true);
        assert_eq!(server.status(), Some("Removed"));
        server.removed = None;
        server.unavailable = Some("down".into());
        assert_eq!(server.status(), Some("Offline"));
        server.unavailable = None;
        server.membership = Some(Membership {
            id: "m".into(),
            display_name: "D".into(),
            username: None,
            is_admin: false,
            avatar: None,
        });
        server.chat.connection = Conn::Offline("bye".into());
        assert_eq!(server.status(), Some("Text offline"));
    }

    #[test]
    fn design_tokens_keep_contrast_across_themes() {
        let light = resolve_palette(Some(&theme("#3b5bdb", "#f5f5f5", "#ffffff", "#1f2328")));
        let saturated = Palette {
            accent: (255, 204, 0),
            background: (10, 12, 16),
            surface: (25, 29, 36),
            text: (240, 243, 248),
        };
        for palette in [Palette::DEFAULT, light, saturated] {
            for surface in [
                palette.canvas(),
                palette.window_fill(),
                palette.surface,
                palette.raised(),
                palette.input_bg(),
                palette.hover(),
                palette.row_hover(),
                palette.call_fill(),
                palette.selection_fill(),
            ] {
                assert!(
                    contrast_ratio(palette.text, surface) >= 4.5,
                    "text contrast on surface in {palette:?}"
                );
            }
            assert!(contrast_ratio(palette.accent_ink(), palette.accent) >= 4.5);
            let chrome = palette.chrome_backgrounds();
            for role in [
                "accent",
                "secondary",
                "muted",
                "danger",
                "success",
                "warning",
            ] {
                let color = match role {
                    "accent" => palette.accent_text(),
                    "secondary" => palette.secondary_text(),
                    "muted" => palette.muted(),
                    "danger" => palette.danger(),
                    "success" => palette.success(),
                    _ => palette.warning(),
                };
                assert!(
                    minimum_contrast(color, &chrome) >= 4.5,
                    "{role} contrast across chrome in {palette:?}"
                );
            }
            assert!(minimum_contrast(palette.outline(), &chrome) >= 3.0);
            let shades = [
                palette.canvas(),
                palette.window_fill(),
                palette.surface,
                palette.raised(),
            ];
            assert!(
                shades
                    .windows(2)
                    .all(|pair| { relative_luminance(pair[0]) <= relative_luminance(pair[1]) }),
                "surface shades ordered in {palette:?}"
            );
        }
    }

    #[test]
    fn accepted_mid_luminance_theme_keeps_semantic_roles_readable() {
        let palette = resolve_palette(Some(&theme("#3b5bdb", "#808080", "#8a8a8a", "#ffffff")));
        assert_eq!(palette.background, (128, 128, 128));
        let chrome = palette.chrome_backgrounds();
        for color in [
            palette.accent_text(),
            palette.secondary_text(),
            palette.muted(),
            palette.danger(),
            palette.success(),
            palette.warning(),
        ] {
            assert!(minimum_contrast(color, &chrome) >= 4.5);
        }
        assert!(minimum_contrast(palette.outline(), &chrome) >= 3.0);
        assert_ne!(palette.danger(), palette.success());
        assert_ne!(palette.success(), palette.warning());
    }

    #[test]
    fn derived_shades_stay_between_endpoints() {
        let palette = Palette::DEFAULT;
        assert_eq!(mix((0, 0, 0), (255, 255, 255), 0.0), (0, 0, 0));
        assert_eq!(mix((0, 0, 0), (255, 255, 255), 1.0), (255, 255, 255));
        assert_eq!(mix((0, 0, 0), (100, 200, 50), 0.5), (50, 100, 25));
        let luminance = relative_luminance;
        assert!(luminance(palette.background) < luminance(palette.window_fill()));
        assert!(luminance(palette.window_fill()) < luminance(palette.surface));
        assert!(luminance(palette.surface) < luminance(palette.muted()));
        assert!(luminance(palette.surface) < luminance(palette.call_fill()));
        assert!(luminance(palette.outline()) < luminance(palette.text));
        assert!(
            (contrast_ratio(palette.text, palette.background)
                - contrast_ratio(palette.background, palette.text))
            .abs()
                < 0.001
        );
        assert!(contrast_ratio(palette.text, palette.background) > 7.0);
    }
}

#[cfg(test)]
mod appearance_tests {
    use super::*;
    use crate::api::AppearanceError;
    use crate::worker::AppearanceResult;

    #[gpui::test]
    fn appearance_commands_and_replies_update_state(cx: &mut gpui::TestAppContext) {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let state = cx.new(|cx| {
            ShellState::new(
                sender,
                AudioSettings::default(),
                false,
                PathBuf::new(),
                HashMap::new(),
                cx,
            )
        });
        let origin = Origin::parse("https://voice.example.com").unwrap();
        state.update(cx, |state, cx| {
            assert_eq!(state.theme_accent.read(cx).value(), "#96a0ff");
            state.send_appearance(
                origin.clone(),
                AppearanceAction::SetTheme(ServerTheme {
                    accent: "#ff8800".into(),
                    background: "#101010".into(),
                    surface: "#202020".into(),
                    text: "#eeeeee".into(),
                }),
                cx,
            );
            assert!(state.appearance_busy.is_some());
            state.send_appearance(origin.clone(), AppearanceAction::RemoveAvatar, cx);
        });
        match receiver.try_recv() {
            Ok(Command::Appearance(command_origin, AppearanceAction::SetTheme(theme))) => {
                assert!(command_origin == origin);
                assert_eq!(theme.accent, "#ff8800");
            }
            _ => panic!("expected appearance command"),
        }
        assert!(
            receiver.try_recv().is_err(),
            "busy state must drop duplicates"
        );
        state.update(cx, |state, cx| {
            state.apply(
                Reply::Appearance {
                    origin: origin.clone(),
                    action: AppearanceKind::Theme,
                    result: Ok(AppearanceResult::ThemeCleared),
                },
                cx,
            );
            assert!(state.appearance_busy.is_none());
            assert_eq!(
                state.appearance_notice.as_ref().map(|(o, kind, notice)| {
                    (
                        o == &origin,
                        *kind == AppearanceKind::Theme,
                        notice.as_str(),
                    )
                }),
                Some((true, true, "Server theme applied."))
            );
            state.send_appearance(origin.clone(), AppearanceAction::UploadAvatar(vec![1]), cx);
            state.apply(
                Reply::Appearance {
                    origin: origin.clone(),
                    action: AppearanceKind::Avatar,
                    result: Err(AppearanceError::Rejected(
                        "That image is too large (1024x1024 limit).".into(),
                    )),
                },
                cx,
            );
            assert!(state.appearance_busy.is_none());
            assert_eq!(
                state.appearance_error.as_ref().map(|(o, kind, error)| {
                    (
                        o == &origin,
                        *kind == AppearanceKind::Avatar,
                        error.as_str(),
                    )
                }),
                Some((true, true, "That image is too large (1024x1024 limit)."))
            );
        });
    }

    #[gpui::test]
    fn admin_attachment_limits_form_parses_and_emits_setting(cx: &mut gpui::TestAppContext) {
        let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
        let state = cx.new(|cx| {
            ShellState::new(
                sender,
                AudioSettings::default(),
                false,
                PathBuf::new(),
                HashMap::new(),
                cx,
            )
        });
        let origin = Origin::parse("https://voice.example.com").unwrap();
        state.update(cx, |state, cx| {
            state.servers.push(ShellServer {
                origin: origin.clone(),
                emotes: Vec::new(),
                name: Some("Server".into()),
                theme: None,
                server_icon: None,
                channels: Vec::new(),
                members: Vec::new(),
                membership: Some(Membership {
                    id: "me".into(),
                    display_name: "Me".into(),
                    username: Some("me".into()),
                    is_admin: true,
                    avatar: None,
                }),
                self_id: "me".into(),
                generation: 0,
                upload_max_bytes: 8 * MIB,
                signed_out: false,
                removed: None,
                unavailable: None,
                chat: ChatData::default(),
            });
            state.selected = Some(0);
            state.admin_origin = Some(origin.clone());
            state.apply(
                Reply::AdminUpdated {
                    origin: origin.clone(),
                    data: AdminData::AttachmentLimits(AttachmentSettings {
                        upload_max_bytes: 16 * MIB,
                        storage_max_bytes: 512 * MIB,
                    }),
                },
                cx,
            );
            assert_eq!(state.attachment_upload_limit.read(cx).value(), "16");
            assert_eq!(state.attachment_storage_limit.read(cx).value(), "512");
            assert_eq!(state.servers[0].upload_max_bytes, 16 * MIB);
            assert!(state.admin_attachment_limits_for.as_ref() == Some(&origin));
            assert!(state.admin_attachment_notice.is_none());
            assert_eq!(format_limit_mib(1024 * 1024 + 512 * 1024), "1.5");
            assert_eq!(parse_limit_mib("1.5"), Ok(1024 * 1024 + 512 * 1024));
            state.attachment_upload_limit.update(cx, |input, cx| {
                input.set_content("32".into(), String::new(), cx)
            });
            state.attachment_storage_limit.update(cx, |input, cx| {
                input.set_content("1.5".into(), String::new(), cx)
            });
            state.submit_attachment_limits(origin.clone(), cx);
        });
        match receiver.try_recv() {
            Ok(Command::Admin(command_origin, AdminAction::SetAttachmentLimits(settings))) => {
                assert!(command_origin == origin);
                assert_eq!(settings.upload_max_bytes, 32 * MIB);
                assert_eq!(settings.storage_max_bytes, 1024 * 1024 + 512 * 1024);
            }
            _ => panic!("expected attachment limit update command"),
        }
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AdminUpdated {
                    origin: origin.clone(),
                    data: AdminData::AttachmentLimits(AttachmentSettings {
                        upload_max_bytes: 32 * MIB,
                        storage_max_bytes: MIB + MIB / 2,
                    }),
                },
                cx,
            );
            assert_eq!(
                state.admin_attachment_notice.as_deref(),
                Some("Attachment limits saved.")
            );
            assert_eq!(state.servers[0].upload_max_bytes, 32 * MIB);
            state.attachment_upload_limit.update(cx, |input, cx| {
                input.set_content("0.0001".into(), String::new(), cx)
            });
            state.submit_attachment_limits(origin, cx);
            assert_eq!(
                state.admin_attachment_error.as_deref(),
                Some("Upload limit must be between 1024 bytes and 256 MiB.")
            );
        });
        assert!(receiver.try_recv().is_err());
    }

    #[gpui::test]
    fn applied_theme_updates_server_and_form_immediately(cx: &mut gpui::TestAppContext) {
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let state = cx.new(|cx| {
            ShellState::new(
                sender,
                AudioSettings::default(),
                false,
                PathBuf::new(),
                HashMap::new(),
                cx,
            )
        });
        let origin = Origin::parse("https://voice.example.com").unwrap();
        let theme = ServerTheme {
            accent: "#ff8800".into(),
            background: "#2a0a0a".into(),
            surface: "#3d1111".into(),
            text: "#ffe8d6".into(),
        };
        state.update(cx, |state, cx| {
            state.servers.push(ShellServer {
                emotes: Vec::new(),
                origin: origin.clone(),
                name: Some("Server".into()),
                theme: None,
                server_icon: None,
                channels: Vec::new(),
                members: Vec::new(),
                membership: None,
                self_id: String::new(),
                generation: 0,
                upload_max_bytes: 100 * 1024 * 1024,
                signed_out: false,
                removed: None,
                unavailable: None,
                chat: ChatData::default(),
            });
            state.selected = Some(0);
            state.show_settings = true;
            state.sync_theme_form(cx);
            state.apply(
                Reply::Appearance {
                    origin: origin.clone(),
                    action: AppearanceKind::Theme,
                    result: Ok(AppearanceResult::ThemeSet(theme.clone())),
                },
                cx,
            );
            assert_eq!(state.servers[0].theme, Some(theme.clone()));
            assert_eq!(state.palette().accent, (255, 136, 0));
            assert_eq!(state.theme_accent.read(cx).value(), "#ff8800");
            state.apply(
                Reply::Appearance {
                    origin,
                    action: AppearanceKind::Theme,
                    result: Ok(AppearanceResult::ThemeCleared),
                },
                cx,
            );
            assert_eq!(state.servers[0].theme, None);
            assert_eq!(state.palette(), Palette::DEFAULT);
            assert_eq!(state.theme_accent.read(cx).value(), "#96a0ff");
        });
    }

    #[test]
    fn upload_file_read_is_bounded_to_two_mib() {
        let dir = tempfile::tempdir().unwrap();
        let small = dir.path().join("small.png");
        std::fs::write(&small, b"abc").unwrap();
        assert_eq!(read_upload_file(&small).unwrap(), b"abc");

        let empty = dir.path().join("empty.png");
        std::fs::write(&empty, b"").unwrap();
        assert!(read_upload_file(&empty).unwrap_err().contains("empty"));

        assert!(read_upload_file(dir.path()).is_err());

        let exact = dir.path().join("exact.png");
        std::fs::write(&exact, vec![1u8; MAX_UPLOAD_BYTES as usize]).unwrap();
        assert_eq!(
            read_upload_file(&exact).unwrap().len(),
            MAX_UPLOAD_BYTES as usize
        );

        let too_big = dir.path().join("big.png");
        std::fs::write(&too_big, vec![1u8; MAX_UPLOAD_BYTES as usize + 1]).unwrap();
        assert!(
            read_upload_file(&too_big)
                .unwrap_err()
                .contains("2 MiB limit")
        );
    }

    #[gpui::test]
    fn rendered_settings_update_panel_offers_check_and_restart(cx: &mut gpui::TestAppContext) {
        struct View(Entity<ShellState>);
        impl Render for View {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                self.0.clone()
            }
        }
        let (sender, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let state = cx.new(|cx| {
            let mut state = ShellState::new(
                sender,
                AudioSettings::default(),
                false,
                PathBuf::new(),
                HashMap::new(),
                cx,
            );
            state.show_settings = true;
            state.settings_section = SettingsSection::Account;
            state.update_config = Some(update::UpdateConfig {
                url: "https://example.com/update.json".to_owned(),
                public_key: vec![0; 32],
            });
            state.update_status = UpdateUi::Ready {
                update: update::AvailableUpdate {
                    version: "0.2.0".to_owned(),
                    notes: "Test notes".to_owned(),
                    asset: update::UpdateAsset {
                        url: "https://example.com/voice-client".to_owned(),
                        sha256: "00".repeat(32),
                        format: update::AssetFormat::Binary,
                    },
                },
                staged: PathBuf::from("/tmp/voice-client-update"),
            };
            state
        });
        let window = cx.add_window(|_, _| View(state.clone()));
        let mut view = gpui::VisualTestContext::from_window(*window, cx);
        view.run_until_parked();
        assert!(view.debug_bounds("update-restart").is_some());
        assert!(view.debug_bounds("update-check").is_none());
        state.update(cx, |state, cx| {
            state.update_status = UpdateUi::Idle;
            cx.notify();
        });
        view.run_until_parked();
        assert!(view.debug_bounds("update-check").is_some());
        assert!(view.debug_bounds("update-restart").is_none());
    }
}

#[cfg(test)]
mod dm_tests {
    use super::*;

    #[cfg(debug_assertions)]
    mod message_action_tests {
        include!("gpui_shell/message_action_tests.rs");
    }

    fn member(id: &str, name: &str) -> Membership {
        Membership {
            id: id.to_owned(),
            display_name: name.to_owned(),
            username: None,
            is_admin: false,
            avatar: None,
        }
    }

    fn message(
        id: i64,
        conversation_id: &str,
        author_id: &str,
        author_name: &str,
        body: &str,
        sent: i64,
    ) -> DirectMessage {
        DirectMessage {
            id,
            conversation_id: conversation_id.to_owned(),
            author_id: author_id.to_owned(),
            author_name: author_name.to_owned(),
            body: body.to_owned(),
            sent_at_unix_ms: Some(sent),
            edited_at_unix_ms: None,
            expires_in_ms: Some(60_000),
            reply_to: None,
            attachments: Vec::new(),
            preview: None,
        }
    }

    fn text_channel(id: &str, name: &str, archived: bool) -> Channel {
        Channel {
            id: id.to_owned(),
            name: name.to_owned(),
            kind: ChannelKind::Text,
            archived,
        }
    }

    fn channel_message(
        id: i64,
        channel_id: &str,
        author_id: &str,
        author_name: &str,
        body: &str,
        reply_to: Option<ReplyPreview>,
    ) -> VisibleMessage {
        VisibleMessage::from(TextMessage {
            id,
            channel_id: channel_id.to_owned(),
            author_id: author_id.to_owned(),
            author_name: author_name.to_owned(),
            body: body.to_owned(),
            sent_at_unix_ms: Some(1_700_000_000_000 + id),
            edited_at_unix_ms: None,
            expires_in_ms: None,
            reply_to,
            mentions: Vec::new(),
            attachments: Vec::new(),
            preview: None,
        })
    }

    fn conversation(
        id: &str,
        other: Membership,
        available: bool,
        last: Option<DirectMessage>,
    ) -> DirectConversation {
        DirectConversation {
            id: id.to_owned(),
            member: other,
            available,
            last_message: last,
            last_read_message_id: None,
            unread_count: 0,
            mention_count: 0,
        }
    }

    fn server(origin: &Options) -> ShellServer {
        ShellServer {
            origin: origin.origin.clone(),
            name: Some("Server".into()),
            theme: None,
            server_icon: None,
            emotes: Vec::new(),
            channels: Vec::new(),
            members: vec![
                member("me", "Me"),
                member("bob", "Bob"),
                member("carol", "Carol"),
                member("dave", "Dave"),
            ],
            membership: Some(member("me", "Me")),
            self_id: "me".into(),
            generation: 3,
            upload_max_bytes: 100 * 1024 * 1024,
            signed_out: false,
            removed: None,
            unavailable: None,
            chat: ChatData::default(),
        }
    }

    struct Options {
        origin: Origin,
    }

    fn state_with_server(
        cx: &mut gpui::TestAppContext,
        dir: &std::path::Path,
        reads: HashMap<String, i64>,
    ) -> (
        Entity<ShellState>,
        tokio::sync::mpsc::UnboundedReceiver<Command>,
    ) {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let state = cx.new(|cx| {
            ShellState::new(
                sender,
                AudioSettings::default(),
                false,
                dir.to_path_buf(),
                reads,
                cx,
            )
        });
        let origin = Origin::parse("https://dm.example").unwrap();
        state.update(cx, |state, _cx| {
            let mut shell = server(&Options {
                origin: origin.clone(),
            });
            shell.chat.connection = Conn::Online(7);
            state.servers.push(shell);
            state.selected = Some(0);
            state.loaded = true;
        });
        (state, receiver)
    }

    #[gpui::test]
    fn direct_list_open_history_and_server_markers(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let last_bob = message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000);
        let mut bob = conversation("c-bob", member("bob", "Bob"), true, Some(last_bob));
        bob.unread_count = 1;
        let conversations = vec![
            bob,
            conversation(
                "c-carol",
                member("carol", "Carol"),
                true,
                Some(message(7, "c-carol", "me", "Me", "yo", 1_700_000_007_000)),
            ),
        ];
        state.update(cx, |state, cx| {
            state.apply_text_event(0, TextEvent::DirectConversations { conversations }, cx);
            assert_eq!(state.servers[0].chat.direct.conversations.len(), 2);
            assert_eq!(state.servers[0].chat.direct.conversations[0].id, "c-bob");
            assert!(state.servers[0].chat.direct.list_loaded);
            state.select_dm(0, "c-bob".into(), cx);
            assert!(state.servers[0].chat.direct.open.is_some());
            assert_eq!(state.composer.read(cx).placeholder, "Message to Bob");
        });
        let mut marked = false;
        let mut read = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(_, 3, text::Command::Request { request, .. }) = command {
                match request {
                    TextRequest::DirectMarkRead {
                        conversation_id,
                        message_id,
                    } if conversation_id == "c-bob" && message_id == Some(9) => marked = true,
                    TextRequest::DirectRead {
                        conversation_id,
                        before: None,
                    } if conversation_id == "c-bob" => read = true,
                    _ => {}
                }
            }
        }
        assert!(marked, "opening an unread DM advances its server marker");
        assert!(read);
        assert!(load_dm_reads(dir.path()).is_empty());

        state.update(cx, |state, cx| {
            let mut updated = conversation(
                "c-bob",
                member("bob", "Bob"),
                true,
                Some(message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000)),
            );
            updated.last_read_message_id = Some(9);
            state.apply_text_event(
                0,
                TextEvent::DirectConversationUpdated {
                    conversation: updated,
                },
                cx,
            );
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: vec![
                        message(8, "c-bob", "bob", "Bob", "first", 1_700_000_008_000),
                        message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000),
                    ],
                    has_more: true,
                },
                cx,
            );
            let open = state.servers[0].chat.direct.open.as_ref().unwrap();
            assert!(open.loaded);
            assert_eq!(open.messages.len(), 2);
            assert_eq!(open.oldest, Some(8));
            assert!(open.has_more);
            assert!(open.awaiting.is_none());
            let conversation = state.servers[0]
                .chat
                .direct
                .conversations
                .iter()
                .find(|conversation| conversation.id == "c-bob")
                .unwrap();
            assert_eq!(conversation.last_read_message_id, Some(9));
            assert_eq!(conversation.unread_count, 0);
        });
    }

    #[gpui::test]
    fn direct_send_pending_accept_reject_retry(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
                },
                cx,
            );
            state.select_dm(0, "c-bob".into(), cx);
        });
        let _ = receiver.try_recv(); // DirectRead
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: Vec::new(),
                    has_more: false,
                },
                cx,
            );
            state.composer.update(cx, |input, cx| {
                input.set_content("hello bob".into(), String::new(), cx)
            });
            state.submit_composer(cx);
            assert_eq!(state.servers[0].chat.direct.pending.len(), 1);
            assert_eq!(state.composer.read(cx).content, "");
        });
        let (send_id, sent_body) = match receiver.try_recv() {
            Ok(Command::Text(
                _,
                3,
                text::Command::Request {
                    request:
                        TextRequest::DirectSend {
                            conversation_id,
                            send_id,
                            body,
                            ..
                        },
                    ..
                },
            )) => {
                assert_eq!(conversation_id, "c-bob");
                assert_eq!(body, "hello bob");
                (send_id, body)
            }
            other => panic!("expected direct send command, got {}", other.is_ok()),
        };
        assert!(!sent_body.is_empty());
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectAccepted {
                    send_id: send_id.clone(),
                    message: Some(message(
                        10,
                        "c-bob",
                        "me",
                        "Me",
                        "hello bob",
                        1_700_000_010_000,
                    )),
                },
                cx,
            );
            assert!(state.servers[0].chat.direct.pending.is_empty());
            let open = state.servers[0].chat.direct.open.as_ref().unwrap();
            assert!(open.messages.contains_key(&10));
            assert_eq!(
                state.servers[0].chat.direct.conversations[0]
                    .last_message
                    .as_ref()
                    .unwrap()
                    .id,
                10
            );
        });
        assert!(matches!(
            receiver.try_recv(),
            Ok(Command::Text(_, _, text::Command::Request {
                request: TextRequest::DirectMarkRead { conversation_id, message_id: Some(10) },
                ..
            })) if conversation_id == "c-bob"
        ));
        // Rejected pending sends are marked failed and can be retried.
        state.update(cx, |state, cx| {
            state.composer.update(cx, |input, cx| {
                input.set_content("retry me".into(), String::new(), cx)
            });
            state.submit_composer(cx);
        });
        let retry_id = match receiver.try_recv() {
            Ok(Command::Text(
                _,
                _,
                text::Command::Request {
                    request: TextRequest::DirectSend { send_id, .. },
                    ..
                },
            )) => send_id,
            _ => panic!("expected second direct send"),
        };
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::Rejected {
                    send_id: Some(retry_id.clone()),
                    message: "nope".into(),
                },
                cx,
            );
            let pending = &state.servers[0].chat.direct.pending;
            assert!(matches!(&pending[0].status, SendStatus::Failed(message) if message == "nope"));
            state.retry_direct_pending(0, &retry_id);
        });
        assert!(matches!(
            receiver.try_recv(),
            Ok(Command::Text(_, _, text::Command::Request { request: TextRequest::DirectSend { send_id, .. }, .. })) if send_id == retry_id
        ));
    }

    #[gpui::test]
    fn removed_member_keeps_history_but_blocks_send(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
                },
                cx,
            );
            state.select_dm(0, "c-bob".into(), cx);
        });
        let _ = receiver.try_recv();
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: vec![message(1, "c-bob", "bob", "Bob", "old", 1_700_000_001_000)],
                    has_more: false,
                },
                cx,
            );
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![conversation(
                        "c-bob",
                        member("bob", "Bob"),
                        false,
                        Some(message(1, "c-bob", "bob", "Bob", "old", 1_700_000_001_000)),
                    )],
                },
                cx,
            );
            assert!(!state.direct_available(0));
            assert_eq!(
                state.servers[0]
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .unwrap()
                    .messages
                    .len(),
                1
            );
            state.composer.update(cx, |input, cx| {
                input.set_content("should not send".into(), String::new(), cx)
            });
            state.submit_composer(cx);
            assert!(state.servers[0].chat.direct.pending.is_empty());
            assert_eq!(state.composer.read(cx).content, "should not send");
        });
        while let Ok(command) = receiver.try_recv() {
            assert!(
                !matches!(
                    command,
                    Command::Text(
                        _,
                        _,
                        text::Command::Request {
                            request: TextRequest::DirectSend { .. },
                            ..
                        }
                    )
                ),
                "removed conversation must not send"
            );
        }
    }

    #[gpui::test]
    fn direct_open_reuses_pairs_and_drafts_swap(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![
                        conversation("c-bob", member("bob", "Bob"), true, None),
                        conversation("c-carol", member("carol", "Carol"), true, None),
                    ],
                },
                cx,
            );
            // Existing pair: start_direct opens locally without DirectOpen.
            state.start_direct(0, "bob".into(), cx);
            assert!(matches!(
                receiver.try_recv(),
                Ok(Command::Text(
                    _,
                    _,
                    text::Command::Request {
                        request: TextRequest::DirectRead { .. },
                        ..
                    }
                ))
            ));
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: Vec::new(),
                    has_more: false,
                },
                cx,
            );
            state.composer.update(cx, |input, cx| {
                input.set_content("bob draft".into(), String::new(), cx)
            });
            state.select_dm(0, "c-carol".into(), cx);
            assert_eq!(state.composer.read(cx).content, "");
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-carol".into(),
                    before: None,
                    messages: Vec::new(),
                    has_more: false,
                },
                cx,
            );
            state.composer.update(cx, |input, cx| {
                input.set_content("carol draft".into(), String::new(), cx)
            });
            state.select_dm(0, "c-bob".into(), cx);
            assert_eq!(state.composer.read(cx).content, "bob draft");
            // New pair: sends DirectOpen, then upserts once on response.
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: Vec::new(),
                    has_more: false,
                },
                cx,
            );
            while receiver.try_recv().is_ok() {}
            state.start_direct(0, "dave".into(), cx);
        });
        assert!(matches!(
            receiver.try_recv(),
            Ok(Command::Text(_, _, text::Command::Request { request: TextRequest::DirectOpen { member_id }, .. })) if member_id == "dave"
        ));
        state.update(cx, |state, cx| {
            let dave_conv = conversation("c-dave", member("dave", "Dave"), true, None);
            state.apply_text_event(
                0,
                TextEvent::DirectConversation {
                    conversation: dave_conv.clone(),
                },
                cx,
            );
            state.apply_text_event(
                0,
                TextEvent::DirectConversation {
                    conversation: dave_conv,
                },
                cx,
            );
            assert_eq!(state.servers[0].chat.direct.conversations.len(), 3);
            assert_eq!(
                state.servers[0]
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .unwrap()
                    .conversation_id,
                "c-dave"
            );
            assert!(state.servers[0].chat.direct.opening.is_none());
        });
    }

    #[gpui::test]
    fn latest_history_gap_replaces_page(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
                },
                cx,
            );
            state.select_dm(0, "c-bob".into(), cx);
        });
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: (1..=5)
                        .map(|id| {
                            message(
                                id,
                                "c-bob",
                                "bob",
                                "Bob",
                                "old",
                                1_700_000_000_000 + id * 1000,
                            )
                        })
                        .collect(),
                    has_more: false,
                },
                cx,
            );
            state.read_direct(0, None);
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: (100..=149)
                        .map(|id| {
                            message(
                                id,
                                "c-bob",
                                "bob",
                                "Bob",
                                "new",
                                1_700_000_000_000 + id * 1000,
                            )
                        })
                        .collect(),
                    has_more: true,
                },
                cx,
            );
            let open = state.servers[0].chat.direct.open.as_ref().unwrap();
            assert_eq!(open.oldest, Some(100));
            assert_eq!(open.messages.len(), 50);
            assert!(open.has_more);
            assert!(!open.messages.contains_key(&1));
            state.read_direct(0, None);
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: vec![
                        message(145, "c-bob", "bob", "Bob", "new", 1_700_000_145_000),
                        message(150, "c-bob", "bob", "Bob", "newest", 1_700_000_150_000),
                    ],
                    has_more: false,
                },
                cx,
            );
            let open = state.servers[0].chat.direct.open.as_ref().unwrap();
            assert_eq!(open.oldest, Some(100));
            assert_eq!(open.messages.len(), 51);
            assert!(open.has_more);
            assert!(open.messages.contains_key(&150));
        });
    }

    #[gpui::test]
    fn unread_markers_only_advance_while_selected(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = Origin::parse("https://other.example").unwrap();
        state.update(cx, |state, cx| {
            let mut second = server(&Options { origin });
            second.name = Some("Other".into());
            state.servers.push(second);
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
                },
                cx,
            );
            state.select_dm(0, "c-bob".into(), cx);
        });
        while receiver.try_recv().is_ok() {}
        state.update(cx, |state, cx| {
            state.selected = Some(1);
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: vec![message(
                        3,
                        "c-bob",
                        "bob",
                        "Bob",
                        "hidden",
                        1_700_000_003_000,
                    )],
                    has_more: false,
                },
                cx,
            );
        });
        while let Ok(command) = receiver.try_recv() {
            assert!(
                !matches!(
                    command,
                    Command::Text(
                        _,
                        _,
                        text::Command::Request {
                            request: TextRequest::DirectMarkRead { .. },
                            ..
                        }
                    )
                ),
                "background conversation must not clear unread"
            );
        }
        state.update(cx, |state, cx| {
            state.selected = Some(0);
            state.read_direct(0, None);
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: vec![message(
                        3,
                        "c-bob",
                        "bob",
                        "Bob",
                        "visible",
                        1_700_000_003_000,
                    )],
                    has_more: false,
                },
                cx,
            );
        });
        let mut marked = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(
                _,
                _,
                text::Command::Request {
                    request:
                        TextRequest::DirectMarkRead {
                            conversation_id,
                            message_id,
                        },
                    ..
                },
            ) = command
                && conversation_id == "c-bob"
                && message_id == Some(3)
            {
                marked = true;
            }
        }
        assert!(marked, "visible conversation advances its server marker");
    }

    #[gpui::test]
    fn channel_selection_cancels_pending_direct_open(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.servers[0].channels.push(Channel {
                id: "chan".into(),
                name: "General".into(),
                kind: ChannelKind::Text,
                archived: false,
            });
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![conversation("c-bob", member("bob", "Bob"), true, None)],
                },
                cx,
            );
            state.select_dm(0, "c-bob".into(), cx);
            state.select_channel("chan".into(), cx);
            assert!(state.servers[0].chat.direct.open.is_none());
            state.start_direct(0, "dave".into(), cx);
            assert_eq!(
                state.servers[0].chat.direct.opening.as_deref(),
                Some("dave")
            );
            state.select_channel("chan".into(), cx);
            assert!(state.servers[0].chat.direct.opening.is_none());
            state.apply_text_event(
                0,
                TextEvent::DirectConversation {
                    conversation: conversation("c-dave", member("dave", "Dave"), true, None),
                },
                cx,
            );
            assert!(
                state.servers[0].chat.direct.open.is_none(),
                "late open must not steal channel"
            );
        });
    }

    #[gpui::test]
    fn aggregate_rows_merge_servers_and_filter(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin_b = Origin::parse("https://second.example").unwrap();
        state.update(cx, |state, cx| {
            let mut second = server(&Options {
                origin: origin_b.clone(),
            });
            second.name = Some("Second".into());
            second.chat.connection = Conn::Online(8);
            let mut eve = conversation(
                "c-eve",
                member("eve", "Eve"),
                true,
                Some(message(
                    4,
                    "c-eve",
                    "eve",
                    "Eve",
                    "second server",
                    1_700_000_004_000,
                )),
            );
            eve.unread_count = 1;
            second.chat.direct.conversations = vec![eve];
            let mut bob = conversation(
                "c-bob",
                member("bob", "Bob"),
                true,
                Some(message(
                    3,
                    "c-bob",
                    "bob",
                    "Bob",
                    "first server",
                    1_700_000_003_000,
                )),
            );
            bob.unread_count = 1;
            state.servers[0].chat.direct.conversations = vec![bob];
            state.servers.push(second);
            let all = aggregate_direct_rows(&state.servers, &state.thumbnails, None);
            assert_eq!(all.len(), 2);
            assert_eq!(all[0].id, "c-eve");
            assert_eq!(all[0].server_index, 1);
            assert_eq!(all[0].server_label, "Second");
            assert!(all[0].unread);
            assert_eq!(all[1].id, "c-bob");
            assert_eq!(all[1].server_label, "Server");
            let filtered = aggregate_direct_rows(
                &state.servers,
                &state.thumbnails,
                Some(&state.servers[1].origin),
            );
            assert_eq!(filtered.len(), 1);
            assert_eq!(filtered[0].id, "c-eve");
            state.dm_filter = Some(state.servers[1].origin.clone());
            let _ = cx;
        });
    }

    #[gpui::test]
    fn opening_other_server_dm_switches_server_and_polls_all(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin_b = Origin::parse("https://second.example").unwrap();
        state.update(cx, |state, cx| {
            let mut second = server(&Options {
                origin: origin_b.clone(),
            });
            second.name = Some("Second".into());
            second.chat.connection = Conn::Online(8);
            second.chat.direct.conversations = vec![conversation(
                "c-eve",
                member("eve", "Eve"),
                true,
                Some(message(4, "c-eve", "eve", "Eve", "hi", 1_700_000_004_000)),
            )];
            state.servers.push(second);
            state.selected = Some(0);
            state.loaded = true;
            state.open_aggregate_dm(1, "c-eve".into(), cx);
            assert_eq!(state.selected, Some(1));
            assert_eq!(
                state.servers[1]
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .unwrap()
                    .conversation_id,
                "c-eve"
            );
            assert_eq!(state.composer.read(cx).placeholder, "Message to Eve");
            state.tick_count = 19;
            state.periodic_tick(cx);
        });
        let mut requests = Vec::new();
        let mut read_requested = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(origin, _, text::Command::Request { request, .. }) = command {
                match request {
                    TextRequest::DirectRead {
                        conversation_id, ..
                    } => {
                        assert_eq!(conversation_id, "c-eve");
                        read_requested = true;
                    }
                    TextRequest::DirectList => requests.push(origin.as_str().to_owned()),
                    _ => {}
                }
            }
        }
        assert!(
            read_requested,
            "opening a DM should request its latest history"
        );
        // Both connected servers were polled for DirectList; the direct read
        // request was issued for the newly opened conversation (asserted above).
        assert!(
            requests.len() >= 2,
            "expected DirectList for both servers, got {requests:?}"
        );
    }

    #[test]
    fn display_name_rules_match_server_messages() {
        assert!(validate_display_name("Aria").is_ok());
        assert!(validate_display_name("  Aria  ").is_ok());
        assert!(validate_display_name(&"x".repeat(64)).is_ok());
        assert_eq!(
            validate_display_name("   ").unwrap_err(),
            "Enter a display name between 1 and 64 characters."
        );
        assert_eq!(
            validate_display_name(&"x".repeat(65)).unwrap_err(),
            "Enter a display name between 1 and 64 characters."
        );
        assert_eq!(
            validate_display_name("bad\u{7}name").unwrap_err(),
            "Display names cannot contain control characters."
        );
    }

    #[test]
    fn renaming_rewrites_cached_authors_only_for_that_member() {
        let origin = Origin::parse("https://voice.example").unwrap();
        let mut shell = server(&Options {
            origin: origin.clone(),
        });
        let text = |id: i64, author: &str, name: &str| {
            VisibleMessage::from(TextMessage {
                id,
                channel_id: "general".into(),
                author_id: author.into(),
                author_name: name.into(),
                body: "hi".into(),
                sent_at_unix_ms: Some(1_700_000_000_000),
                edited_at_unix_ms: None,
                expires_in_ms: None,
                reply_to: None,
                mentions: Vec::new(),
                attachments: Vec::new(),
                preview: None,
            })
        };
        shell.chat.conversation = Some(Conversation {
            channel_id: "general".into(),
            messages: BTreeMap::from([(1, text(1, "me", "Me")), (2, text(2, "bob", "Bob"))]),
            oldest: Some(1),
            has_more: false,
            awaiting: None,
            loaded: true,
            timeline: 1,
            ..Conversation::default()
        });
        let mut direct_chat = DirectChat::new("c-bob".into());
        direct_chat.messages.insert(
            1,
            DirectVisible::from(message(1, "c-bob", "me", "Me", "dm", 1_700_000_000_000)),
        );
        direct_chat.messages.insert(
            2,
            DirectVisible::from(message(
                2,
                "c-bob",
                "bob",
                "Bob",
                "reply",
                1_700_000_001_000,
            )),
        );
        shell.chat.direct.open = Some(direct_chat);
        shell.chat.direct.conversations = vec![conversation(
            "c-bob",
            member("bob", "Bob"),
            true,
            Some(message(2, "c-bob", "me", "Me", "last", 1_700_000_002_000)),
        )];
        shell.chat.voice_presence = Some(HashMap::from([(
            "voice".to_owned(),
            vec![
                VoiceParticipant {
                    member_id: "me".into(),
                    display_name: "Me".into(),
                    muted: false,
                    speaking: false,
                },
                VoiceParticipant {
                    member_id: "bob".into(),
                    display_name: "Bob".into(),
                    muted: false,
                    speaking: false,
                },
            ],
        )]));

        rename_member_in_server(&mut shell, "me", "New Me");

        let conversation = shell.chat.conversation.as_ref().unwrap();
        assert_eq!(conversation.messages[&1].message.author_name, "New Me");
        assert_eq!(conversation.messages[&2].message.author_name, "Bob");
        let open = shell.chat.direct.open.as_ref().unwrap();
        assert_eq!(open.messages[&1].message.author_name, "New Me");
        assert_eq!(open.messages[&2].message.author_name, "Bob");
        let last = shell.chat.direct.conversations[0]
            .last_message
            .as_ref()
            .unwrap();
        assert_eq!(last.author_name, "New Me");
        let participants = shell
            .chat
            .voice_presence
            .as_ref()
            .unwrap()
            .get("voice")
            .unwrap();
        assert_eq!(participants[0].display_name, "New Me");
        assert_eq!(participants[1].display_name, "Bob");
    }

    #[gpui::test]
    fn display_name_reply_updates_state_and_errors_keep_input(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
        state.update(cx, |state, cx| {
            state.display_name_origin = Some(origin.clone());
            state.display_name_input.update(cx, |input, cx| {
                input.set_content("My New Name".into(), "Display name".into(), cx)
            });
            state.submit_display_name(cx);
            assert_eq!(state.display_name_error, None);
        });
        match receiver.try_recv() {
            Ok(Command::ChangeDisplayName(command_origin, name)) => {
                assert!(command_origin == origin);
                assert_eq!(name, "My New Name");
            }
            _ => panic!("expected change display name command"),
        }

        // A conflict arrives: error is inline and the entered text stays.
        state.update(cx, |state, cx| {
            state.apply(
                Reply::DisplayNameChangeFailed {
                    origin: origin.clone(),
                    error: ApiError::NameTaken,
                },
                cx,
            );
            assert_eq!(
                state.display_name_error.as_deref(),
                Some(ApiError::NameTaken.message())
            );
            assert_eq!(state.display_name_input.read(cx).value(), "My New Name");
        });

        // Invalid local input never sends a command.
        state.update(cx, |state, cx| {
            state.display_name_input.update(cx, |input, cx| {
                input.set_content("  ".into(), "Display name".into(), cx)
            });
            state.submit_display_name(cx);
            assert_eq!(
                state.display_name_error.as_deref(),
                Some("Enter a display name between 1 and 64 characters.")
            );
        });
        assert!(receiver.try_recv().is_err());

        // Success updates membership, roster, cached authors, and the field.
        let updated = member("me", "My New Name");
        state.update(cx, |state, cx| {
            state.display_name_input.update(cx, |input, cx| {
                input.set_content("My New Name".into(), "Display name".into(), cx)
            });
            let shell = &mut state.servers[0];
            shell.chat.voice_presence = Some(HashMap::from([(
                "voice".to_owned(),
                vec![VoiceParticipant {
                    member_id: "me".into(),
                    display_name: "Me".into(),
                    muted: false,
                    speaking: false,
                }],
            )]));
            let home = Home {
                server_name: "Server".into(),
                membership: updated.clone(),
                members: vec![updated.clone(), member("bob", "Bob")],
                channels: Vec::new(),
                server_icon: None,
                theme: None,
                upload_max_bytes: 100 * 1024 * 1024,
                emotes: Vec::new(),
                channel_summaries: Vec::new(),
            };
            state.apply(
                Reply::DisplayNameChanged {
                    origin: origin.clone(),
                    server: ReadyServer {
                        home,
                        generation: 7,
                    },
                },
                cx,
            );
            assert_eq!(state.display_name_error, None);
            assert_eq!(state.display_name_input.read(cx).value(), "My New Name");
            assert_eq!(
                state.servers[0].membership.as_ref().unwrap().display_name,
                "My New Name"
            );
            assert_eq!(state.servers[0].members[0].display_name, "My New Name");
            let participant = &state.servers[0]
                .chat
                .voice_presence
                .as_ref()
                .unwrap()
                .get("voice")
                .unwrap()[0];
            assert_eq!(participant.display_name, "My New Name");
        });
    }

    #[gpui::test]
    fn dm_view_is_outside_server_and_restores_channel_draft(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
        state.update(cx, |state, cx| {
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                ..Conversation::default()
            });
            state.drafts.insert(
                ShellState::draft_key(&origin, "general"),
                "channel draft".into(),
            );
            state.servers[0].chat.direct.conversations =
                vec![conversation("c-bob", member("bob", "Bob"), true, None)];
            state.servers[0].chat.direct.open = Some(DirectChat::new("c-bob".into()));
            state.dm_view = true;
            state.dm_picker_open = true;
            state.composer.update(cx, |input, cx| {
                input.set_content("dm draft".into(), "Message to Bob".into(), cx)
            });
            state.open_server(0, cx);
            assert!(!state.dm_view);
            assert!(!state.dm_picker_open);
            assert!(state.servers[0].chat.direct.open.is_none());
            assert_eq!(state.composer.read(cx).value(), "channel draft");
            assert_eq!(
                state
                    .drafts
                    .get(&ShellState::dm_draft_key(&origin, "c-bob"))
                    .map(String::as_str),
                Some("dm draft")
            );
        });
    }

    #[gpui::test]
    fn opening_member_from_server_enters_dm_view(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.servers[0].chat.direct.conversations = vec![conversation(
                "c-bob",
                member("bob", "Bob"),
                true,
                Some(message(9, "c-bob", "bob", "Bob", "hi", 1_700_000_009_000)),
            )];
            state.open_member_dm(0, "bob".into(), cx);
            assert!(state.dm_view);
            assert_eq!(
                state.servers[0]
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .map(|open| open.conversation_id.as_str()),
                Some("c-bob")
            );
        });
        state.update(cx, |state, cx| {
            state.open_dm_view(cx);
            state.open_server(0, cx);
            assert!(!state.dm_view);
            assert!(state.servers[0].chat.direct.open.is_none());
        });
    }

    #[gpui::test]
    fn display_name_change_is_scoped_to_its_server(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            let origin0 = state.servers[0].origin.clone();
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    VisibleMessage::from(TextMessage {
                        id: 1,
                        channel_id: "general".into(),
                        author_id: "me".into(),
                        author_name: "Me".into(),
                        body: "target server".into(),
                        sent_at_unix_ms: Some(1_700_000_000_000),
                        edited_at_unix_ms: None,
                        expires_in_ms: None,
                        reply_to: None,
                        mentions: Vec::new(),
                        attachments: Vec::new(),
                        preview: None,
                    }),
                )]),
                oldest: Some(1),
                has_more: false,
                awaiting: None,
                loaded: true,
                timeline: 1,
                ..Conversation::default()
            });
            let mut other = server(&Options {
                origin: Origin::parse("https://other.example").unwrap(),
            });
            other.chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    VisibleMessage::from(TextMessage {
                        id: 1,
                        channel_id: "general".into(),
                        author_id: "me".into(),
                        author_name: "Me".into(),
                        body: "other server".into(),
                        sent_at_unix_ms: Some(1_700_000_000_000),
                        edited_at_unix_ms: None,
                        expires_in_ms: None,
                        reply_to: None,
                        mentions: Vec::new(),
                        attachments: Vec::new(),
                        preview: None,
                    }),
                )]),
                oldest: Some(1),
                has_more: false,
                awaiting: None,
                loaded: true,
                timeline: 1,
                ..Conversation::default()
            });
            state.servers.push(other);
            state.selected = Some(0);
            state.display_name_origin = Some(origin0.clone());
            state.display_name_input.update(cx, |input, cx| {
                input.set_content("Me".into(), "Display name".into(), cx)
            });
            let new_name = member("me", "New Me");
            let home = Home {
                server_name: "Server".into(),
                membership: new_name.clone(),
                members: vec![new_name.clone(), member("bob", "Bob")],
                channels: Vec::new(),
                server_icon: None,
                theme: None,
                upload_max_bytes: 100 * 1024 * 1024,
                emotes: Vec::new(),
                channel_summaries: Vec::new(),
            };
            state.apply(
                Reply::DisplayNameChanged {
                    origin: origin0.clone(),
                    server: ReadyServer {
                        home,
                        generation: 8,
                    },
                },
                cx,
            );
            assert_eq!(state.servers[0].members[0].display_name, "New Me");
            assert_eq!(
                state.servers[0]
                    .chat
                    .conversation
                    .as_ref()
                    .unwrap()
                    .messages[&1]
                    .message
                    .author_name,
                "New Me"
            );
            assert_eq!(state.display_name_input.read(cx).value(), "New Me");
            assert_eq!(
                state.servers[1]
                    .chat
                    .conversation
                    .as_ref()
                    .unwrap()
                    .messages[&1]
                    .message
                    .author_name,
                "Me"
            );
            assert_eq!(
                state.servers[1].membership.as_ref().unwrap().display_name,
                "Me"
            );
            assert!(state.display_name_error.is_none());
            state.apply(
                Reply::DisplayNameChangeFailed {
                    origin: state.servers[1].origin.clone(),
                    error: ApiError::NameTaken,
                },
                cx,
            );
            assert!(state.display_name_error.is_none());
        });
    }

    #[gpui::test]
    fn member_gain_clamps_emits_and_is_scoped_by_server(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
        let other = Origin::parse("https://other.example").unwrap();
        state.update(cx, |state, cx| {
            assert_eq!(state.member_gain(&origin, "bob"), 1.0);
            state.set_member_gain(origin.clone(), "bob".into(), 9.0, cx);
            assert_eq!(state.member_gain(&origin, "bob"), 2.0);
            assert_eq!(state.member_gain(&other, "bob"), 1.0);
            assert!(matches!(
                receiver.try_recv(),
                Ok(Command::SetMemberGain(cmd_origin, member, gain))
                    if cmd_origin == origin && member == "bob" && gain == 2.0
            ));
            state.set_member_gain(origin.clone(), "bob".into(), 0.0, cx);
            assert_eq!(state.member_gain(&origin, "bob"), 0.0);
            state.set_member_gain(origin.clone(), "bob".into(), f32::NAN, cx);
            assert_eq!(state.member_gain(&origin, "bob"), 1.0);
        });
    }

    #[test]
    fn slider_pointer_maps_to_zero_one_and_two_gain() {
        assert_eq!(slider_gain_from_x(10.0, 10.0, 100.0), 0.0);
        assert!((slider_gain_from_x(60.0, 10.0, 100.0) - 1.0).abs() < 1e-6);
        assert_eq!(slider_gain_from_x(110.0, 10.0, 100.0), 2.0);
        assert_eq!(slider_gain_from_x(5.0, 10.0, 100.0), 0.0);
        assert_eq!(slider_gain_from_x(200.0, 10.0, 100.0), 2.0);
        assert_eq!(slider_gain_from_x(10.0, 10.0, 0.0), 1.0);
    }

    #[test]
    fn media_slider_fraction_clamps_and_formats_time() {
        assert_eq!(slider_fraction_from_x(10.0, 10.0, 100.0), 0.0);
        assert_eq!(slider_fraction_from_x(60.0, 10.0, 100.0), 0.5);
        assert_eq!(slider_fraction_from_x(110.0, 10.0, 100.0), 1.0);
        assert_eq!(slider_fraction_from_x(200.0, 10.0, 100.0), 1.0);
        assert_eq!(slider_fraction_from_x(60.0, 10.0, 0.0), 0.0);
        assert_eq!(format_media_time(0), "0:00");
        assert_eq!(format_media_time(65_000), "1:05");
        assert_eq!(format_media_time(3_661_000), "1:01:01");
    }

    #[gpui::test]
    fn reply_composer_channel_and_dm_retries_and_clears_on_switch(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![
                text_channel("general", "General", false),
                text_channel("random", "Random", false),
            ];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    channel_message(1, "general", "bob", "Bob", "hello   world", None),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            state.composer.update(cx, |input, cx| {
                input.set_content("channel reply".into(), String::new(), cx)
            });
            assert!(state.start_reply(0, 1, "Bob".into(), "hello   world"));
            assert_eq!(
                state
                    .pending_reply
                    .as_ref()
                    .map(|reply| reply.excerpt.as_str()),
                Some("hello world")
            );
            assert!(state.jump_to_reply(0, 1));
            assert_eq!(state.highlight_message, Some(1));
            assert!(!state.jump_to_reply(0, 99));
            assert_eq!(state.highlight_message, Some(1));
            state.add_mention(0, "bob".into(), cx);
            assert_eq!(
                state.pending_mentions,
                vec![MentionChip {
                    id: "bob".into(),
                    display_name: "Bob".into(),
                }]
            );
            assert!(state.composer.read(cx).content.contains("@Bob "));
            state.submit_composer(cx);
            assert!(state.pending_reply.is_none());
            assert!(state.pending_mentions.is_empty());
            assert_eq!(state.servers[0].chat.pending.len(), 1);
            assert_eq!(state.servers[0].chat.pending[0].reply_to_id, Some(1));
            assert_eq!(state.servers[0].chat.pending[0].mentions, vec!["bob"]);
        });
        let send_id = match receiver.try_recv().expect("channel send") {
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request:
                        TextRequest::Send {
                            channel_id,
                            send_id,
                            body,
                            reply_to_id,
                            mentions,
                            attachments: _,
                        },
                    ..
                },
            ) => {
                assert_eq!(channel_id, "general");
                assert_eq!(reply_to_id, Some(1));
                assert_eq!(mentions, vec!["bob"]);
                assert!(body.contains("@Bob "));
                send_id
            }
            _ => panic!("expected channel send"),
        };
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::Rejected {
                    send_id: Some(send_id.clone()),
                    message: "rejected".into(),
                },
                cx,
            );
            let item = &state.servers[0].chat.pending[0];
            assert!(matches!(item.status, SendStatus::Failed(_)));
            assert_eq!(item.reply_to_id, Some(1));
            assert_eq!(item.mentions, vec!["bob"]);
            state.retry_pending(0, &send_id);
        });
        match receiver.try_recv().expect("channel retry") {
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request:
                        TextRequest::Send {
                            reply_to_id,
                            mentions,
                            ..
                        },
                    ..
                },
            ) => {
                assert_eq!(reply_to_id, Some(1));
                assert_eq!(mentions, vec!["bob"]);
            }
            _ => panic!("expected channel retry"),
        }
        state.update(cx, |state, cx| {
            state.composer.update(cx, |input, cx| {
                input.set_content("draft".into(), String::new(), cx)
            });
            assert!(state.start_reply(0, 1, "Bob".into(), "hello   world"));
            state.cancel_reply();
            assert!(state.pending_reply.is_none());
            assert!(state.start_reply(0, 1, "Bob".into(), "hello   world"));
            state.add_mention(0, "carol".into(), cx);
            let _ = state.jump_to_reply(0, 1);
            state.select_channel("random".into(), cx);
            assert!(state.pending_reply.is_none());
            assert!(state.pending_mentions.is_empty());
            assert!(state.highlight_message.is_none());
            assert!(!state.mention_picker_open);
        });
        while receiver.try_recv().is_ok() {}

        state.update(cx, |state, cx| {
            state.servers[0].chat.direct.conversations = vec![
                conversation("c-bob", member("bob", "Bob"), true, None),
                conversation("c-carol", member("carol", "Carol"), true, None),
            ];
            let mut dm = DirectChat::new("c-bob".into());
            dm.messages.insert(
                10,
                DirectVisible::from(message(
                    10,
                    "c-bob",
                    "bob",
                    "Bob",
                    "dm target",
                    1_700_000_000_000,
                )),
            );
            dm.loaded = true;
            dm.oldest = Some(10);
            state.servers[0].chat.direct.open = Some(dm);
            state.composer.update(cx, |input, cx| {
                input.set_content("dm reply".into(), String::new(), cx)
            });
            assert!(state.start_reply(0, 10, "Bob".into(), "dm target"));
            assert_eq!(
                state
                    .pending_reply
                    .as_ref()
                    .map(|reply| reply.excerpt.as_str()),
                Some("dm target")
            );
            state.add_mention(0, "bob".into(), cx);
            assert!(state.pending_mentions.is_empty());
            assert_eq!(state.composer.read(cx).content, "dm reply");
            state.submit_composer(cx);
            assert!(state.pending_reply.is_none());
            assert_eq!(
                state.servers[0].chat.direct.pending[0].reply_to_id,
                Some(10)
            );
        });
        let dm_send_id = match receiver.try_recv().expect("dm send") {
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request:
                        TextRequest::DirectSend {
                            conversation_id,
                            send_id,
                            body,
                            reply_to_id,
                            attachments: _,
                        },
                    ..
                },
            ) => {
                assert_eq!(conversation_id, "c-bob");
                assert_eq!(body, "dm reply");
                assert_eq!(reply_to_id, Some(10));
                send_id
            }
            _ => panic!("expected dm send"),
        };
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::Rejected {
                    send_id: Some(dm_send_id.clone()),
                    message: "dm rejected".into(),
                },
                cx,
            );
            assert!(matches!(
                state.servers[0].chat.direct.pending[0].status,
                SendStatus::Failed(_)
            ));
            state.retry_direct_pending(0, &dm_send_id);
        });
        match receiver.try_recv().expect("dm retry") {
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request: TextRequest::DirectSend { reply_to_id, .. },
                    ..
                },
            ) => assert_eq!(reply_to_id, Some(10)),
            _ => panic!("expected dm retry"),
        }
        state.update(cx, |state, cx| {
            state.composer.update(cx, |input, cx| {
                input.set_content("again".into(), String::new(), cx)
            });
            assert!(state.start_reply(0, 10, "Bob".into(), "dm target"));
            assert!(state.jump_to_reply(0, 10));
            state.select_dm(0, "c-carol".into(), cx);
            assert!(state.pending_reply.is_none());
            assert!(state.highlight_message.is_none());
            assert_eq!(
                state.servers[0]
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .map(|open| open.conversation_id.as_str()),
                Some("c-carol")
            );
        });
    }

    #[gpui::test]
    fn mention_chips_filter_self_cap_at_sixteen_remove_and_clear_on_switch(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![
                text_channel("general", "General", false),
                text_channel("random", "Random", false),
            ];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                loaded: true,
                ..Conversation::default()
            });
            state.servers[0].members = vec![member("me", "Me")];
            for index in 0..17 {
                state.servers[0]
                    .members
                    .push(member(&format!("m{index}"), &format!("M{index}")));
            }
            state.composer.update(cx, |input, cx| {
                input.set_content(String::new(), String::new(), cx)
            });
            state.toggle_mention_picker(0);
            assert!(state.mention_picker_open);
            state.add_mention(0, "me".into(), cx);
            assert!(state.pending_mentions.is_empty());
            for index in 0..16 {
                state.add_mention(0, format!("m{index}"), cx);
                assert_eq!(state.pending_mentions.len(), index + 1);
                assert!(
                    state
                        .pending_mentions
                        .iter()
                        .any(|chip| chip.id == format!("m{index}"))
                );
            }
            assert_eq!(state.pending_mentions.len(), 16);
            state.add_mention(0, "m16".into(), cx);
            assert_eq!(state.pending_mentions.len(), 16);
            state.remove_mention("m0");
            assert_eq!(state.pending_mentions.len(), 15);
            assert!(state.composer.read(cx).content.contains("@M0 "));
            state.submit_composer(cx);
        });
        match receiver.try_recv().expect("send after mention removal") {
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request: TextRequest::Send { mentions, .. },
                    ..
                },
            ) => {
                assert_eq!(mentions.len(), 15);
                assert!(!mentions.iter().any(|id| id == "m0"));
            }
            _ => panic!("expected channel send"),
        }
        state.update(cx, |state, cx| {
            state.add_mention(0, "m1".into(), cx);
            state.mention_picker_open = true;
            state.select_channel("random".into(), cx);
            assert!(state.pending_mentions.is_empty());
            assert!(!state.mention_picker_open);

            state.servers[0].chat.direct.conversations =
                vec![conversation("c-bob", member("bob", "Bob"), true, None)];
            state.select_dm(0, "c-bob".into(), cx);
            state.toggle_mention_picker(0);
            assert!(!state.mention_picker_open);
            state.add_mention(0, "m1".into(), cx);
            assert!(state.pending_mentions.is_empty());
        });
    }

    #[gpui::test]
    fn switching_server_clears_reply_mention_and_highlight(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    channel_message(1, "general", "bob", "Bob", "hi", None),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            let origin_b = Origin::parse("https://other.example").unwrap();
            let mut second = server(&Options { origin: origin_b });
            second.chat.connection = Conn::Online(8);
            second.channels = vec![text_channel("general", "General", false)];
            second.chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                loaded: true,
                ..Conversation::default()
            });
            state.servers.push(second);
            assert!(state.start_reply(0, 1, "Bob".into(), "hi"));
            state.add_mention(0, "bob".into(), cx);
            assert!(state.jump_to_reply(0, 1));
            state.switch_server(1, cx);
            assert_eq!(state.selected, Some(1));
            assert!(state.pending_reply.is_none());
            assert!(state.pending_mentions.is_empty());
            assert!(state.highlight_message.is_none());
            assert!(!state.mention_picker_open);
        });
    }

    #[gpui::test]
    fn channel_markers_track_selected_reads_activity_persistence_and_origins(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![
                text_channel("general", "General", false),
                text_channel("random", "Random", false),
                text_channel("old", "Old", true),
            ];
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaries {
                    channels: vec![
                        ChannelSummary {
                            channel_id: "general".into(),
                            latest_message_id: Some(10),
                            latest_mention_id: Some(10),
                            last_read_message_id: None,
                            unread_count: 2,
                            mention_count: 1,
                        },
                        ChannelSummary {
                            channel_id: "random".into(),
                            latest_message_id: Some(4),
                            latest_mention_id: None,
                            last_read_message_id: None,
                            unread_count: 1,
                            mention_count: 0,
                        },
                        ChannelSummary {
                            channel_id: "old".into(),
                            latest_message_id: Some(7),
                            latest_mention_id: Some(7),
                            last_read_message_id: None,
                            unread_count: 1,
                            mention_count: 1,
                        },
                    ],
                },
                cx,
            );
            assert_eq!(
                state.channel_marker(0, "general"),
                Some(ChannelMarker::Mention)
            );
            assert_eq!(
                state.channel_marker(0, "random"),
                Some(ChannelMarker::Unread)
            );
            assert_eq!(state.channel_marker(0, "old"), Some(ChannelMarker::Mention));
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaryUpdated {
                    summary: ChannelSummary {
                        channel_id: "old".into(),
                        latest_message_id: Some(6),
                        latest_mention_id: None,
                        last_read_message_id: None,
                        unread_count: 1,
                        mention_count: 0,
                    },
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "old"), Some(ChannelMarker::Unread));
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaryUpdated {
                    summary: ChannelSummary {
                        channel_id: "old".into(),
                        latest_message_id: None,
                        latest_mention_id: None,
                        last_read_message_id: None,
                        unread_count: 0,
                        mention_count: 0,
                    },
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "old"), None);
            assert_eq!(
                state.channel_marker(0, "general"),
                Some(ChannelMarker::Mention)
            );

            state.select_channel("general".into(), cx);
            state.apply_text_event(
                0,
                TextEvent::History {
                    channel_id: "general".into(),
                    before: None,
                    messages: vec![
                        channel_message(10, "general", "bob", "Bob", "latest", None).message,
                    ],
                    has_more: false,
                },
                cx,
            );
            assert_eq!(
                state.channel_marker(0, "general"),
                Some(ChannelMarker::Mention)
            );
            assert_eq!(
                state.channel_marker(0, "random"),
                Some(ChannelMarker::Unread)
            );
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaryUpdated {
                    summary: ChannelSummary {
                        channel_id: "general".into(),
                        latest_message_id: Some(10),
                        latest_mention_id: Some(10),
                        last_read_message_id: Some(10),
                        unread_count: 0,
                        mention_count: 0,
                    },
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "general"), None);

            state.apply_text_event(
                0,
                TextEvent::Accepted {
                    send_id: "own".into(),
                    message: Some(TextMessage {
                        id: 11,
                        channel_id: "general".into(),
                        author_id: "me".into(),
                        author_name: "Me".into(),
                        body: "mine".into(),
                        sent_at_unix_ms: Some(1_700_000_000_011),
                        edited_at_unix_ms: None,
                        expires_in_ms: None,
                        reply_to: None,
                        mentions: Vec::new(),
                        attachments: Vec::new(),
                        preview: None,
                    }),
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "general"), None);

            state.select_channel("random".into(), cx);
            state.apply_text_event(
                0,
                TextEvent::History {
                    channel_id: "random".into(),
                    before: None,
                    messages: vec![
                        channel_message(4, "random", "bob", "Bob", "earlier", None).message,
                    ],
                    has_more: false,
                },
                cx,
            );
            assert_eq!(
                state.channel_marker(0, "random"),
                Some(ChannelMarker::Unread)
            );
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaryUpdated {
                    summary: ChannelSummary {
                        channel_id: "random".into(),
                        latest_message_id: Some(4),
                        latest_mention_id: None,
                        last_read_message_id: Some(4),
                        unread_count: 0,
                        mention_count: 0,
                    },
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "random"), None);
            state.apply_text_event(
                0,
                TextEvent::Message {
                    message: TextMessage {
                        id: 5,
                        channel_id: "random".into(),
                        author_id: "bob".into(),
                        author_name: "Bob".into(),
                        body: "live".into(),
                        sent_at_unix_ms: Some(1_700_000_000_005),
                        edited_at_unix_ms: None,
                        expires_in_ms: None,
                        reply_to: None,
                        mentions: Vec::new(),
                        attachments: Vec::new(),
                        preview: None,
                    },
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "random"), None);

            state.apply_text_event(
                0,
                TextEvent::ChannelActivity {
                    channel_id: "general".into(),
                    message_id: 12,
                    mentions_caller: false,
                    unread_count: 1,
                    mention_count: 0,
                },
                cx,
            );
            assert_eq!(
                state.channel_marker(0, "general"),
                Some(ChannelMarker::Unread)
            );
            state.apply_text_event(
                0,
                TextEvent::ChannelActivity {
                    channel_id: "general".into(),
                    message_id: 13,
                    mentions_caller: true,
                    unread_count: 2,
                    mention_count: 1,
                },
                cx,
            );
            assert_eq!(
                state.channel_marker(0, "general"),
                Some(ChannelMarker::Mention)
            );
            state.apply_text_event(
                0,
                TextEvent::ChannelActivity {
                    channel_id: "general".into(),
                    message_id: 14,
                    mentions_caller: false,
                    unread_count: 3,
                    mention_count: 1,
                },
                cx,
            );
            assert_eq!(
                state.channel_marker(0, "general"),
                Some(ChannelMarker::Mention)
            );

            state.select_channel("general".into(), cx);
            state.apply_text_event(
                0,
                TextEvent::History {
                    channel_id: "general".into(),
                    before: None,
                    messages: vec![
                        channel_message(14, "general", "bob", "Bob", "newer", None).message,
                    ],
                    has_more: false,
                },
                cx,
            );
            assert_eq!(
                state.channel_marker(0, "general"),
                Some(ChannelMarker::Mention)
            );
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaryUpdated {
                    summary: ChannelSummary {
                        channel_id: "general".into(),
                        latest_message_id: Some(14),
                        latest_mention_id: Some(14),
                        last_read_message_id: Some(14),
                        unread_count: 0,
                        mention_count: 0,
                    },
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "general"), None);

            state.select_channel("old".into(), cx);
            state.apply_text_event(
                0,
                TextEvent::History {
                    channel_id: "old".into(),
                    before: None,
                    messages: vec![
                        channel_message(7, "old", "bob", "Bob", "archived", None).message,
                    ],
                    has_more: false,
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "old"), None);
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaryUpdated {
                    summary: ChannelSummary {
                        channel_id: "old".into(),
                        latest_message_id: Some(7),
                        latest_mention_id: None,
                        last_read_message_id: Some(7),
                        unread_count: 0,
                        mention_count: 0,
                    },
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "old"), None);

            let origin_b = Origin::parse("https://other.example").unwrap();
            let mut second = server(&Options { origin: origin_b });
            second.channels = vec![text_channel("general", "General", false)];
            second.chat.connection = Conn::Online(8);
            second.chat.channel_summaries = HashMap::from([(
                "general".into(),
                ChannelSummary {
                    channel_id: "general".into(),
                    latest_message_id: Some(3),
                    latest_mention_id: Some(3),
                    last_read_message_id: None,
                    unread_count: 1,
                    mention_count: 1,
                },
            )]);
            state.servers.push(second);
            assert_eq!(
                state.channel_marker(1, "general"),
                Some(ChannelMarker::Mention)
            );
        });

        assert!(
            load_channel_reads(dir.path()).is_empty(),
            "server markers are not persisted back to legacy local files"
        );

        let (reloaded, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        reloaded.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaries {
                    channels: vec![
                        ChannelSummary {
                            channel_id: "general".into(),
                            latest_message_id: Some(14),
                            latest_mention_id: Some(13),
                            last_read_message_id: Some(14),
                            unread_count: 0,
                            mention_count: 0,
                        },
                        ChannelSummary {
                            channel_id: "random".into(),
                            latest_message_id: Some(5),
                            latest_mention_id: None,
                            last_read_message_id: Some(5),
                            unread_count: 0,
                            mention_count: 0,
                        },
                    ],
                },
                cx,
            );
            assert_eq!(state.channel_marker(0, "general"), None);
            assert_eq!(state.channel_marker(0, "random"), None);
        });
    }

    #[gpui::test]
    fn legacy_read_files_migrate_once_without_becoming_source_of_truth(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let origin = Origin::parse("https://dm.example").unwrap();
        let channel_legacy = HashMap::from([
            (ShellState::channel_read_key(&origin, "general"), 10),
            (ShellState::channel_read_key(&origin, "random"), 5),
        ]);
        std::fs::write(
            dir.path().join("channel-reads.json"),
            serde_json::to_vec(&channel_legacy).unwrap(),
        )
        .unwrap();
        let dm_legacy = HashMap::from([
            (ShellState::dm_read_key(&origin, "c-bob"), 1_700_000_009_000),
            (
                ShellState::dm_read_key(&origin, "c-carol"),
                1_700_000_008_000,
            ),
            (
                ShellState::dm_read_key(&origin, "c-dave"),
                1_700_000_005_000,
            ),
        ]);
        std::fs::write(
            dir.path().join("dm-reads.json"),
            serde_json::to_vec(&dm_legacy).unwrap(),
        )
        .unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), dm_legacy.clone());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![
                text_channel("general", "General", false),
                text_channel("random", "Random", false),
            ];
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaries {
                    channels: vec![
                        ChannelSummary {
                            channel_id: "general".into(),
                            latest_message_id: Some(12),
                            latest_mention_id: None,
                            last_read_message_id: None,
                            unread_count: 2,
                            mention_count: 0,
                        },
                        ChannelSummary {
                            channel_id: "random".into(),
                            latest_message_id: Some(5),
                            latest_mention_id: None,
                            last_read_message_id: Some(5),
                            unread_count: 0,
                            mention_count: 0,
                        },
                    ],
                },
                cx,
            );
            let mut bob = conversation(
                "c-bob",
                member("bob", "Bob"),
                true,
                Some(message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000)),
            );
            bob.unread_count = 1;
            let mut carol = conversation(
                "c-carol",
                member("carol", "Carol"),
                true,
                Some(message(
                    7,
                    "c-carol",
                    "carol",
                    "Carol",
                    "old",
                    1_700_000_007_000,
                )),
            );
            carol.last_read_message_id = Some(3);
            carol.unread_count = 1;
            let mut dave = conversation(
                "c-dave",
                member("dave", "Dave"),
                true,
                Some(message(
                    20,
                    "c-dave",
                    "dave",
                    "Dave",
                    "new",
                    1_700_000_009_000,
                )),
            );
            dave.unread_count = 1;
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![bob, carol, dave],
                },
                cx,
            );
        });

        let mut channel_general = false;
        let mut channel_random = false;
        let mut dm_bob = false;
        let mut dm_carol = false;
        let mut dm_dave_read = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(_, _, text::Command::Request { request, .. }) = command {
                match request {
                    TextRequest::MarkRead {
                        channel_id,
                        message_id: Some(10),
                    } if channel_id == "general" => channel_general = true,
                    TextRequest::MarkRead { channel_id, .. } if channel_id == "random" => {
                        channel_random = true
                    }
                    TextRequest::DirectMarkRead {
                        conversation_id,
                        message_id: Some(9),
                    } if conversation_id == "c-bob" => dm_bob = true,
                    TextRequest::DirectMarkRead {
                        conversation_id, ..
                    } if conversation_id == "c-carol" => dm_carol = true,
                    TextRequest::DirectRead {
                        conversation_id,
                        before: None,
                    } if conversation_id == "c-dave" => dm_dave_read = true,
                    _ => {}
                }
            }
        }
        assert!(
            channel_general,
            "legacy channel marker advances missing server marker"
        );
        assert!(
            !channel_random,
            "existing server marker wins over legacy file"
        );
        assert!(
            dm_bob,
            "legacy DM timestamp migrates to latest retained message"
        );
        assert!(!dm_carol, "existing server marker wins over legacy DM file");
        assert!(
            dm_dave_read,
            "older legacy DM timestamp locates its message in history"
        );

        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-dave".into(),
                    before: None,
                    messages: vec![
                        message(14, "c-dave", "dave", "Dave", "before", 1_700_000_004_000),
                        message(15, "c-dave", "dave", "Dave", "read", 1_700_000_005_000),
                        message(20, "c-dave", "dave", "Dave", "unread", 1_700_000_009_000),
                    ],
                    has_more: false,
                },
                cx,
            );
        });
        assert!(matches!(
            receiver.try_recv(),
            Ok(Command::Text(_, _, text::Command::Request {
                request: TextRequest::DirectMarkRead {
                    conversation_id,
                    message_id: Some(15),
                },
                ..
            })) if conversation_id == "c-dave"
        ));

        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaryUpdated {
                    summary: ChannelSummary {
                        channel_id: "general".into(),
                        latest_message_id: Some(12),
                        latest_mention_id: None,
                        last_read_message_id: Some(10),
                        unread_count: 2,
                        mention_count: 0,
                    },
                },
                cx,
            );
            let mut bob = conversation(
                "c-bob",
                member("bob", "Bob"),
                true,
                Some(message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000)),
            );
            bob.last_read_message_id = Some(9);
            let mut carol = conversation(
                "c-carol",
                member("carol", "Carol"),
                true,
                Some(message(
                    7,
                    "c-carol",
                    "carol",
                    "Carol",
                    "old",
                    1_700_000_007_000,
                )),
            );
            carol.last_read_message_id = Some(3);
            let mut dave = conversation(
                "c-dave",
                member("dave", "Dave"),
                true,
                Some(message(
                    20,
                    "c-dave",
                    "dave",
                    "Dave",
                    "new",
                    1_700_000_009_000,
                )),
            );
            dave.last_read_message_id = Some(15);
            dave.unread_count = 2;
            state.apply_text_event(
                0,
                TextEvent::DirectConversationUpdated { conversation: bob },
                cx,
            );
            state.apply_text_event(
                0,
                TextEvent::DirectConversationUpdated { conversation: dave },
                cx,
            );
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![
                        conversation(
                            "c-bob",
                            member("bob", "Bob"),
                            true,
                            Some(message(9, "c-bob", "bob", "Bob", "hey", 1_700_000_009_000)),
                        ),
                        carol,
                        conversation(
                            "c-dave",
                            member("dave", "Dave"),
                            true,
                            Some(message(
                                20,
                                "c-dave",
                                "dave",
                                "Dave",
                                "new",
                                1_700_000_009_000,
                            )),
                        ),
                    ],
                },
                cx,
            );
            assert!(state.legacy_channel_reads.is_empty());
            assert!(state.legacy_dm_reads.is_empty());
            assert!(state.read_migrations_sent.is_empty());
        });
        while let Ok(command) = receiver.try_recv() {
            assert!(
                !matches!(
                    command,
                    Command::Text(
                        _,
                        _,
                        text::Command::Request {
                            request: TextRequest::MarkRead { .. }
                                | TextRequest::DirectMarkRead { .. }
                                | TextRequest::DirectRead { .. },
                            ..
                        }
                    )
                ),
                "settled legacy markers must not be migrated twice"
            );
        }
        assert!(
            load_channel_reads(dir.path()).is_empty(),
            "migrated channel markers must not remain in legacy files"
        );
        assert!(
            load_dm_reads(dir.path()).is_empty(),
            "migrated DM markers must not remain in legacy files"
        );
        assert!(!dir.path().join("channel-reads.json").exists());
        assert!(!dir.path().join("dm-reads.json").exists());
    }

    #[gpui::test]
    fn selected_channel_views_send_read_markers_but_offline_views_do_not(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.select_channel("general".into(), cx);
        });
        while let Ok(command) = receiver.try_recv() {
            assert!(!matches!(
                command,
                Command::Text(
                    _,
                    _,
                    text::Command::Request {
                        request: TextRequest::MarkRead { .. },
                        ..
                    }
                )
            ));
        }
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::History {
                    channel_id: "general".into(),
                    before: None,
                    messages: vec![
                        channel_message(10, "general", "bob", "Bob", "seen", None).message,
                    ],
                    has_more: false,
                },
                cx,
            );
            state.apply_text_event(
                0,
                TextEvent::Message {
                    message: channel_message(11, "general", "bob", "Bob", "live", None).message,
                },
                cx,
            );
            state.servers[0].chat.connection = Conn::Offline("offline".into());
            state.mark_channel_read(0, "general", Some(12));
            state.servers[0].chat.direct.open = Some(DirectChat::new("c-bob".into()));
            state.mark_dm_read(0, "c-bob", Some(3));
        });
        let mut read_ids = Vec::new();
        let mut direct_read = false;
        while let Ok(command) = receiver.try_recv() {
            match command {
                Command::Text(
                    _,
                    _,
                    text::Command::Request {
                        request:
                            TextRequest::MarkRead {
                                channel_id,
                                message_id,
                            },
                        ..
                    },
                ) if channel_id == "general" => read_ids.push(message_id),
                Command::Text(
                    _,
                    _,
                    text::Command::Request {
                        request: TextRequest::DirectMarkRead { .. },
                        ..
                    },
                ) => direct_read = true,
                _ => {}
            }
        }
        assert_eq!(read_ids, vec![Some(10), Some(11)]);
        assert!(!direct_read, "offline DM views must not send markers");
    }

    #[gpui::test]
    fn home_refresh_preserves_live_channel_summaries_while_online(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.apply_text_event(
                0,
                TextEvent::ChannelSummaryUpdated {
                    summary: ChannelSummary {
                        channel_id: "general".into(),
                        latest_message_id: Some(12),
                        latest_mention_id: Some(12),
                        last_read_message_id: Some(10),
                        unread_count: 2,
                        mention_count: 1,
                    },
                },
                cx,
            );
            let stale = Home {
                server_name: "Server".into(),
                membership: member("me", "Me"),
                members: vec![member("me", "Me")],
                channels: vec![text_channel("general", "General", false)],
                server_icon: None,
                theme: None,
                upload_max_bytes: 100 * 1024 * 1024,
                emotes: Vec::new(),
                channel_summaries: vec![ChannelSummary {
                    channel_id: "general".into(),
                    latest_message_id: Some(12),
                    latest_mention_id: Some(12),
                    last_read_message_id: Some(10),
                    unread_count: 0,
                    mention_count: 0,
                }],
            };
            state.apply(
                Reply::HomeLoaded {
                    origin,
                    result: Ok(ReadyServer {
                        home: stale,
                        generation: 8,
                    }),
                },
                cx,
            );
            let summary = state.servers[0]
                .chat
                .channel_summaries
                .get("general")
                .unwrap();
            assert_eq!(summary.unread_count, 2);
            assert_eq!(summary.mention_count, 1);
        });
    }

    #[gpui::test]
    fn typing_mention_text_without_chip_sends_no_mentions(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                loaded: true,
                ..Conversation::default()
            });
            state.composer.update(cx, |input, cx| {
                input.set_content("@Bob hello".into(), String::new(), cx)
            });
            state.submit_composer(cx);
        });
        match receiver.try_recv().expect("channel send") {
            Command::Text(
                _,
                _,
                text::Command::Request {
                    request: TextRequest::Send { mentions, .. },
                    ..
                },
            ) => assert!(mentions.is_empty()),
            _ => panic!("expected channel send"),
        }
    }

    #[gpui::test]
    fn archived_channel_blocks_sending(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("old", "Old", true)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "old".into(),
                loaded: true,
                ..Conversation::default()
            });
            state.composer.update(cx, |input, cx| {
                input.set_content("blocked".into(), String::new(), cx)
            });
            state.submit_composer(cx);
            assert_eq!(state.composer.read(cx).content, "blocked");
            assert!(state.servers[0].chat.pending.is_empty());
        });
        assert!(receiver.try_recv().is_err());
    }

    #[test]
    fn reply_quote_text_and_visible_rows_preserve_preview_or_expired_fallback() {
        let preview = ReplyPreview {
            id: 1,
            author_id: "bob".into(),
            author_name: "Bob".into(),
            excerpt: "hello".into(),
            sent_at_unix_ms: Some(1_700_000_000_001),
        };
        assert_eq!(reply_quote_text(&preview), "↪ Bob: hello");
        let visible = VisibleMessage::from(TextMessage {
            id: 2,
            channel_id: "general".into(),
            author_id: "me".into(),
            author_name: "Me".into(),
            body: "channel reply".into(),
            sent_at_unix_ms: Some(1_700_000_000_002),
            edited_at_unix_ms: None,
            expires_in_ms: None,
            reply_to: Some(preview.clone()),
            mentions: Vec::new(),
            attachments: Vec::new(),
            preview: None,
        });
        assert_eq!(visible.message.reply_to, Some(preview.clone()));
        let direct = DirectVisible::from(DirectMessage {
            id: 3,
            conversation_id: "c-bob".into(),
            author_id: "me".into(),
            author_name: "Me".into(),
            body: "dm reply".into(),
            sent_at_unix_ms: Some(1_700_000_000_003),
            edited_at_unix_ms: None,
            expires_in_ms: None,
            reply_to: Some(preview),
            attachments: Vec::new(),
            preview: None,
        });
        assert_eq!(
            direct.message.reply_to.as_ref().map(|reply| reply.id),
            Some(1)
        );
        let expired = VisibleMessage::from(TextMessage {
            id: 4,
            channel_id: "general".into(),
            author_id: "me".into(),
            author_name: "Me".into(),
            body: "ordinary".into(),
            sent_at_unix_ms: Some(1_700_000_000_004),
            edited_at_unix_ms: None,
            expires_in_ms: None,
            reply_to: None,
            mentions: Vec::new(),
            attachments: Vec::new(),
            preview: None,
        });
        assert!(expired.message.reply_to.is_none());
    }

    #[gpui::test]
    fn view_switches_clear_selection_reload_and_background_history_does_not_mark(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let origin_b = Origin::parse("https://other.example").unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin_a = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
        state.update(cx, |state, _cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                loaded: true,
                ..Conversation::default()
            });
            state.servers[0].chat.direct.conversations =
                vec![conversation("c-bob", member("bob", "Bob"), true, None)];
            let mut second = server(&Options {
                origin: origin_b.clone(),
            });
            second.chat.connection = Conn::Online(8);
            second.channels = vec![text_channel("general", "General", false)];
            second.chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                awaiting: Some(1),
                ..Conversation::default()
            });
            second.chat.expected.push_back(Expected::History(1));
            second.chat.channel_summaries = HashMap::from([(
                "general".into(),
                ChannelSummary {
                    channel_id: "general".into(),
                    latest_message_id: Some(10),
                    latest_mention_id: Some(10),
                    last_read_message_id: None,
                    unread_count: 1,
                    mention_count: 1,
                },
            )]);
            second.chat.direct.conversations =
                vec![conversation("c-bob", member("bob", "Bob"), true, None)];
            state.servers.push(second);
        });
        state.update(cx, |state, cx| {
            state.apply_text_event(
                1,
                TextEvent::History {
                    channel_id: "general".into(),
                    before: None,
                    messages: vec![
                        channel_message(10, "general", "bob", "Bob", "background", None).message,
                    ],
                    has_more: false,
                },
                cx,
            );
            assert_eq!(
                state.channel_marker(1, "general"),
                Some(ChannelMarker::Mention)
            );
        });
        let mut background_marked = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(origin, _, text::Command::Request { request, .. }) = command
                && origin == origin_b
                && matches!(request, TextRequest::MarkRead { .. })
            {
                background_marked = true;
            }
        }
        assert!(
            !background_marked,
            "background history must not advance a read marker"
        );

        state.update(cx, |state, cx| state.switch_server(1, cx));
        let mut cleared_a = false;
        let mut read_b = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(origin, _, text::Command::Request { request, .. }) = command {
                if origin == origin_a && matches!(request, TextRequest::ClearSelection) {
                    cleared_a = true;
                }
                if origin == origin_b
                    && matches!(request, TextRequest::Read { channel_id, .. } if channel_id == "general")
                {
                    read_b = true;
                }
            }
        }
        assert!(cleared_a, "leaving server A should clear its selection");
        assert!(read_b, "returning to server B should load its channel");

        while receiver.try_recv().is_ok() {}
        state.update(cx, |state, cx| state.select_channel("general".into(), cx));
        let mut reread_b = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(origin, _, text::Command::Request { request, .. }) = command
                && origin == origin_b
                && matches!(request, TextRequest::Read { channel_id, .. } if channel_id == "general")
            {
                reread_b = true;
            }
        }
        assert!(
            reread_b,
            "re-clicking selected channel should reload history"
        );

        while receiver.try_recv().is_ok() {}
        state.update(cx, |state, cx| state.open_dm_view(cx));
        let mut cleared_for_dm_view = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(origin, _, text::Command::Request { request, .. }) = command
                && origin == origin_b
                && matches!(request, TextRequest::ClearSelection)
            {
                cleared_for_dm_view = true;
            }
        }
        assert!(cleared_for_dm_view);
        while receiver.try_recv().is_ok() {}
        state.update(cx, |state, cx| state.leave_dm_view(cx));
        let mut read_after_dm = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(origin, _, text::Command::Request { request, .. }) = command
                && origin == origin_b
                && matches!(request, TextRequest::Read { channel_id, .. } if channel_id == "general")
            {
                read_after_dm = true;
            }
        }
        assert!(read_after_dm, "leaving DM view should reload channel");

        while receiver.try_recv().is_ok() {}
        state.update(cx, |state, cx| {
            state.open_member_dm(1, "bob".into(), cx);
        });
        let mut cleared_for_dm = false;
        let mut read_dm = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(origin, _, text::Command::Request { request, .. }) = command {
                if origin == origin_b && matches!(request, TextRequest::ClearSelection) {
                    cleared_for_dm = true;
                }
                if origin == origin_b
                    && matches!(request, TextRequest::DirectRead { conversation_id, .. } if conversation_id == "c-bob")
                {
                    read_dm = true;
                }
            }
        }
        assert!(cleared_for_dm);
        assert!(read_dm);
    }

    #[gpui::test]
    fn in_flight_channel_history_does_not_mark_read_while_dm_open(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.direct.conversations =
                vec![conversation("c-bob", member("bob", "Bob"), true, None)];
            state.select_channel("general".into(), cx);
            assert!(
                state.servers[0]
                    .chat
                    .conversation
                    .as_ref()
                    .is_some_and(|conversation| conversation.awaiting.is_some())
            );
            state.select_dm(0, "c-bob".into(), cx);
            assert!(state.servers[0].chat.direct.open.is_some());
            state.apply_text_event(
                0,
                TextEvent::History {
                    channel_id: "general".into(),
                    before: None,
                    messages: vec![
                        channel_message(10, "general", "bob", "Bob", "late", None).message,
                    ],
                    has_more: false,
                },
                cx,
            );
        });
        let mut marked = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(changed, _, text::Command::Request { request, .. }) = command
                && changed == origin
                && matches!(request, TextRequest::MarkRead { .. })
            {
                marked = true;
            }
        }
        assert!(
            !marked,
            "a history response for a closed DM must not mark read"
        );
    }

    #[gpui::test]
    fn dm_list_view_without_open_dm_does_not_mark_channel_read(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _cx| state.servers[0].origin.clone());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                awaiting: Some(1),
                ..Conversation::default()
            });
            state.servers[0]
                .chat
                .expected
                .push_back(Expected::History(1));
            state.servers[0].chat.channel_summaries = HashMap::from([(
                "general".into(),
                ChannelSummary {
                    channel_id: "general".into(),
                    latest_message_id: Some(10),
                    latest_mention_id: Some(10),
                    last_read_message_id: None,
                    unread_count: 1,
                    mention_count: 1,
                },
            )]);
            state.open_dm_view(cx);
            assert!(state.dm_view);
            assert!(state.servers[0].chat.direct.open.is_none());
            state.apply_text_event(
                0,
                TextEvent::History {
                    channel_id: "general".into(),
                    before: None,
                    messages: vec![
                        channel_message(10, "general", "bob", "Bob", "late", None).message,
                    ],
                    has_more: false,
                },
                cx,
            );
            state.apply_text_event(
                0,
                TextEvent::ChannelActivity {
                    channel_id: "general".into(),
                    message_id: 11,
                    mentions_caller: false,
                    unread_count: 1,
                    mention_count: 1,
                },
                cx,
            );
            assert_eq!(
                state.channel_marker(0, "general"),
                Some(ChannelMarker::Mention)
            );
        });
        let mut marked = false;
        while let Ok(command) = receiver.try_recv() {
            if let Command::Text(changed, _, text::Command::Request { request, .. }) = command
                && changed == origin
                && matches!(request, TextRequest::MarkRead { .. })
            {
                marked = true;
            }
        }
        assert!(
            !marked,
            "a channel outside the active DM view must not mark read"
        );
    }

    use std::io::Cursor;
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

    static FAKE_AUDIO_STOPS: AtomicUsize = AtomicUsize::new(0);
    static FAKE_AUDIO_FINISHED: AtomicBool = AtomicBool::new(false);

    struct FakeAudioControl;

    impl media::AudioControl for FakeAudioControl {
        fn pause(&self) {}
        fn resume(&self) {}
        fn stop(&self) {
            FAKE_AUDIO_STOPS.fetch_add(1, Ordering::SeqCst);
        }
        fn finished(&self) -> bool {
            FAKE_AUDIO_FINISHED.load(Ordering::SeqCst)
        }
        fn take_error(&self) -> Option<String> {
            None
        }
    }

    fn fake_audio_start(
        _bytes: Vec<u8>,
        _volume: f32,
    ) -> Result<Box<dyn media::AudioControl>, String> {
        Ok(Box::new(FakeAudioControl))
    }

    static FAKE_SLIDER_DURATION_MS: AtomicU64 = AtomicU64::new(10_000);
    static FAKE_SLIDER_POSITION_MS: AtomicU64 = AtomicU64::new(2_500);
    static FAKE_SLIDER_SEEK_MS: AtomicU64 = AtomicU64::new(u64::MAX);
    static FAKE_SLIDER_VOLUME_BITS: AtomicU32 = AtomicU32::new(0);

    struct SliderAudioControl;

    impl media::AudioControl for SliderAudioControl {
        fn pause(&self) {}
        fn resume(&self) {}
        fn stop(&self) {}
        fn finished(&self) -> bool {
            false
        }
        fn take_error(&self) -> Option<String> {
            None
        }
        fn position(&self) -> Duration {
            Duration::from_millis(FAKE_SLIDER_POSITION_MS.load(Ordering::SeqCst))
        }
        fn duration(&self) -> Option<Duration> {
            Some(Duration::from_millis(
                FAKE_SLIDER_DURATION_MS.load(Ordering::SeqCst),
            ))
        }
        fn seek(&self, position: Duration) {
            let ms = position.as_millis() as u64;
            FAKE_SLIDER_SEEK_MS.store(ms, Ordering::SeqCst);
            FAKE_SLIDER_POSITION_MS.store(ms, Ordering::SeqCst);
        }
        fn set_volume(&self, volume: f32) {
            FAKE_SLIDER_VOLUME_BITS.store(volume.to_bits(), Ordering::SeqCst);
        }
    }

    fn slider_audio_start(
        _bytes: Vec<u8>,
        volume: f32,
    ) -> Result<Box<dyn media::AudioControl>, String> {
        FAKE_SLIDER_VOLUME_BITS.store(volume.to_bits(), Ordering::SeqCst);
        Ok(Box::new(SliderAudioControl))
    }

    fn failing_audio_start(
        _bytes: Vec<u8>,
        _volume: f32,
    ) -> Result<Box<dyn media::AudioControl>, String> {
        Err("No audio output".to_owned())
    }

    struct AsyncErrorAudio;

    impl media::AudioControl for AsyncErrorAudio {
        fn pause(&self) {}
        fn resume(&self) {}
        fn stop(&self) {}
        fn finished(&self) -> bool {
            true
        }
        fn take_error(&self) -> Option<String> {
            Some("Audio device lost".to_owned())
        }
    }

    fn async_error_audio_start(
        _bytes: Vec<u8>,
        _volume: f32,
    ) -> Result<Box<dyn media::AudioControl>, String> {
        Ok(Box::new(AsyncErrorAudio))
    }

    fn fake_video_open(_path: &std::path::Path) -> Result<media::OpenVideo, String> {
        Ok(media::OpenVideo::default())
    }

    fn failing_video_open(_path: &std::path::Path) -> Result<media::OpenVideo, String> {
        Err("No video player".to_owned())
    }

    fn exiting_video_open(_path: &std::path::Path) -> Result<media::OpenVideo, String> {
        Ok(media::OpenVideo::errored(
            "The default video player failed.",
        ))
    }

    fn test_webm() -> Vec<u8> {
        b"\x1a\x45\xdf\xa3webm".to_vec()
    }

    fn tiny_attachment_png() -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 255]));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn test_attachment(id: &str, kind: AttachmentKind) -> Attachment {
        let (extension, media_type, width, height) = match kind {
            AttachmentKind::Image => ("png", "image/png", Some(2), Some(2)),
            AttachmentKind::Audio => ("ogg", "audio/ogg", None, None),
            AttachmentKind::Video => ("webm", "video/webm", None, None),
            AttachmentKind::File => ("zip", "application/zip", None, None),
        };
        Attachment {
            id: id.to_owned(),
            kind,
            name: format!("{id}.{extension}"),
            media_type: media_type.to_owned(),
            size_bytes: 1234,
            url: format!("/v1/attachments/{id}"),
            width,
            height,
        }
    }

    fn test_draft(id: &str, kind: AttachmentKind) -> AttachmentDraft {
        let (extension, media_type, width, height) = match kind {
            AttachmentKind::Image => ("png", "image/png", Some(2), Some(2)),
            AttachmentKind::Audio => ("ogg", "audio/ogg", None, None),
            AttachmentKind::Video => ("mp4", "video/mp4", None, None),
            AttachmentKind::File => ("zip", "application/zip", None, None),
        };
        AttachmentDraft {
            id: format!("uploaded-{id}"),
            kind,
            name: format!("{id}.{extension}"),
            media_type: media_type.to_owned(),
            size_bytes: 1234,
            width,
            height,
        }
    }

    fn attached_text_message(
        id: i64,
        channel_id: &str,
        body: &str,
        attachments: Vec<Attachment>,
        expires_in_ms: Option<i64>,
    ) -> VisibleMessage {
        VisibleMessage::from(TextMessage {
            id,
            channel_id: channel_id.to_owned(),
            author_id: "bob".to_owned(),
            author_name: "Bob".to_owned(),
            body: body.to_owned(),
            sent_at_unix_ms: Some(1_700_000_000_000 + id),
            edited_at_unix_ms: None,
            expires_in_ms,
            reply_to: None,
            mentions: Vec::new(),
            attachments,
            preview: None,
        })
    }

    fn attached_direct_message(
        id: i64,
        body: &str,
        attachments: Vec<Attachment>,
        expires_in_ms: Option<i64>,
    ) -> DirectVisible {
        DirectVisible::from(DirectMessage {
            id,
            conversation_id: "c-bob".to_owned(),
            author_id: "bob".to_owned(),
            author_name: "Bob".to_owned(),
            body: body.to_owned(),
            sent_at_unix_ms: Some(1_700_000_000_000 + id),
            edited_at_unix_ms: None,
            expires_in_ms,
            reply_to: None,
            attachments,
            preview: None,
        })
    }

    fn flush_commands(receiver: &mut tokio::sync::mpsc::UnboundedReceiver<Command>) {
        while receiver.try_recv().is_ok() {}
    }

    #[test]
    fn attachment_only_messages_hide_the_empty_body_bubble() {
        assert!(!message_body_visible("", true));
        assert!(!message_body_visible("   \n", true));
        assert!(message_body_visible("", false));
        assert!(message_body_visible("caption", true));
    }

    #[gpui::test]
    fn attachment_staging_limits_removal_switching_and_archived_rules(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
        state.update(cx, |state, cx| {
            let home = Home {
                server_name: "Server".into(),
                membership: member("me", "Me"),
                members: vec![member("me", "Me")],
                channels: Vec::new(),
                server_icon: None,
                theme: None,
                upload_max_bytes: 1000,
                emotes: Vec::new(),
                channel_summaries: Vec::new(),
            };
            state.upsert_home(
                origin,
                ReadyServer {
                    home,
                    generation: 4,
                },
                cx,
            );
            assert_eq!(state.servers[0].upload_max_bytes, 1000);
            state.servers[0].channels = vec![
                text_channel("general", "General", false),
                text_channel("random", "Random", false),
                text_channel("archived", "Archived", true),
            ];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                loaded: true,
                ..Conversation::default()
            });
            state.servers[0].chat.direct.conversations = vec![
                conversation("c-bob", member("bob", "Bob"), true, None),
                conversation("c-carol", member("carol", "Carol"), true, None),
            ];

            let png = tiny_attachment_png();
            assert!(state.stage_attachment("../../photo.png".into(), png.clone()));
            assert_eq!(state.staged_attachments[0].name, "photo.png");
            assert_eq!(state.staged_attachments[0].content_type, "image/png");
            assert!(!state.stage_attachment("empty.png".into(), Vec::new()));
            assert!(
                state
                    .attachment_error
                    .as_deref()
                    .is_some_and(|error| error.contains("empty"))
            );
            assert!(!state.stage_attachment("huge.bin".into(), vec![0u8; 1001]));
            assert!(
                state
                    .attachment_error
                    .as_deref()
                    .is_some_and(|error| error.contains("too large"))
            );
            while state.staged_attachments.len() < 4 {
                assert!(state.stage_attachment("more.png".into(), png.clone()));
            }
            assert!(!state.stage_attachment("fifth.png".into(), png.clone()));
            assert!(
                state
                    .attachment_error
                    .as_deref()
                    .is_some_and(|error| error.contains("four"))
            );
            let remove_id = state.staged_attachments[1].id.clone();
            state.remove_staged_attachment(&remove_id);
            assert_eq!(state.staged_attachments.len(), 3);
            assert!(state.stage_attachment("fourth.png".into(), png.clone()));
            assert_eq!(state.staged_attachments.len(), 4);

            // Switching channel clears staged files.
            state.select_channel("random".into(), cx);
            assert!(state.staged_attachments.is_empty());
            assert!(state.stage_attachment("channel.png".into(), png.clone()));
            // Switching to a direct message clears staged files.
            state.select_dm(0, "c-bob".into(), cx);
            assert!(state.staged_attachments.is_empty());
            assert!(state.stage_attachment("dm.png".into(), png.clone()));
            // Switching DM conversations clears staged files.
            state.select_dm(0, "c-carol".into(), cx);
            assert!(state.staged_attachments.is_empty());
            assert!(state.stage_attachment("dm2.png".into(), png.clone()));
            // Switching server clears staged files.
            let other_origin = Origin::parse("https://other.example").unwrap();
            let mut second = server(&Options {
                origin: other_origin,
            });
            second.chat.connection = Conn::Online(8);
            state.servers.push(second);
            state.switch_server(1, cx);
            assert!(state.staged_attachments.is_empty());

            // Archived channels cannot stage or send attachments.
            state.switch_server(0, cx);
            state.servers[0].chat.direct.open = None;
            state.servers[0].channels = vec![text_channel("archived", "Archived", true)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "archived".into(),
                loaded: true,
                ..Conversation::default()
            });
            assert!(!state.stage_attachment("archived.png".into(), png.clone()));
            assert!(
                state
                    .attachment_error
                    .as_deref()
                    .is_some_and(|error| error.contains("Archived"))
            );
            state.composer.update(cx, |input, cx| {
                input.set_content("blocked".into(), String::new(), cx)
            });
            state.submit_composer(cx);
            assert!(state.servers[0].chat.pending.is_empty());
        });
        flush_commands(&mut receiver);
    }

    #[gpui::test]
    fn attachment_upload_send_failures_retry_reuses_uploaded_ids(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
        let png = tiny_attachment_png();
        state.update(cx, |state, cx| {
            state.servers[0].upload_max_bytes = 1024 * 1024;
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                loaded: true,
                ..Conversation::default()
            });
            assert!(state.stage_attachment("one.png".into(), png.clone()));
            assert!(state.stage_attachment("two.png".into(), png.clone()));
            assert_eq!(state.staged_attachments.len(), 2);
            state.composer.update(cx, |input, cx| {
                input.set_content(String::new(), String::new(), cx)
            });
            flush_commands(&mut receiver);
            state.submit_composer(cx);
            assert!(state.staged_attachments.is_empty());
            assert_eq!(state.servers[0].chat.pending.len(), 1);
            assert!(matches!(
                state.servers[0].chat.pending[0].status,
                SendStatus::Uploading
            ));
        });
        let mut uploads = Vec::new();
        for _ in 0..2 {
            match receiver.try_recv() {
                Ok(Command::UploadAttachment {
                    client_id,
                    target,
                    name,
                    content_type,
                    bytes,
                    ..
                }) => {
                    assert_eq!(target, UploadTarget::Channel("general".into()));
                    assert_eq!(content_type, "image/png");
                    assert_eq!(bytes, png);
                    uploads.push((client_id, name));
                }
                _ => panic!("expected attachment upload"),
            }
        }
        assert!(
            receiver.try_recv().is_err(),
            "must not send before uploads finish"
        );
        let first = uploads[0].0.clone();
        let second = uploads[1].0.clone();
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentUploaded {
                    origin: origin.clone(),
                    client_id: first.clone(),
                    result: Ok(test_draft(&first, AttachmentKind::Image)),
                },
                cx,
            );
            assert!(matches!(
                state.servers[0].chat.pending[0].status,
                SendStatus::Uploading
            ));
        });
        assert!(receiver.try_recv().is_err());
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentUploaded {
                    origin: origin.clone(),
                    client_id: second.clone(),
                    result: Err(AttachmentError::Rejected("Server rejected second".into())),
                },
                cx,
            );
            assert!(matches!(
                &state.servers[0].chat.pending[0].status,
                SendStatus::Failed(message) if message == "Server rejected second"
            ));
        });
        assert!(receiver.try_recv().is_err(), "upload failure must not send");
        let send_id = state.read_with(cx, |state, _| state.servers[0].chat.pending[0].id.clone());
        state.update(cx, |state, _cx| state.retry_pending(0, &send_id));
        match receiver.try_recv() {
            Ok(Command::UploadAttachment { client_id, .. }) => {
                assert_eq!(client_id, second);
            }
            _ => panic!("expected retry of only the failed upload"),
        }
        assert!(receiver.try_recv().is_err());
        state.update(cx, |state, cx| {
            let second_id = second.clone();
            state.apply(
                Reply::AttachmentUploaded {
                    origin: origin.clone(),
                    client_id: second_id.clone(),
                    result: Ok(test_draft(&second_id, AttachmentKind::Image)),
                },
                cx,
            );
        });
        let attachment_ids = match receiver.try_recv() {
            Ok(Command::Text(
                _,
                _,
                text::Command::Request {
                    request:
                        TextRequest::Send {
                            send_id,
                            body,
                            attachments,
                            ..
                        },
                    ..
                },
            )) => {
                assert_eq!(
                    send_id,
                    state.read_with(cx, |state, _| state.servers[0].chat.pending[0].id.clone())
                );
                assert!(body.is_empty());
                attachments
            }
            _ => panic!("expected channel send after uploads"),
        };
        assert_eq!(
            attachment_ids,
            vec![format!("uploaded-{first}"), format!("uploaded-{second}")]
        );
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::Rejected {
                    send_id: Some(send_id.clone()),
                    message: "rejected".into(),
                },
                cx,
            );
        });
        state.update(cx, |state, _cx| state.retry_pending(0, &send_id));
        match receiver.try_recv() {
            Ok(Command::Text(
                _,
                _,
                text::Command::Request {
                    request: TextRequest::Send { attachments, .. },
                    ..
                },
            )) => assert_eq!(attachments, attachment_ids),
            _ => panic!("expected retry with reused attachment ids"),
        }
        assert!(receiver.try_recv().is_err(), "retry must not re-upload");
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::Accepted {
                    send_id: send_id.clone(),
                    message: Some(TextMessage {
                        id: 99,
                        channel_id: "general".into(),
                        author_id: "me".into(),
                        author_name: "Me".into(),
                        body: String::new(),
                        sent_at_unix_ms: Some(1_700_000_000_099),
                        edited_at_unix_ms: None,
                        expires_in_ms: None,
                        reply_to: None,
                        mentions: Vec::new(),
                        attachments: vec![test_attachment("final-one", AttachmentKind::Image)],
                        preview: None,
                    }),
                },
                cx,
            );
            assert!(state.servers[0].chat.pending.is_empty());
            assert_eq!(
                state.servers[0]
                    .chat
                    .conversation
                    .as_ref()
                    .unwrap()
                    .messages[&99]
                    .message
                    .attachments[0]
                    .id,
                "final-one"
            );
        });
    }

    #[gpui::test]
    fn direct_attachment_upload_acceptance_and_direct_list_label(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
        let png = tiny_attachment_png();
        state.update(cx, |state, cx| {
            state.servers[0].upload_max_bytes = 1024 * 1024;
            state.servers[0].chat.direct.conversations =
                vec![conversation("c-bob", member("bob", "Bob"), true, None)];
            let mut open = DirectChat::new("c-bob".into());
            open.loaded = true;
            state.servers[0].chat.direct.open = Some(open);
            assert!(state.stage_attachment("dm.png".into(), png.clone()));
            state.composer.update(cx, |input, cx| {
                input.set_content(String::new(), String::new(), cx)
            });
            flush_commands(&mut receiver);
            state.submit_composer(cx);
            assert_eq!(state.servers[0].chat.direct.pending.len(), 1);
        });
        let client_id = match receiver.try_recv() {
            Ok(Command::UploadAttachment {
                client_id, target, ..
            }) => {
                assert_eq!(target, UploadTarget::Direct("c-bob".into()));
                client_id
            }
            _ => panic!("expected direct upload"),
        };
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentUploaded {
                    origin: origin.clone(),
                    client_id: client_id.clone(),
                    result: Ok(test_draft(&client_id, AttachmentKind::Image)),
                },
                cx,
            );
        });
        let send_id = match receiver.try_recv() {
            Ok(Command::Text(
                _,
                _,
                text::Command::Request {
                    request:
                        TextRequest::DirectSend {
                            send_id,
                            attachments,
                            ..
                        },
                    ..
                },
            )) => {
                assert_eq!(attachments, vec![format!("uploaded-{client_id}")]);
                send_id
            }
            _ => panic!("expected direct send"),
        };
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::DirectAccepted {
                    send_id,
                    message: Some(DirectMessage {
                        id: 50,
                        conversation_id: "c-bob".into(),
                        author_id: "me".into(),
                        author_name: "Me".into(),
                        body: String::new(),
                        sent_at_unix_ms: Some(1_700_000_000_050),
                        edited_at_unix_ms: None,
                        expires_in_ms: None,
                        reply_to: None,
                        attachments: vec![test_attachment("dm-final", AttachmentKind::Image)],
                        preview: None,
                    }),
                },
                cx,
            );
            assert!(state.servers[0].chat.direct.pending.is_empty());
            let open = state.servers[0].chat.direct.open.as_ref().unwrap();
            assert_eq!(open.messages[&50].message.attachments[0].id, "dm-final");
            assert!(
                state.servers[0].chat.direct.conversations[0]
                    .last_message
                    .as_ref()
                    .is_some_and(|message| message.attachments.len() == 1)
            );
            let rows = aggregate_direct_rows(&state.servers, &HashMap::new(), None);
            assert_eq!(rows[0].preview, "1 attachment");
        });
    }

    #[gpui::test]
    fn image_fetch_is_same_origin_decoded_and_failures_degrade(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
        let mut evil = test_attachment("evil", AttachmentKind::Image);
        evil.url = "https://evil.example/image.png".into();
        let image_one = test_attachment("img1", AttachmentKind::Image);
        let image_two = test_attachment("img2", AttachmentKind::Image);
        state.update(cx, |state, _cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    attached_text_message(
                        1,
                        "general",
                        "",
                        vec![image_one.clone(), image_two.clone(), evil.clone()],
                        None,
                    ),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            flush_commands(&mut receiver);
            state.ensure_attachment_images();
        });
        let mut fetched = HashSet::new();
        while let Ok(command) = receiver.try_recv() {
            match command {
                Command::FetchAttachment {
                    origin: command_origin,
                    attachment_id,
                    kind,
                    url,
                } => {
                    assert!(command_origin == origin);
                    assert_eq!(kind, AttachmentKind::Image);
                    assert!(url.starts_with('/'));
                    fetched.insert(attachment_id);
                }
                _ => panic!("unexpected command while prefetching images"),
            }
        }
        assert_eq!(fetched.len(), 2);
        assert!(!fetched.contains("evil"));
        let evil_key = attachment_media_key(&origin, "evil");
        assert!(state.read_with(cx, |state, _| {
            state.media_image_failed.contains(&evil_key)
        }));
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "img1".into(),
                    kind: AttachmentKind::Image,
                    result: Ok(tiny_attachment_png()),
                },
                cx,
            );
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "img2".into(),
                    kind: AttachmentKind::Image,
                    result: Ok(b"not a png".to_vec()),
                },
                cx,
            );
        });
        cx.run_until_parked();
        state.update(cx, |state, _cx| {
            let rows = state.attachment_rows(
                &origin,
                &[image_one.clone(), image_two.clone(), evil.clone()],
            );
            assert!(rows[0].image.is_some());
            assert!(!rows[0].image_failed);
            assert!(rows[1].image.is_none());
            assert!(rows[1].image_failed);
            assert!(rows[2].image_failed);
        });
    }

    #[gpui::test]
    fn audio_slider_seeks_clamps_volume_and_exposes_progress(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
        let audio = test_attachment("slider-a", AttachmentKind::Audio);
        FAKE_SLIDER_DURATION_MS.store(10_000, Ordering::SeqCst);
        FAKE_SLIDER_POSITION_MS.store(2_500, Ordering::SeqCst);
        FAKE_SLIDER_SEEK_MS.store(u64::MAX, Ordering::SeqCst);
        FAKE_SLIDER_VOLUME_BITS.store(0, Ordering::SeqCst);
        state.update(cx, |state, cx| {
            state.audio_starter = slider_audio_start;
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    attached_text_message(1, "general", "", vec![audio.clone()], None),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            flush_commands(&mut receiver);
            state.ensure_attachment_images();
            state.set_attachment_audio_volume(&origin, "slider-a", 0.25, cx);
            assert!(
                receiver.try_recv().is_err(),
                "changing volume must not fetch audio"
            );
            state.toggle_attachment_audio(origin.clone(), audio.clone(), cx);
            state.set_attachment_audio_volume(&origin, "slider-a", 0.5, cx);
        });
        match receiver.try_recv() {
            Ok(Command::FetchAttachment { attachment_id, .. }) => {
                assert_eq!(attachment_id, "slider-a");
            }
            _ => panic!("expected explicit audio fetch"),
        }
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "slider-a".into(),
                    kind: AttachmentKind::Audio,
                    result: Ok(b"slider-audio".to_vec()),
                },
                cx,
            );
            let rows = state.attachment_rows(&origin, std::slice::from_ref(&audio));
            assert_eq!(rows[0].audio_duration_ms, Some(10_000));
            assert_eq!(rows[0].audio_position_ms, Some(2_500));
            assert_eq!(rows[0].audio_volume, 0.5);
            assert_eq!(
                f32::from_bits(FAKE_SLIDER_VOLUME_BITS.load(Ordering::SeqCst)),
                0.5
            );
            assert!(
                state.periodic_tick(cx),
                "playing audio must keep redrawing the time slider"
            );
            state.seek_attachment_audio(&origin, "slider-a", 0.5, cx);
            let rows = state.attachment_rows(&origin, std::slice::from_ref(&audio));
            assert_eq!(rows[0].audio_position_ms, Some(5_000));
            state.set_attachment_audio_volume(&origin, "slider-a", 1.7, cx);
            assert_eq!(
                f32::from_bits(FAKE_SLIDER_VOLUME_BITS.load(Ordering::SeqCst)),
                1.0
            );
            state.set_attachment_audio_volume(&origin, "slider-a", 0.35, cx);
            let rows = state.attachment_rows(&origin, std::slice::from_ref(&audio));
            assert_eq!(rows[0].audio_volume, 0.35);
        });
        assert_eq!(FAKE_SLIDER_SEEK_MS.load(Ordering::SeqCst), 5_000);
        assert_eq!(
            f32::from_bits(FAKE_SLIDER_VOLUME_BITS.load(Ordering::SeqCst)),
            0.35
        );
    }

    #[cfg(debug_assertions)]
    struct MediaTestView(Entity<ShellState>);

    #[cfg(debug_assertions)]
    impl Render for MediaTestView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn rendered_mp4_plays_and_replays_inline_without_opening_another_window(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.executor().allow_parking(); // libmpv wakes the app from its worker thread.
        let dir = tempfile::tempdir().unwrap();
        let (state, mut commands) = state_with_server(cx, dir.path(), HashMap::new());
        let mp4 = |id| Attachment {
            media_type: "video/mp4".into(),
            name: "inline.mp4".into(),
            ..test_attachment(id, AttachmentKind::Video)
        };
        let audio = test_attachment("dm-audio", AttachmentKind::Audio);
        let origin = state.update(cx, |state, cx| {
            state.video_opener = |_| panic!("MP4 must not use the system player");
            state.servers[0].theme = Some(ServerTheme {
                accent: "#000000".into(),
                background: "#ffffff".into(),
                surface: "#ffffff".into(),
                text: "#000000".into(),
            });
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.direct.conversations =
                vec![conversation("c-bob", member("bob", "Bob"), true, None)];
            state.select_channel("general".into(), cx);
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    attached_text_message(1, "general", "", vec![mp4("inline-clip")], None),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            flush_commands(&mut commands);
            state.servers[0].origin.clone()
        });
        let window = cx.add_window(|_, _| MediaTestView(state.clone()));
        let mut view = gpui::VisualTestContext::from_window(*window, cx);
        let click = |view: &mut gpui::VisualTestContext, selector| {
            let at = view
                .debug_bounds(selector)
                .unwrap_or_else(|| panic!("missing rendered control {selector}"))
                .center();
            view.simulate_mouse_move(at, None, gpui::Modifiers::none());
            view.simulate_click(at, gpui::Modifiers::none());
        };
        view.run_until_parked();
        assert!(
            commands.try_recv().is_err(),
            "rendering must not fetch the MP4"
        );
        assert!(view.debug_bounds("inline-mp4-player").is_none());
        let play = |view: &mut gpui::VisualTestContext,
                    commands: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
                    selector,
                    id| {
            click(view, selector);
            assert!(
                matches!(
                    commands.try_recv(),
                    Ok(Command::FetchAttachment { kind: AttachmentKind::Video, attachment_id, .. })
                        if attachment_id == id
                ),
                "Play must fetch {id}"
            );
        };
        play(
            &mut view,
            &mut commands,
            "video-play-0-1-inline-clip",
            "inline-clip",
        );
        let fetch_complete = |cx: &mut gpui::TestAppContext, id: &str| {
            state.update(cx, |state, cx| {
                state.apply(
                    Reply::AttachmentFetched {
                        origin: origin.clone(),
                        attachment_id: id.into(),
                        kind: AttachmentKind::Video,
                        result: Ok(include_bytes!("../tests/fixtures/inline.mp4").to_vec()),
                    },
                    cx,
                );
            });
        };
        fetch_complete(cx, "inline-clip");
        let wait_for =
            |view: &mut gpui::VisualTestContext, stage, ready: &mut dyn FnMut() -> bool| {
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    view.run_until_parked();
                    if ready() {
                        break;
                    }
                    assert!(Instant::now() < deadline, "MP4 failed to reach {stage}");
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
        let shows_red = |cx: &gpui::TestAppContext| {
            state.read_with(cx, |state, app| {
                state.inline_video.as_ref().is_some_and(|(_, player)| {
                    let player = player.read(app);
                    assert_eq!(player.error, None);
                    let center =
                        ((video::HEIGHT / 2 * video::WIDTH + video::WIDTH / 2) * 4) as usize;
                    player
                        .frame
                        .as_ref()
                        .is_some_and(|frame| frame.as_bytes(0).unwrap()[center + 2] > 180)
                })
            })
        };
        wait_for(&mut view, "first red frame", &mut || shows_red(cx));
        let frame = view.debug_bounds("inline-video-frame").unwrap();
        assert!(frame.size.width >= px(240.0) && frame.size.height > px(0.0));
        for selector in ["video-seek", "video-volume"] {
            let slider = view.debug_bounds(selector).unwrap();
            assert!(
                slider.bottom() <= frame.top(),
                "{selector} overlaps the video frame"
            );
        }
        let button = view.debug_bounds("inline-video-toggle").unwrap();
        let viewport = view.update(|window, _| {
            let center = button.center().scale(window.scale_factor());
            assert!(
                window.painted_quads().iter().any(|quad| {
                    quad.bounds.contains(&center)
                        && quad.content_mask.bounds.contains(&center)
                        && quad.background == col(Palette::DEFAULT.surface).into()
                }),
                "the MP4 button needs an opaque surface independent of the server's theme"
            );
            window.viewport_size()
        });
        click(&mut view, "inline-video-toggle");
        let player = state.read_with(cx, |state, _| {
            state.inline_video.as_ref().unwrap().1.clone()
        });
        player.read_with(cx, |player, _| {
            assert!(
                player.paused,
                "Pause click did not pause the video (button: {button:?}, frame: {frame:?}, viewport: {viewport:?}, active: {}, error: {:?})",
                player.playing.is_some(),
                player.error
            );
        });
        wait_for(&mut view, "known seek duration", &mut || {
            player.read_with(cx, |player, _| player.duration.is_some())
        });
        click(&mut view, "video-volume");
        click(&mut view, "video-seek");
        wait_for(&mut view, "volume and seek updates", &mut || {
            player.read_with(cx, |player, _| {
                assert_eq!(player.error, None);
                player.paused
                    && (player.volume - 0.5).abs() < 0.025
                    && (player.position - 0.6).abs() < 0.12
            })
        });
        click(&mut view, "inline-video-toggle");
        player.read_with(cx, |player, _| assert!(!player.paused));
        wait_for(&mut view, "end of video after Resume", &mut || {
            player.read_with(cx, |player, _| {
                assert_eq!(player.error, None);
                player.playing.is_none()
            })
        });
        assert!(view.debug_bounds("video-seek").is_some());
        assert!(view.debug_bounds("video-volume").is_some());
        let last_frame = player.read_with(cx, |player, _| player.frame.as_ref().unwrap().id);
        click(&mut view, "inline-video-toggle");
        wait_for(&mut view, "new frame after Replay", &mut || {
            player.read_with(cx, |player, _| {
                assert_eq!(player.error, None);
                (player.volume - 0.5).abs() < 0.025
                    && player
                        .frame
                        .as_ref()
                        .is_some_and(|frame| frame.id != last_frame)
            })
        });
        assert!(
            commands.try_recv().is_err(),
            "pause/resume/replay must not fetch again"
        );
        let path = player.read_with(cx, |player, _| player.temp.path().to_path_buf());
        drop(player);
        state.update(cx, |state, cx| {
            state.open_dm_view(cx);
            state.select_dm(0, "c-bob".into(), cx);
            state.servers[0].chat.direct.open = Some(DirectChat {
                messages: BTreeMap::from([(
                    2,
                    attached_direct_message(2, "", vec![mp4("dm-clip"), audio.clone()], None),
                )]),
                loaded: true,
                ..DirectChat::new("c-bob".into())
            });
        });
        wait_for(
            &mut view,
            "temporary video cleanup on navigation",
            &mut || !path.exists(),
        );
        assert!(view.debug_bounds("inline-mp4-player").is_none());

        flush_commands(&mut commands);
        play(
            &mut view,
            &mut commands,
            "video-play-0-2-dm-clip",
            "dm-clip",
        );
        state.update(cx, |state, cx| {
            state.toggle_attachment_audio(origin.clone(), audio.clone(), cx)
        });
        fetch_complete(cx, "dm-clip");
        view.run_until_parked();
        assert!(
            view.debug_bounds("inline-mp4-player").is_none(),
            "a superseded fetch must not start video"
        );

        flush_commands(&mut commands);
        play(
            &mut view,
            &mut commands,
            "video-play-0-2-dm-clip",
            "dm-clip",
        );
        fetch_complete(cx, "dm-clip");
        wait_for(
            &mut view,
            "inline playback in the direct conversation",
            &mut || {
                state.read_with(cx, |state, app| {
                    state.inline_video.as_ref().is_some_and(|(_, player)| {
                        let player = player.read(app);
                        assert_eq!(player.error, None);
                        player.frame.is_some()
                    })
                })
            },
        );
        assert!(view.debug_bounds("inline-video-frame").is_some());
        state.update(cx, |state, cx| {
            state.toggle_attachment_audio(origin.clone(), audio, cx)
        });
        view.run_until_parked();
        assert!(
            view.debug_bounds("inline-mp4-player").is_none(),
            "starting audio must stop inline video"
        );
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn rendered_audio_sliders_are_visible_and_volume_works_before_play(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let audio = test_attachment("idle-audio", AttachmentKind::Audio);
        let origin = state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.select_channel("general".into(), cx);
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    attached_text_message(1, "general", "", vec![audio.clone()], None),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            state.servers[0].origin.clone()
        });
        let window = cx.add_window(|_, _| MediaTestView(state.clone()));
        let mut view = gpui::VisualTestContext::from_window(*window, cx);
        view.run_until_parked();
        flush_commands(&mut receiver);
        let time = view.debug_bounds("audio-seek-1-idle-audio").unwrap();
        let volume = view.debug_bounds("audio-volume-1-idle-audio").unwrap();
        for point in [time.center(), volume.center()] {
            view.simulate_mouse_move(point, None, gpui::Modifiers::none());
            view.simulate_click(point, gpui::Modifiers::none());
        }
        assert!(receiver.try_recv().is_err(), "sliders must not fetch audio");
        state.update(cx, |state, cx| {
            assert_eq!(
                state.attachment_rows(&origin, std::slice::from_ref(&audio))[0].audio_volume,
                0.5
            );
            state.toggle_attachment_audio(origin.clone(), audio.clone(), cx);
        });
        view.run_until_parked();
        assert_eq!(view.debug_bounds("audio-seek-1-idle-audio"), Some(time));
        assert_eq!(view.debug_bounds("audio-volume-1-idle-audio"), Some(volume));
    }

    #[gpui::test]
    fn audio_fetches_only_on_click_play_pause_stops_other_and_reports_errors(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
        let audio_one = test_attachment("a1", AttachmentKind::Audio);
        let audio_two = test_attachment("a2", AttachmentKind::Audio);
        let audio_three = test_attachment("a3", AttachmentKind::Audio);
        let audio_four = test_attachment("a4", AttachmentKind::Audio);
        FAKE_AUDIO_STOPS.store(0, Ordering::SeqCst);
        FAKE_AUDIO_FINISHED.store(false, Ordering::SeqCst);
        state.update(cx, |state, cx| {
            state.audio_starter = fake_audio_start;
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    attached_text_message(
                        1,
                        "general",
                        "",
                        vec![
                            audio_one.clone(),
                            audio_two.clone(),
                            audio_three.clone(),
                            audio_four.clone(),
                        ],
                        None,
                    ),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            flush_commands(&mut receiver);
            state.ensure_attachment_images();
            assert!(
                receiver.try_recv().is_err(),
                "audio must not fetch until clicked"
            );
            assert!(state.media_audio_bytes.is_empty());
            state.toggle_attachment_audio(origin.clone(), audio_one.clone(), cx);
            assert!(state.audio_playback.is_none());
            assert!(
                state
                    .media_pending
                    .contains(&attachment_media_key(&origin, "a1"))
            );
        });
        match receiver.try_recv() {
            Ok(Command::FetchAttachment {
                origin: command_origin,
                attachment_id,
                kind,
                ..
            }) => {
                assert!(command_origin == origin);
                assert_eq!(attachment_id, "a1");
                assert_eq!(kind, AttachmentKind::Audio);
            }
            _ => panic!("expected explicit audio fetch"),
        }
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "a1".into(),
                    kind: AttachmentKind::Audio,
                    result: Ok(b"audio-one".to_vec()),
                },
                cx,
            );
            assert_eq!(
                state
                    .audio_playback
                    .as_ref()
                    .map(|active| active.key.as_str()),
                Some(attachment_media_key(&origin, "a1").as_str())
            );
            state.toggle_attachment_audio(origin.clone(), audio_one.clone(), cx);
            assert!(
                state
                    .audio_playback
                    .as_ref()
                    .is_some_and(|active| active.paused)
            );
            state.toggle_attachment_audio(origin.clone(), audio_one.clone(), cx);
            assert!(
                state
                    .audio_playback
                    .as_ref()
                    .is_some_and(|active| !active.paused)
            );
            state.toggle_attachment_audio(origin.clone(), audio_two.clone(), cx);
            assert!(state.audio_playback.is_none());
            assert!(
                state
                    .media_pending
                    .contains(&attachment_media_key(&origin, "a2"))
            );
        });
        assert_eq!(FAKE_AUDIO_STOPS.load(Ordering::SeqCst), 1);
        match receiver.try_recv() {
            Ok(Command::FetchAttachment { attachment_id, .. }) => assert_eq!(attachment_id, "a2"),
            _ => panic!("expected second audio fetch"),
        }
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "a2".into(),
                    kind: AttachmentKind::Audio,
                    result: Ok(b"audio-two".to_vec()),
                },
                cx,
            );
            assert_eq!(
                state
                    .audio_playback
                    .as_ref()
                    .map(|active| active.key.as_str()),
                Some(attachment_media_key(&origin, "a2").as_str())
            );
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "a3".into(),
                    kind: AttachmentKind::Audio,
                    result: Ok(b"audio-three".to_vec()),
                },
                cx,
            );
            assert_eq!(
                state
                    .audio_playback
                    .as_ref()
                    .map(|active| active.key.as_str()),
                Some(attachment_media_key(&origin, "a2").as_str()),
                "arriving audio bytes must not autoplay"
            );
            state.audio_starter = failing_audio_start;
            state.toggle_attachment_audio(origin.clone(), audio_three.clone(), cx);
            assert!(state.audio_playback.is_none());
            let key = attachment_media_key(&origin, "a3");
            assert_eq!(
                state.media_errors.get(&key).map(String::as_str),
                Some("No audio output")
            );
            state.toggle_attachment_audio(origin.clone(), audio_four.clone(), cx);
        });
        match receiver.try_recv() {
            Ok(Command::FetchAttachment { attachment_id, .. }) => assert_eq!(attachment_id, "a4"),
            _ => panic!("expected fourth audio fetch"),
        }
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentFetched {
                    origin,
                    attachment_id: "a4".into(),
                    kind: AttachmentKind::Audio,
                    result: Err(AttachmentError::Rejected("Audio expired".into())),
                },
                cx,
            );
        });
        state.read_with(cx, |state, _| {
            assert_eq!(
                state
                    .media_errors
                    .get(&attachment_media_key(&state.servers[0].origin, "a4"))
                    .map(String::as_str),
                Some("Audio expired")
            );
            assert!(state.audio_requested.is_none());
            assert!(state.media_pending.is_empty());
        });
    }

    #[gpui::test]
    fn media_expiry_drops_cards_audio_and_video_temp_files_in_both_views(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
        let channel_video = test_attachment("cv", AttachmentKind::Video);
        let channel_image = test_attachment("ci", AttachmentKind::Image);
        let channel_audio = test_attachment("ca", AttachmentKind::Audio);
        let direct_video = test_attachment("dv", AttachmentKind::Video);
        let direct_image = test_attachment("di", AttachmentKind::Image);
        let direct_audio = test_attachment("da", AttachmentKind::Audio);
        state.update(cx, |state, cx| {
            state.audio_starter = fake_audio_start;
            state.video_opener = fake_video_open;
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    attached_text_message(
                        1,
                        "general",
                        "",
                        vec![
                            channel_video.clone(),
                            channel_image.clone(),
                            channel_audio.clone(),
                        ],
                        Some(0),
                    ),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            state.servers[0].chat.direct.conversations =
                vec![conversation("c-bob", member("bob", "Bob"), true, None)];
            state.servers[0].chat.direct.open = Some(DirectChat {
                messages: BTreeMap::from([(
                    2,
                    attached_direct_message(
                        2,
                        "",
                        vec![
                            direct_video.clone(),
                            direct_image.clone(),
                            direct_audio.clone(),
                        ],
                        Some(0),
                    ),
                )]),
                loaded: true,
                ..DirectChat::new("c-bob".into())
            });
            flush_commands(&mut receiver);
            state.play_attachment_video(origin.clone(), channel_video.clone(), cx);
            state.play_attachment_video(origin.clone(), direct_video.clone(), cx);
            assert_eq!(state.media_pending.len(), 2);
        });
        let mut video_fetches = 0;
        while let Ok(command) = receiver.try_recv() {
            if let Command::FetchAttachment {
                kind: AttachmentKind::Video,
                ..
            } = command
            {
                video_fetches += 1;
            }
        }
        assert_eq!(video_fetches, 2);
        let png = tiny_attachment_png();
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "cv".into(),
                    kind: AttachmentKind::Video,
                    result: Ok(test_webm()),
                },
                cx,
            );
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "dv".into(),
                    kind: AttachmentKind::Video,
                    result: Ok(test_webm()),
                },
                cx,
            );
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "ci".into(),
                    kind: AttachmentKind::Image,
                    result: Ok(png),
                },
                cx,
            );
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "di".into(),
                    kind: AttachmentKind::Image,
                    result: Ok(tiny_attachment_png()),
                },
                cx,
            );
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "ca".into(),
                    kind: AttachmentKind::Audio,
                    result: Ok(b"audio".to_vec()),
                },
                cx,
            );
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "da".into(),
                    kind: AttachmentKind::Audio,
                    result: Ok(b"audio".to_vec()),
                },
                cx,
            );
            state.toggle_attachment_audio(origin.clone(), channel_audio.clone(), cx);
            assert!(state.audio_playback.is_some());
        });
        cx.run_until_parked();
        let paths: Vec<_> = state.read_with(cx, |state, _| {
            assert_eq!(state.media_images.len(), 2);
            assert_eq!(state.media_audio_bytes.len(), 2);
            assert_eq!(state.video_playbacks.len(), 2);
            state
                .video_playbacks
                .values()
                .map(|playback| playback.temp.path().to_path_buf())
                .collect()
        });
        assert!(paths.iter().all(|path| path.exists()));
        state.update(cx, |state, _cx| {
            assert!(state.expire_pending_all());
            assert!(
                state.servers[0]
                    .chat
                    .conversation
                    .as_ref()
                    .unwrap()
                    .messages
                    .is_empty()
            );
            assert!(
                state.servers[0]
                    .chat
                    .direct
                    .open
                    .as_ref()
                    .unwrap()
                    .messages
                    .is_empty()
            );
            assert!(state.media_images.is_empty());
            assert!(state.media_audio_bytes.is_empty());
            assert!(state.video_playbacks.is_empty());
            assert!(state.media_pending.is_empty());
            assert!(state.audio_playback.is_none());
        });
        assert!(paths.iter().all(|path| !path.exists()));

        // A video opener failure is reported beside the card and leaves no temp.
        let failed_video = test_attachment("vf", AttachmentKind::Video);
        state.update(cx, |state, cx| {
            state.video_opener = failing_video_open;
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    3,
                    attached_text_message(3, "general", "", vec![failed_video.clone()], None),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "vf".into(),
                    kind: AttachmentKind::Video,
                    result: Ok(test_webm()),
                },
                cx,
            );
        });
        cx.run_until_parked();
        let key = attachment_media_key(&origin, "vf");
        state.read_with(cx, |state, _| {
            assert_eq!(
                state.media_errors.get(&key).map(String::as_str),
                Some("No video player")
            );
            assert!(!state.video_playbacks.contains_key(&key));
        });
    }

    #[gpui::test]
    fn async_audio_and_video_player_failures_are_polled(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let origin = state.read_with(cx, |state, _| state.servers[0].origin.clone());
        let audio = test_attachment("aa", AttachmentKind::Audio);
        let video = test_attachment("av", AttachmentKind::Video);
        state.update(cx, |state, _cx| {
            state.audio_starter = async_error_audio_start;
            state.video_opener = exiting_video_open;
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([(
                    1,
                    attached_text_message(
                        1,
                        "general",
                        "",
                        vec![audio.clone(), video.clone()],
                        None,
                    ),
                )]),
                loaded: true,
                ..Conversation::default()
            });
            flush_commands(&mut receiver);
        });
        state.update(cx, |state, cx| {
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "aa".into(),
                    kind: AttachmentKind::Audio,
                    result: Ok(b"audio".to_vec()),
                },
                cx,
            );
            state.apply(
                Reply::AttachmentFetched {
                    origin: origin.clone(),
                    attachment_id: "av".into(),
                    kind: AttachmentKind::Video,
                    result: Ok(test_webm()),
                },
                cx,
            );
        });
        cx.run_until_parked();
        let video_path = state.read_with(cx, |state, _| {
            let key = attachment_media_key(&origin, "av");
            assert!(state.video_playbacks.contains_key(&key));
            state.video_playbacks[&key].temp.path().to_path_buf()
        });
        assert!(video_path.exists());
        state.update(cx, |state, cx| {
            state.toggle_attachment_audio(origin.clone(), audio.clone(), cx);
            assert!(state.audio_playback.is_some());
            assert!(state.periodic_tick(cx));
            assert!(state.audio_playback.is_none());
            assert_eq!(
                state
                    .media_errors
                    .get(&attachment_media_key(&origin, "aa"))
                    .map(String::as_str),
                Some("Audio device lost")
            );
            assert_eq!(
                state
                    .media_errors
                    .get(&attachment_media_key(&origin, "av"))
                    .map(String::as_str),
                Some("The default video player failed.")
            );
            assert!(state.video_playbacks.is_empty());
        });
        assert!(!video_path.exists());
    }

    fn link_preview(domain: &str, title: &str, url: &str) -> LinkPreview {
        LinkPreview {
            url: url.to_owned(),
            domain: domain.to_owned(),
            title: title.to_owned(),
        }
    }

    #[test]
    fn links_and_preview_cards_are_safe_bounded_and_fallback_to_plain_links() {
        let channel = channel_message(
            1,
            "general",
            "bob",
            "Bob",
            "Read (https://example.com/docs/page). Then http://example.org/a?b=1, and https://example.com/a_(b)!",
            None,
        );
        let spans = link_spans(&channel.message.body);
        assert_eq!(
            spans
                .iter()
                .map(|span| span.url.as_str())
                .collect::<Vec<_>>(),
            vec![
                "https://example.com/docs/page",
                "http://example.org/a?b=1",
                "https://example.com/a_(b)",
            ]
        );
        assert_eq!(
            spans[0].range.clone().start,
            channel
                .message
                .body
                .find("https://example.com/docs/page")
                .unwrap()
        );
        assert_eq!(
            &channel.message.body[spans[0].range.clone()],
            "https://example.com/docs/page"
        );

        let direct = message(
            2,
            "c-bob",
            "bob",
            "Bob",
            "mailto:user@example.com javascript:alert(1) ftp://files.example.com https://direct.example/path!",
            1_700_000_000_002,
        );
        let direct_spans = link_spans(&direct.body);
        assert_eq!(
            direct_spans
                .iter()
                .map(|span| span.url.as_str())
                .collect::<Vec<_>>(),
            vec!["https://direct.example/path"]
        );

        let unsafe_text = direct.body.clone() + " https://";
        assert_eq!(
            link_spans(&unsafe_text)
                .iter()
                .map(|span| span.url.as_str())
                .collect::<Vec<_>>(),
            vec!["https://direct.example/path"]
        );
        let html_like = "<a title=\">\" href=\"https://evil.example/x\">click</a> <https://also.example> https://safe.example/a.";
        assert_eq!(
            link_spans(html_like)
                .iter()
                .map(|span| span.url.as_str())
                .collect::<Vec<_>>(),
            vec!["https://safe.example/a"]
        );
        assert!(html_like.contains("<a title=\">\" href=\"https://evil.example/x\">"));
        let unclosed = "<a href=\"https://evil.example/x\" https://safe.example/a";
        assert!(link_spans(unclosed).is_empty());
        assert_eq!(
            link_spans("<!-- https://comment.example/x --> https://safe.example/a")
                .iter()
                .map(|span| span.url.as_str())
                .collect::<Vec<_>>(),
            vec!["https://safe.example/a"]
        );
        assert!(
            link_spans("2 < 3 https://kept.example/x")
                .iter()
                .any(|span| {
                    span.url == "https://kept.example/x"
                        && &"2 < 3 https://kept.example/x"[span.range.clone()]
                            == "https://kept.example/x"
                })
        );

        let long_title = format!("  <b>{}\n\t</b>  ", "x".repeat(250));
        let card = preview_card_data(&link_preview(
            "example.com",
            &long_title,
            "https://example.com/page",
        ))
        .unwrap();
        assert_eq!(card.domain, "example.com");
        assert!(card.title.starts_with("<b>"));
        assert!(card.title.chars().count() <= MAX_PREVIEW_TITLE_CHARS);
        assert!(!card.title.chars().any(char::is_control));
        let long_domain = format!("{}.example", "d".repeat(250));
        let card = preview_card_data(&link_preview(
            &long_domain,
            "Title",
            "https://example.com/page",
        ))
        .unwrap();
        assert!(card.domain.chars().count() <= MAX_PREVIEW_DOMAIN_CHARS);
        assert_eq!(
            preview_card_data(&link_preview("", "", "https://fallback.example/path"))
                .unwrap()
                .domain,
            "fallback.example"
        );
        assert!(
            preview_card_data(&link_preview("example.com", "Bad", "javascript:alert(1)")).is_none()
        );
        assert!(
            preview_card_data(&link_preview("example.com", "Bad", "https://exa mple.com"))
                .is_none()
        );
        assert_eq!(
            preview_card_data(&link_preview(
                "example.com",
                "Hello & <World>",
                "https://example.com/page"
            ))
            .unwrap()
            .title,
            "Hello & <World>"
        );

        assert_eq!(
            direct_list_preview(Some(&message(
                3,
                "c-bob",
                "bob",
                "Bob",
                "see https://plain.example/x.",
                1_700_000_000_003,
            ))),
            "see https://plain.example/x."
        );
        let mut with_preview = message(
            4,
            "c-bob",
            "bob",
            "Bob",
            "https://example.com/page",
            1_700_000_000_004,
        );
        with_preview.preview = Some(link_preview(
            "example.com",
            "Example title",
            "https://example.com/page",
        ));
        assert_eq!(
            direct_list_preview(Some(&with_preview)),
            "example.com · Example title"
        );
        assert_eq!(
            link_spans("https://plain.example/x.").first().unwrap().url,
            "https://plain.example/x"
        );
    }

    #[gpui::test]
    fn preview_updates_update_existing_cards_without_duplicates_or_scrolling(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let preview = link_preview("example.com", "Example title", "https://example.com/page");
        let expired_preview =
            link_preview("expired.example", "Expired", "https://expired.example/x");
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            let mut expired = channel_message(
                3,
                "general",
                "bob",
                "Bob",
                "expired https://expired.example/x",
                None,
            );
            expired.expires_at = Some(Instant::now() - Duration::from_secs(1));
            state.servers[0].chat.conversation = Some(Conversation {
                channel_id: "general".into(),
                messages: BTreeMap::from([
                    (
                        1,
                        channel_message(
                            1,
                            "general",
                            "bob",
                            "Bob",
                            "see https://example.com/page",
                            None,
                        ),
                    ),
                    (
                        2,
                        channel_message(2, "general", "me", "Me", "another message", None),
                    ),
                    (3, expired),
                ]),
                loaded: true,
                ..Conversation::default()
            });
            let scroll_before = state.servers[0].chat.scroll.offset();
            state.apply_text_event(
                0,
                TextEvent::PreviewUpdated {
                    channel_id: "general".into(),
                    message_id: 1,
                    preview: preview.clone(),
                },
                cx,
            );
            {
                let conversation = state.servers[0].chat.conversation.as_ref().unwrap();
                assert_eq!(conversation.messages.len(), 3);
                let updated = conversation.messages.get(&1).unwrap();
                assert_eq!(updated.message.body, "see https://example.com/page");
                assert_eq!(updated.message.preview.as_ref(), Some(&preview));
                assert!(preview_card_data(updated.message.preview.as_ref().unwrap()).is_some());
                assert_eq!(conversation.messages.get(&2).unwrap().message.preview, None);
            }
            state.apply_text_event(
                0,
                TextEvent::PreviewUpdated {
                    channel_id: "general".into(),
                    message_id: 1,
                    preview: preview.clone(),
                },
                cx,
            );
            assert_eq!(
                state.servers[0]
                    .chat
                    .conversation
                    .as_ref()
                    .unwrap()
                    .messages
                    .len(),
                3
            );
            state.apply_text_event(
                0,
                TextEvent::PreviewUpdated {
                    channel_id: "general".into(),
                    message_id: 1,
                    preview: link_preview(
                        "example.com",
                        "Updated title",
                        "https://example.com/page",
                    ),
                },
                cx,
            );
            state.apply_text_event(
                0,
                TextEvent::PreviewUpdated {
                    channel_id: "other".into(),
                    message_id: 2,
                    preview: preview.clone(),
                },
                cx,
            );
            state.apply_text_event(
                0,
                TextEvent::PreviewUpdated {
                    channel_id: "general".into(),
                    message_id: 99,
                    preview: preview.clone(),
                },
                cx,
            );
            {
                let conversation = state.servers[0].chat.conversation.as_ref().unwrap();
                assert_eq!(conversation.messages.len(), 3);
                assert_eq!(
                    conversation
                        .messages
                        .get(&1)
                        .unwrap()
                        .message
                        .preview
                        .as_ref()
                        .unwrap()
                        .title,
                    "Updated title"
                );
                assert_eq!(conversation.messages.get(&2).unwrap().message.preview, None);
                assert!(!conversation.messages.contains_key(&99));
            }
            assert_eq!(state.servers[0].chat.scroll.offset(), scroll_before);
            assert!(state.expire_pending_all());
            assert!(
                !state.servers[0]
                    .chat
                    .conversation
                    .as_ref()
                    .unwrap()
                    .messages
                    .contains_key(&3)
            );
            state.apply_text_event(
                0,
                TextEvent::PreviewUpdated {
                    channel_id: "general".into(),
                    message_id: 3,
                    preview: expired_preview,
                },
                cx,
            );
            let conversation = state.servers[0].chat.conversation.as_ref().unwrap();
            assert!(!conversation.messages.contains_key(&3));
            assert_eq!(conversation.messages.len(), 2);
        });
    }

    #[gpui::test]
    fn direct_previews_come_from_history_and_list_metadata_without_opening_urls(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let (state, mut receiver) = state_with_server(cx, dir.path(), HashMap::new());
        let preview = link_preview("example.com", "Example title", "https://example.com/page");
        let mut last = message(
            9,
            "c-bob",
            "bob",
            "Bob",
            "https://example.com/page",
            1_700_000_000_009,
        );
        last.preview = Some(preview.clone());
        let direct = message(
            8,
            "c-bob",
            "bob",
            "Bob",
            "see https://example.com/page.",
            1_700_000_000_008,
        );
        let mut direct_with_preview = direct.clone();
        direct_with_preview.preview = Some(preview.clone());
        state.update(cx, |state, cx| {
            state.servers[0].channels = vec![text_channel("general", "General", false)];
            state.apply_text_event(
                0,
                TextEvent::DirectConversations {
                    conversations: vec![conversation(
                        "c-bob",
                        member("bob", "Bob"),
                        true,
                        Some(last.clone()),
                    )],
                },
                cx,
            );
            assert_eq!(
                state.servers[0].chat.direct.conversations[0]
                    .last_message
                    .as_ref()
                    .and_then(|message| message.preview.as_ref()),
                Some(&preview)
            );
            let rows = aggregate_direct_rows(&state.servers, &state.thumbnails, None);
            assert_eq!(rows[0].preview, "example.com · Example title");
            state.select_dm(0, "c-bob".into(), cx);
            state.apply_text_event(
                0,
                TextEvent::DirectHistory {
                    conversation_id: "c-bob".into(),
                    before: None,
                    messages: vec![direct_with_preview.clone(), last.clone()],
                    has_more: false,
                },
                cx,
            );
            let open = state.servers[0].chat.direct.open.as_ref().unwrap();
            assert_eq!(open.messages.len(), 2);
            assert_eq!(
                open.messages.get(&8).unwrap().message.preview.as_ref(),
                Some(&preview)
            );
            assert_eq!(
                direct_list_preview(Some(&direct)),
                "see https://example.com/page."
            );
            state.select_channel("general".into(), cx);
            let palette = state.palette();
            let emotes: Vec<Emote> = Vec::new();
            let images: HashMap<String, Arc<Image>> = HashMap::new();
            let _body = message_body_element(
                palette,
                "direct-body".into(),
                direct.body.clone(),
                &emotes,
                &images,
            );
            let card = preview_card_data(&preview).unwrap();
            let _card = preview_card_element(palette, "direct-card".into(), card);
        });
        assert_eq!(cx.opened_url(), None);
        while let Ok(command) = receiver.try_recv() {
            assert!(
                matches!(command, Command::Text(..)),
                "opening a channel or DM issued a non-text command"
            );
        }
    }

    struct LinkPreviewView;

    impl gpui::Render for LinkPreviewView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let palette = Palette::DEFAULT;
            let card = preview_card_data(&link_preview(
                "card.example",
                "Card title",
                "https://card.example/page",
            ))
            .expect("valid preview card");
            div()
                .flex()
                .flex_col()
                .gap_4()
                .size_full()
                .child(message_body_element(
                    palette,
                    "rendered-body-link".into(),
                    "https://body.example/path".into(),
                    &[],
                    &HashMap::new(),
                ))
                .child(preview_card_element(
                    palette,
                    "rendered-preview-card".into(),
                    card,
                ))
        }
    }

    #[gpui::test]
    fn rendered_link_and_preview_card_open_only_on_click(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = cx.add_window_view(|_window, _cx| LinkPreviewView);
        cx.run_until_parked();
        assert_eq!(cx.opened_url(), None);

        let body_point = gpui::point(px(12.0), px(10.0));
        cx.simulate_mouse_move(body_point, None, gpui::Modifiers::none());
        cx.simulate_click(body_point, gpui::Modifiers::none());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://body.example/path")
        );

        let card_point = gpui::point(px(12.0), px(70.0));
        cx.simulate_mouse_move(card_point, None, gpui::Modifiers::none());
        cx.simulate_click(card_point, gpui::Modifiers::none());
        assert_eq!(
            cx.opened_url().as_deref(),
            Some("https://card.example/page")
        );
    }

    #[gpui::test]
    fn online_presence_updates_and_clears_on_disconnect(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (state, _commands) = state_with_server(cx, dir.path(), HashMap::new());
        state.update(cx, |state, cx| {
            state.apply_text_event(
                0,
                TextEvent::OnlinePresence {
                    members: vec!["bob".into(), "carol".into()],
                },
                cx,
            );
            let online = state.servers[0].chat.online_members.as_ref().unwrap();
            assert!(online.contains("bob"));
            assert!(online.contains("carol"));
            assert!(!online.contains("me"));

            state.apply_text_update(0, text::Update::Disconnected("Offline".into()), cx);
            assert!(state.servers[0].chat.online_members.is_none());

            state.apply_text_event(
                0,
                TextEvent::OnlinePresence {
                    members: vec!["me".into()],
                },
                cx,
            );
            let online = state.servers[0].chat.online_members.as_ref().unwrap();
            assert!(online.contains("me"));
            assert!(!online.contains("bob"));

            state.apply_text_update(
                0,
                text::Update::Connected {
                    epoch: 9,
                    channels: Vec::new(),
                },
                cx,
            );
            assert!(state.servers[0].chat.online_members.is_none());
        });
    }

    #[gpui::test]
    fn explicit_link_open_rejects_unsafe_schemes_and_opens_shared_destination(
        cx: &mut gpui::TestAppContext,
    ) {
        assert_eq!(cx.opened_url(), None);
        cx.update(|cx| {
            open_external_url(cx, "javascript:alert(1)");
            open_external_url(cx, "data:text/html,hello");
            open_external_url(cx, "ftp://example.com");
            open_external_url(cx, "https://");
            open_external_url(cx, "https://example.com/a b");
        });
        assert_eq!(cx.opened_url(), None);
        let expected = "https://example.com/path";
        let spans = link_spans("click https://example.com/path.");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].url, expected);
        let card = preview_card_data(&link_preview("example.com", "Example", expected)).unwrap();
        assert_eq!(card.url, expected);
        cx.update(|cx| open_external_url(cx, &spans[0].url));
        assert_eq!(cx.opened_url().as_deref(), Some(expected));
        cx.update(|cx| open_external_url(cx, &card.url));
        assert_eq!(cx.opened_url().as_deref(), Some(expected));
    }
}
