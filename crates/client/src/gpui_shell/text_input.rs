use std::{cell::RefCell, rc::Rc};

use gpui::prelude::*;
use gpui::{
    App, Bounds, ClipboardEntry, ClipboardItem, Context, EventEmitter, ExternalPaths, FocusHandle,
    Focusable, HighlightStyle, Image, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Point,
    ScrollHandle, StyledText, Window, canvas, div, point, px, quad, size,
};

use super::{Palette, Rgb, col};

pub(super) struct Submit;

impl EventEmitter<Submit> for TextInput {}

pub(super) struct EditLast;

impl EventEmitter<EditLast> for TextInput {}

pub(super) struct Dismiss;

impl EventEmitter<Dismiss> for TextInput {}

pub(super) struct PasteImage(pub(super) Image);

impl EventEmitter<PasteImage> for TextInput {}

pub(super) struct Edited;

impl EventEmitter<Edited> for TextInput {}

pub(super) struct PasteFiles(pub(super) ExternalPaths);

impl EventEmitter<PasteFiles> for TextInput {}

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
pub(super) struct TextInput {
    focus: FocusHandle,
    pub(super) content: String,
    pub(super) cursor: usize,
    pub(super) anchor: Option<usize>,
    pub(super) placeholder: String,
    pub(super) masked: bool,
    surface: Rgb,
    text_rgb: Rgb,
    muted: Rgb,
    accent: Rgb,
    selection: Rgb,
    outline: Rgb,
    hover: Rgb,
    hover_outline: Rgb,
    undo_stack: Vec<(String, usize)>,
    hscroll: ScrollHandle,
    pub(super) vscroll: ScrollHandle,
    metrics: Rc<RefCell<MultilineMetrics>>,
    multiline: bool,
    framed: bool,
    accepts_file_paste: bool,
    element_id: &'static str,
    label: Option<&'static str>,
}

impl TextInput {
    pub(super) fn new(cx: &mut App) -> Self {
        let default = Palette::DEFAULT;
        Self {
            focus: cx.focus_handle().tab_stop(true),
            content: String::new(),
            cursor: 0,
            anchor: None,
            placeholder: String::new(),
            masked: false,
            surface: default.input_bg(),
            text_rgb: default.text,
            muted: default.muted(),
            accent: default.accent_text(),
            selection: default.selection_fill(),
            outline: default.hairline(),
            hover: default.hover(),
            hover_outline: default.outline(),
            undo_stack: Vec::new(),
            hscroll: ScrollHandle::new(),
            vscroll: ScrollHandle::new(),
            metrics: Rc::new(RefCell::new(MultilineMetrics::default())),
            multiline: false,
            framed: true,
            accepts_file_paste: false,
            element_id: "composer-input",
            label: None,
        }
    }

    pub(super) fn set_frameless(&mut self) {
        self.framed = false;
    }

    pub(super) fn set_multiline(&mut self) {
        self.multiline = true;
    }

    pub(super) fn set_accepts_file_paste(&mut self) {
        self.accepts_file_paste = true;
    }

    pub(super) fn set_element_id(&mut self, id: &'static str) {
        self.element_id = id;
    }

    pub(super) fn set_label(&mut self, label: &'static str) {
        self.label = Some(label);
    }

    pub(super) fn is_focused(&self, window: &Window) -> bool {
        self.focus.is_focused(window)
    }

    pub(super) fn apply_palette(&mut self, palette: Palette) {
        self.surface = palette.input_bg();
        self.text_rgb = palette.text;
        self.muted = palette.muted();
        self.accent = palette.accent_text();
        self.selection = palette.selection_fill();
        self.outline = palette.hairline();
        self.hover = palette.hover();
        self.hover_outline = palette.outline();
    }

    pub(super) fn value(&self) -> &str {
        &self.content
    }

    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        self.undo_stack.clear();
        self.content.clear();
        self.cursor = 0;
        self.anchor = None;
        self.vscroll.set_offset(point(Pixels::ZERO, Pixels::ZERO));
        cx.notify();
    }

    pub(super) fn set_content(
        &mut self,
        content: String,
        placeholder: String,
        cx: &mut Context<Self>,
    ) {
        self.undo_stack.clear();
        self.content = content;
        self.cursor = self.content.len();
        self.anchor = None;
        self.placeholder = placeholder;
        self.vscroll.set_offset(point(Pixels::ZERO, Pixels::ZERO));
        self.keep_caret_visible(None);
        cx.notify();
    }

    pub(super) fn insert_text(&mut self, text: &str, cx: &mut Context<Self>) {
        self.replace_selection(text);
        self.keep_caret_visible(None);
        cx.notify();
    }

    pub(super) fn replace_range(
        &mut self,
        start: usize,
        end: usize,
        text: &str,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn selected_range(&self) -> (usize, usize) {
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

    fn previous_word_boundary(&self, offset: usize) -> usize {
        let offset = offset.min(self.content.len());
        let mut chars = self.content[..offset].char_indices().rev().peekable();
        while let Some(&(_, character)) = chars.peek() {
            if is_word_char(character) {
                break;
            }
            chars.next();
        }
        while let Some(&(_, character)) = chars.peek() {
            if !is_word_char(character) {
                break;
            }
            chars.next();
        }
        chars
            .peek()
            .map(|&(index, character)| index + character.len_utf8())
            .unwrap_or(0)
    }

    fn next_word_boundary(&self, offset: usize) -> usize {
        let offset = offset.min(self.content.len());
        let mut chars = self.content[offset..].char_indices().peekable();
        while let Some(&(_, character)) = chars.peek() {
            if !is_word_char(character) {
                break;
            }
            chars.next();
        }
        while let Some(&(_, character)) = chars.peek() {
            if is_word_char(character) {
                break;
            }
            chars.next();
        }
        chars
            .peek()
            .map(|&(index, _)| offset + index)
            .unwrap_or(self.content.len())
    }

    fn next_delete_word_boundary(&self, offset: usize) -> usize {
        let offset = offset.min(self.content.len());
        let mut chars = self.content[offset..].char_indices().peekable();
        let starts_on_word = chars
            .peek()
            .is_some_and(|(_, character)| is_word_char(*character));
        if starts_on_word {
            while let Some(&(_, character)) = chars.peek() {
                if !is_word_char(character) {
                    break;
                }
                chars.next();
            }
        } else {
            while let Some(&(_, character)) = chars.peek() {
                if is_word_char(character) {
                    break;
                }
                chars.next();
            }
            while let Some(&(_, character)) = chars.peek() {
                if !is_word_char(character) {
                    break;
                }
                chars.next();
            }
        }
        chars
            .peek()
            .map(|&(index, _)| offset + index)
            .unwrap_or(self.content.len())
    }

    fn line_bounds(&self, offset: usize) -> (usize, usize) {
        let offset = offset.min(self.content.len());
        let start = self.content[..offset]
            .rfind('\n')
            .map(|index| index + 1)
            .unwrap_or(0);
        let end = self.content[offset..]
            .find('\n')
            .map(|index| offset + index)
            .unwrap_or(self.content.len());
        (start, end)
    }

    fn delete_range(&mut self, start: usize, end: usize) {
        if start >= end
            || !self.content.is_char_boundary(start)
            || !self.content.is_char_boundary(end)
        {
            return;
        }
        self.snapshot();
        self.content.replace_range(start..end, "");
        self.cursor = start;
        self.anchor = None;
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

    pub(super) fn handle_key(
        &mut self,
        event: &KeyDownEvent,
        window: Option<&Window>,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        let key = keystroke.key.as_str();
        let control = keystroke.modifiers.control;
        let platform = keystroke.modifiers.platform;
        let alt = keystroke.modifiers.alt;
        let command = control || platform;
        let shift = keystroke.modifiers.shift;
        let word_modifier = alt || (control && !platform);
        if alt && !command && matches!(key, "up" | "down") {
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
                if start != end {
                    self.replace_selection("");
                } else if word_modifier {
                    let target = self.previous_word_boundary(self.cursor);
                    self.delete_range(target, self.cursor);
                } else if platform {
                    let (line_start, _) = self.line_bounds(self.cursor);
                    self.delete_range(line_start, self.cursor);
                } else {
                    let prev = self.previous_boundary(self.cursor);
                    self.delete_range(prev, self.cursor);
                }
            }
            "delete" => {
                let (start, end) = self.selected_range();
                if start != end {
                    self.replace_selection("");
                } else if word_modifier {
                    let target = self.next_delete_word_boundary(self.cursor);
                    self.delete_range(self.cursor, target);
                } else if platform {
                    let (_, line_end) = self.line_bounds(self.cursor);
                    self.delete_range(self.cursor, line_end);
                } else {
                    let next = self.next_boundary(self.cursor);
                    self.delete_range(self.cursor, next);
                }
            }
            "left" if word_modifier => {
                let (start, end) = self.selected_range();
                let target = if start != end && !shift {
                    start
                } else {
                    self.previous_word_boundary(self.cursor)
                };
                self.move_cursor(target, shift);
            }
            "right" if word_modifier => {
                let (start, end) = self.selected_range();
                let target = if start != end && !shift {
                    end
                } else {
                    self.next_word_boundary(self.cursor)
                };
                self.move_cursor(target, shift);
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
            "e" if control && !platform => {
                let (_, line_end) = self.line_bounds(self.cursor);
                self.move_cursor(line_end, shift);
            }
            "k" if control && !platform => {
                let (_, line_end) = self.line_bounds(self.cursor);
                self.delete_range(self.cursor, line_end);
            }
            "w" if control && !platform => {
                let target = self.previous_word_boundary(self.cursor);
                self.delete_range(target, self.cursor);
            }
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

fn is_word_char(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

impl Focusable for TextInput {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let element_id = self.element_id;
        let mut input = div()
            .id(element_id)
            .debug_selector(move || element_id.into())
            .track_focus(&self.focus)
            .role(if self.masked {
                gpui::Role::PasswordInput
            } else if self.multiline {
                gpui::Role::MultilineTextInput
            } else {
                gpui::Role::TextInput
            })
            .when_some(self.label, |input, label| input.aria_label(label))
            .aria_placeholder(self.placeholder.clone())
            .cursor_text()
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
            .text_size(px(if self.framed && !self.multiline {
                14.0
            } else {
                15.0
            }));
        if self.framed {
            let hover = self.hover;
            let hover_outline = self.hover_outline;
            input = input
                .rounded(px(7.0))
                .border_1()
                .border_color(col(if focused { self.accent } else { self.outline }))
                .bg(col(self.surface))
                .when(!focused, |this| {
                    this.hover(move |style| style.bg(col(hover)).border_color(col(hover_outline)))
                })
                .px_3()
                .when(self.multiline, |this| this.py_2());
        }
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
            input
                .flex()
                .flex_col()
                .min_w_0()
                .line_height(line_height)
                .child(viewport_wrap)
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
            input
                .h(px(if self.framed { 34.0 } else { 20.0 }))
                .child(div().flex().flex_row().items_center().children(segments))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key_event_with(
        key: &str,
        key_char: Option<&str>,
        modifiers: gpui::Modifiers,
    ) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: gpui::Keystroke {
                modifiers,
                key: key.into(),
                key_char: key_char.map(Into::into),
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    fn key_event(key: &str, key_char: Option<&str>, control: bool, shift: bool) -> KeyDownEvent {
        key_event_with(
            key,
            key_char,
            gpui::Modifiers {
                control,
                shift,
                ..Default::default()
            },
        )
    }

    fn modifiers(control: bool, alt: bool, platform: bool, shift: bool) -> gpui::Modifiers {
        gpui::Modifiers {
            control,
            alt,
            platform,
            shift,
            ..Default::default()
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

    #[gpui::test]
    fn word_navigation_selection_and_utf8_boundaries(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInput::new(cx));
        input.update(cx, |input, cx| {
            input.set_content("hello world again".into(), String::new(), cx);
            input.handle_key(
                &key_event_with("left", None, modifiers(false, true, false, false)),
                None,
                cx,
            );
            assert_eq!(input.cursor, 12);
            input.handle_key(
                &key_event_with("left", None, modifiers(true, false, false, false)),
                None,
                cx,
            );
            assert_eq!(input.cursor, 6);
            input.handle_key(
                &key_event_with("left", None, modifiers(false, true, false, true)),
                None,
                cx,
            );
            assert_eq!(input.cursor, 0);
            assert_eq!(input.selected_range(), (0, 6));
            input.handle_key(
                &key_event_with("right", None, modifiers(true, false, false, true)),
                None,
                cx,
            );
            assert_eq!(input.cursor, 6);
            assert_eq!(input.selected_range(), (6, 6));

            input.set_content("héllo wörld".into(), String::new(), cx);
            input.handle_key(
                &key_event_with("left", None, modifiers(false, true, false, false)),
                None,
                cx,
            );
            assert_eq!(input.cursor, "héllo ".len());
            input.handle_key(
                &key_event_with("right", None, modifiers(false, true, false, false)),
                None,
                cx,
            );
            assert_eq!(input.cursor, input.content.len());
        });
    }

    #[gpui::test]
    fn word_line_deletion_and_selection_shortcuts(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInput::new(cx));
        input.update(cx, |input, cx| {
            input.set_content("hello world".into(), String::new(), cx);
            input.handle_key(
                &key_event_with("backspace", None, modifiers(false, true, false, false)),
                None,
                cx,
            );
            assert_eq!(input.content, "hello ");
            input.handle_key(
                &key_event_with("backspace", None, modifiers(true, false, false, false)),
                None,
                cx,
            );
            assert_eq!(input.content, "");
            input.handle_key(&key_event("z", None, true, false), None, cx);
            assert_eq!(input.content, "hello ");

            input.set_content("hello world".into(), String::new(), cx);
            input.cursor = 5;
            input.handle_key(
                &key_event_with("delete", None, modifiers(true, false, false, false)),
                None,
                cx,
            );
            assert_eq!(input.content, "hello");

            input.set_content("one\ntwo three".into(), String::new(), cx);
            input.handle_key(
                &key_event_with("backspace", None, modifiers(false, false, true, false)),
                None,
                cx,
            );
            assert_eq!(input.content, "one\n");
            input.set_content("abc\ndef".into(), String::new(), cx);
            input.cursor = 2;
            input.handle_key(
                &key_event_with("delete", None, modifiers(false, false, true, false)),
                None,
                cx,
            );
            assert_eq!(input.content, "ab\ndef");

            input.set_content("abc def\nghi".into(), String::new(), cx);
            input.cursor = 2;
            input.handle_key(
                &key_event_with("k", None, modifiers(true, false, false, false)),
                None,
                cx,
            );
            assert_eq!(input.content, "ab\nghi");
            input.set_content("hello world".into(), String::new(), cx);
            input.handle_key(
                &key_event_with("w", None, modifiers(true, false, false, false)),
                None,
                cx,
            );
            assert_eq!(input.content, "hello ");

            input.set_multiline();
            input.set_content("abc\ndef".into(), String::new(), cx);
            input.cursor = 1;
            input.handle_key(
                &key_event_with("end", None, modifiers(false, false, false, true)),
                None,
                cx,
            );
            assert_eq!(input.selected_range(), (1, 3));
            input.handle_key(&key_event("home", None, false, false), None, cx);
            assert_eq!(input.cursor, 0);
        });
    }

    #[gpui::test]
    fn multiline_vertical_selection_and_ctrl_e(cx: &mut gpui::TestAppContext) {
        let input = cx.new(|cx| TextInput::new(cx));
        input.update(cx, |input, cx| {
            input.set_multiline();
            input.set_content("one\ntwo".into(), String::new(), cx);
            input.cursor = 1;
            input.anchor = None;
            input.handle_key(
                &key_event_with("down", None, modifiers(false, false, false, true)),
                None,
                cx,
            );
            assert_eq!(input.cursor, 5);
            assert_eq!(input.selected_range(), (1, 5));
            input.handle_key(
                &key_event_with("e", None, modifiers(true, false, false, false)),
                None,
                cx,
            );
            assert_eq!(input.cursor, input.content.len());
        });
    }
}
