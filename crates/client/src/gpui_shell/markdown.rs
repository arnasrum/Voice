use super::emotes::{EmotePiece, split_emote_pieces};
use super::*;
use gpui::{
    DispatchPhase, Element, ElementId, HighlightStyle, HitboxBehavior, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, SharedString, StyledText, TextLayout,
};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::{cell::RefCell, ops::Range, rc::Rc};

#[derive(Clone, Default)]
pub(super) struct MessageTextSelection {
    owner: Option<String>,
    anchor: usize,
    cursor: usize,
    dragging: bool,
    text: String,
    selected_text: Option<String>,
}

impl MessageTextSelection {
    pub(super) fn selected_text(&self) -> Option<&str> {
        self.selected_text.as_deref()
    }

    pub(super) fn clear(&mut self) {
        self.owner = None;
        self.anchor = 0;
        self.cursor = 0;
        self.dragging = false;
        self.text.clear();
        self.selected_text = None;
    }

    fn range_for(&self, owner: &str) -> Option<Range<usize>> {
        if self.owner.as_deref() != Some(owner) || self.anchor == self.cursor {
            return None;
        }
        let start = self.anchor.min(self.cursor).min(self.text.len());
        let end = self.anchor.max(self.cursor).min(self.text.len());
        (start < end).then_some(start..end)
    }

    fn refresh_selected(&mut self) {
        let Some(range) = self.range_for(self.owner.as_deref().unwrap_or_default()) else {
            self.selected_text = None;
            return;
        };
        self.selected_text = self.text.get(range).map(str::to_owned);
    }
}

#[derive(Clone)]
pub(super) struct MessageTextContext {
    pub(super) focus: FocusHandle,
    pub(super) state: Rc<RefCell<MessageTextSelection>>,
}

impl MessageTextContext {
    pub(super) fn new(focus: FocusHandle) -> Self {
        Self {
            focus,
            state: Rc::new(RefCell::new(MessageTextSelection::default())),
        }
    }

    pub(super) fn selected_text(&self) -> Option<String> {
        self.state.borrow().selected_text().map(str::to_owned)
    }

    pub(super) fn clear(&self) {
        self.state.borrow_mut().clear();
    }

    #[cfg(test)]
    pub(super) fn select_for_test(&self, text: &str, start: usize, end: usize) {
        let mut state = self.state.borrow_mut();
        state.owner = Some("test".to_owned());
        state.text = text.to_owned();
        state.anchor = start;
        state.cursor = end;
        state.refresh_selected();
    }
}

fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn word_range_in(text: &str, index: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let mut index = floor_char_boundary(text, index);
    if index == text.len() {
        let previous = text[..index].chars().next_back().unwrap();
        index -= previous.len_utf8();
    }
    let next_char = text[index..].chars().next().unwrap_or('\0');
    let previous_char = text[..index].chars().next_back();
    let (mut index, character) = if let Some(previous) = previous_char
        && (previous.is_alphanumeric() || previous == '_')
        && !(next_char.is_alphanumeric() || next_char == '_')
    {
        (index - previous.len_utf8(), previous)
    } else {
        (index, next_char)
    };
    let is_word = |character: char| character.is_alphanumeric() || character == '_';
    if !is_word(character) {
        return (index, (index + character.len_utf8()).min(text.len()));
    }
    let mut start = index;
    while let Some(previous) = text[..start].chars().next_back() {
        if !is_word(previous) {
            break;
        }
        start -= previous.len_utf8();
    }
    index += character.len_utf8();
    while let Some(next) = text[index..].chars().next() {
        if !is_word(next) {
            break;
        }
        index += next.len_utf8();
    }
    (start, index)
}

fn line_range_in(text: &str, index: usize) -> (usize, usize) {
    let index = floor_char_boundary(text, index);
    let start = text[..index]
        .rfind('\n')
        .map(|position| position + 1)
        .unwrap_or(0);
    let end = text[index..]
        .find('\n')
        .map(|position| index + position)
        .unwrap_or(text.len());
    (start, end)
}

fn selection_rects(layout: &TextLayout, range: Range<usize>) -> Vec<Bounds<Pixels>> {
    let mut rects = Vec::new();
    if range.start >= range.end {
        return rects;
    }
    let bounds = layout.bounds();
    let line_height = layout.line_height();
    let mut hard_start = 0usize;
    let mut line_top = bounds.top();
    for line in layout.line_layouts().iter() {
        let mut starts = vec![0usize];
        for boundary in line.wrap_boundaries() {
            if let Some(glyph) = line
                .runs()
                .get(boundary.run_ix)
                .and_then(|run| run.glyphs.get(boundary.glyph_ix))
            {
                let within = glyph.index.min(line.len());
                if within > *starts.last().unwrap_or(&0) {
                    starts.push(within);
                }
            }
        }
        for (visual_index, start) in starts.iter().enumerate() {
            let end = starts.get(visual_index + 1).copied().unwrap_or(line.len());
            let global_start = hard_start + start;
            let global_end = hard_start + end;
            let clip_start = range.start.max(global_start);
            let clip_end = range.end.min(global_end);
            if clip_start < clip_end {
                let local_start = clip_start - hard_start;
                let local_end = clip_end - hard_start;
                let start_x = line
                    .position_for_index(local_start, line_height)
                    .map_or(px(0.0), |position| position.x);
                let end_x = line
                    .position_for_index(local_end, line_height)
                    .map_or(px(0.0), |position| position.x);
                let (left, right) = if start_x <= end_x {
                    (start_x, end_x)
                } else {
                    (end_x, start_x)
                };
                rects.push(Bounds {
                    origin: point(
                        bounds.left() + left,
                        line_top + line_height * visual_index as f32 + px(1.0),
                    ),
                    size: size((right - left).max(px(1.0)), line_height - px(2.0)),
                });
            }
        }
        hard_start += line.len() + 1;
        line_top += line_height * (line.wrap_boundaries().len() + 1);
    }
    rects
}

impl SelectableTextElement {
    fn register_mouse_handlers(
        &self,
        layout: TextLayout,
        hitbox: gpui::Hitbox,
        window: &mut Window,
        _cx: &mut App,
    ) {
        let view = window.current_view();
        let text = self.text.to_string();
        let owner = self.owner.clone();
        let state = self.context.state.clone();
        let focus = self.context.focus.clone();
        let links = self.links.clone();

        let down_layout = layout.clone();
        let down_hitbox = hitbox.clone();
        let down_text = text.clone();
        let down_owner = owner.clone();
        let down_state = state.clone();
        let down_focus = focus.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !down_hitbox.is_hovered(window)
            {
                return;
            }
            let index = floor_char_boundary(
                &down_text,
                down_layout
                    .index_for_position(event.position)
                    .unwrap_or_else(|index| index),
            );
            window.focus(&down_focus, cx);
            let mut selection = down_state.borrow_mut();
            if event.modifiers.shift && selection.owner.as_deref() == Some(down_owner.as_str()) {
                selection.cursor = index;
            } else if event.click_count >= 3 {
                let (start, end) = line_range_in(&down_text, index);
                selection.owner = Some(down_owner.clone());
                selection.text = down_text.clone();
                selection.anchor = start;
                selection.cursor = end;
                selection.dragging = true;
            } else if event.click_count == 2 {
                let (start, end) = word_range_in(&down_text, index);
                selection.owner = Some(down_owner.clone());
                selection.text = down_text.clone();
                selection.anchor = start;
                selection.cursor = end;
                selection.dragging = true;
            } else {
                selection.owner = Some(down_owner.clone());
                selection.text = down_text.clone();
                selection.anchor = index;
                selection.cursor = index;
                selection.dragging = true;
            }
            selection.refresh_selected();
            drop(selection);
            cx.stop_propagation();
            cx.notify(view);
            window.refresh();
        });

        let move_layout = layout.clone();
        let move_hitbox = hitbox.clone();
        let move_owner = owner.clone();
        let move_state = state.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.pressed_button != Some(MouseButton::Left)
                || !move_hitbox.is_hovered(window)
            {
                return;
            }
            let mut selection = move_state.borrow_mut();
            if !selection.dragging || selection.owner.as_deref() != Some(move_owner.as_str()) {
                return;
            }
            let index = floor_char_boundary(
                &selection.text,
                move_layout
                    .index_for_position(event.position)
                    .unwrap_or_else(|index| index),
            );
            if selection.cursor != index {
                selection.cursor = index;
                selection.refresh_selected();
                drop(selection);
                window.refresh();
                cx.notify(view);
            }
        });

        let up_layout = layout;
        let up_hitbox = hitbox;
        let up_owner = owner;
        let up_state = state;
        window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !up_hitbox.is_hovered(window)
            {
                return;
            }
            let clicked = {
                let mut selection = up_state.borrow_mut();
                let was_click = selection.owner.as_deref() == Some(up_owner.as_str())
                    && selection.anchor == selection.cursor;
                selection.dragging = false;
                if was_click {
                    up_layout.index_for_position(event.position).ok()
                } else {
                    None
                }
            };
            if let Some(index) = clicked {
                for (range, url) in &links {
                    if range.contains(&index) {
                        open_external_url(cx, url);
                        break;
                    }
                }
            }
            cx.notify(view);
            window.refresh();
        });
    }
}

struct SelectableTextElement {
    id: ElementId,
    owner: String,
    text: SharedString,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    links: Vec<(Range<usize>, String)>,
    context: MessageTextContext,
    selection_color: Rgb,
}

impl Element for SelectableTextElement {
    type RequestLayoutState = StyledText;
    type PrepaintState = (TextLayout, gpui::Hitbox);

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn a11y_role(&self) -> Option<gpui::accesskit::Role> {
        Some(gpui::accesskit::Role::Label)
    }

    fn write_a11y_info(&self, node: &mut gpui::accesskit::Node) {
        node.set_value(self.text.to_string());
    }

    fn request_layout(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, Self::RequestLayoutState) {
        let mut styled =
            StyledText::new(self.text.clone()).with_highlights(self.highlights.clone());
        let (layout_id, ()) =
            <StyledText as Element>::request_layout(&mut styled, None, inspector_id, window, cx);
        (layout_id, styled)
    }

    fn prepaint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        styled: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        <StyledText as Element>::prepaint(styled, None, inspector_id, bounds, &mut (), window, cx);
        let layout = styled.layout().clone();
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        (layout, hitbox)
    }

    fn paint(
        &mut self,
        _id: Option<&gpui::GlobalElementId>,
        inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        styled: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let (layout, _hitbox) = prepaint;
        self.register_mouse_handlers(layout.clone(), _hitbox.clone(), window, cx);
        let range = {
            let selection = self.context.state.borrow();
            selection.range_for(&self.owner)
        };
        if let Some(range) = range {
            for rect in selection_rects(layout, range) {
                window.paint_quad(gpui::quad(
                    rect,
                    px(0.0),
                    col(self.selection_color),
                    px(0.0),
                    gpui::transparent_black(),
                    Default::default(),
                ));
            }
        }
        <StyledText as Element>::paint(
            styled,
            None,
            inspector_id,
            bounds,
            &mut (),
            &mut (),
            window,
            cx,
        );
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlockKind {
    Paragraph,
    Heading(u8),
    Code,
    ListItem,
    Rule,
}

#[derive(Clone)]
struct InlineSpan {
    text: String,
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: Option<String>,
    autolink: bool,
}

struct Block {
    kind: BlockKind,
    spans: Vec<InlineSpan>,
    prefix: Option<String>,
    indent: usize,
    quote_depth: usize,
}

struct ListState {
    ordered: bool,
    next: u64,
}

struct Builder {
    blocks: Vec<Block>,
    current: Option<Block>,
    strong: usize,
    emphasis: usize,
    strike: usize,
    links: Vec<Option<String>>,
    code_block: Option<String>,
    lists: Vec<ListState>,
    quote_depth: usize,
    pending_item_prefix: Option<(String, usize)>,
}

impl Builder {
    fn new() -> Self {
        Self {
            blocks: Vec::new(),
            current: None,
            strong: 0,
            emphasis: 0,
            strike: 0,
            links: Vec::new(),
            code_block: None,
            lists: Vec::new(),
            quote_depth: 0,
            pending_item_prefix: None,
        }
    }

    fn start_block(&mut self, kind: BlockKind) {
        if matches!(
            (kind, self.current.as_ref().map(|block| block.kind)),
            (BlockKind::Paragraph, Some(BlockKind::ListItem))
        ) && self
            .current
            .as_ref()
            .is_some_and(|block| block.spans.is_empty())
        {
            return;
        }
        self.flush_current();
        let default_indent = match kind {
            BlockKind::Paragraph => self.lists.len(),
            BlockKind::ListItem => self.lists.len().saturating_sub(1),
            _ => 0,
        };
        let (prefix, indent) = self
            .pending_item_prefix
            .take()
            .unwrap_or_else(|| (String::new(), default_indent));
        self.current = Some(Block {
            kind,
            spans: Vec::new(),
            prefix: (!prefix.is_empty()).then_some(prefix),
            indent,
            quote_depth: self.quote_depth,
        });
    }

    fn flush_current(&mut self) {
        let Some(mut block) = self.current.take() else {
            return;
        };
        if let BlockKind::Code = block.kind {
            if let Some(mut code) = self.code_block.take() {
                if code.ends_with('\n') {
                    code.pop();
                }
                block.spans.push(InlineSpan {
                    text: code,
                    bold: false,
                    italic: false,
                    strike: false,
                    code: true,
                    link: None,
                    autolink: false,
                });
            }
        }
        if block.spans.iter().all(|span| span.text.is_empty()) {
            if block.kind == BlockKind::ListItem
                && let Some(prefix) = block.prefix
            {
                self.pending_item_prefix = Some((prefix, block.indent));
            }
            return;
        }
        self.blocks.push(block);
    }

    fn ensure_block(&mut self) {
        if self.current.is_none() {
            self.start_block(BlockKind::Paragraph);
        }
    }

    fn push_span(&mut self, span: InlineSpan) {
        if span.text.is_empty() {
            return;
        }
        self.ensure_block();
        if let Some(block) = self.current.as_mut() {
            if let Some(previous) = block.spans.last_mut()
                && previous.link == span.link
                && previous.bold == span.bold
                && previous.italic == span.italic
                && previous.strike == span.strike
                && previous.code == span.code
                && previous.autolink == span.autolink
            {
                previous.text.push_str(&span.text);
                return;
            }
            block.spans.push(span);
        }
    }

    fn style(&self, code: bool, link: Option<String>, autolink: bool) -> InlineSpan {
        InlineSpan {
            text: String::new(),
            bold: self.strong > 0,
            italic: self.emphasis > 0,
            strike: self.strike > 0,
            code,
            link,
            autolink,
        }
    }

    fn push_text(&mut self, text: &str) {
        if self.code_block.is_some() {
            if let Some(code) = self.code_block.as_mut() {
                code.push_str(text);
            }
            return;
        }
        if text.is_empty() {
            return;
        }
        let (link, autolink) = if self.links.is_empty() {
            (None, true)
        } else {
            (self.links.last().cloned().flatten(), false)
        };
        let mut span = self.style(false, link, autolink);
        span.text.push_str(text);
        self.push_span(span);
    }

    fn push_raw(&mut self, text: &str) {
        if self.code_block.is_some() {
            if let Some(code) = self.code_block.as_mut() {
                code.push_str(text);
            }
            return;
        }
        let mut span = self.style(false, None, false);
        span.text.push_str(text);
        self.push_span(span);
    }

    fn finish(mut self) -> Vec<Block> {
        self.flush_current();
        self.blocks
    }
}

fn parse_markdown(body: &str) -> Vec<Block> {
    let options = Options::ENABLE_STRIKETHROUGH;
    let mut builder = Builder::new();
    for event in Parser::new_ext(body, options) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => builder.start_block(BlockKind::Paragraph),
                Tag::Heading { level, .. } => builder.start_block(BlockKind::Heading(level as u8)),
                Tag::BlockQuote(_) => {
                    builder.flush_current();
                    builder.quote_depth += 1;
                }
                Tag::CodeBlock(CodeBlockKind::Fenced(_) | CodeBlockKind::Indented) => {
                    builder.flush_current();
                    builder.code_block = Some(String::new());
                    builder.start_block(BlockKind::Code);
                }
                Tag::List(start) => {
                    builder.flush_current();
                    builder.lists.push(ListState {
                        ordered: start.is_some(),
                        next: start.unwrap_or(1),
                    });
                }
                Tag::Item => {
                    builder.flush_current();
                    builder.pending_item_prefix = None;
                    let (prefix, indent) = if let Some(list) = builder.lists.last_mut() {
                        let prefix = if list.ordered {
                            let prefix = format!("{}. ", list.next);
                            list.next += 1;
                            prefix
                        } else {
                            "• ".to_owned()
                        };
                        (prefix, builder.lists.len().saturating_sub(1))
                    } else {
                        ("• ".to_owned(), 0)
                    };
                    builder.current = Some(Block {
                        kind: BlockKind::ListItem,
                        spans: Vec::new(),
                        prefix: Some(prefix),
                        indent,
                        quote_depth: builder.quote_depth,
                    });
                }
                Tag::HtmlBlock => builder.start_block(BlockKind::Paragraph),
                Tag::Strong => builder.strong += 1,
                Tag::Emphasis => builder.emphasis += 1,
                Tag::Strikethrough => builder.strike += 1,
                Tag::Link { dest_url, .. } => {
                    builder
                        .links
                        .push(safe_http_url(&dest_url).map(|(url, _host)| url));
                }
                Tag::Image { .. } => {
                    builder.push_raw("[image: ");
                }
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item => {
                    builder.flush_current();
                }
                TagEnd::BlockQuote(_) => {
                    builder.flush_current();
                    builder.quote_depth = builder.quote_depth.saturating_sub(1);
                }
                TagEnd::CodeBlock => {
                    if builder.code_block.is_some() {
                        builder.flush_current();
                    }
                }
                TagEnd::List(_) => {
                    builder.flush_current();
                    builder.lists.pop();
                }
                TagEnd::HtmlBlock => builder.flush_current(),
                TagEnd::Strong => builder.strong = builder.strong.saturating_sub(1),
                TagEnd::Emphasis => builder.emphasis = builder.emphasis.saturating_sub(1),
                TagEnd::Strikethrough => builder.strike = builder.strike.saturating_sub(1),
                TagEnd::Link => {
                    builder.links.pop();
                }
                TagEnd::Image => {
                    builder.push_raw("]");
                }
                _ => {}
            },
            Event::Text(text) => builder.push_text(&text),
            Event::Code(text) => {
                let link = builder.links.last().cloned().flatten();
                let mut span = builder.style(true, link, false);
                span.text.push_str(&text);
                builder.push_span(span);
            }
            Event::InlineHtml(html) | Event::Html(html) => builder.push_raw(&html),
            Event::InlineMath(math) | Event::DisplayMath(math) => builder.push_raw(&math),
            Event::FootnoteReference(name) => {
                builder.push_raw(&format!("[^{name}]"));
            }
            Event::TaskListMarker(checked) => {
                builder.push_raw(if checked { "[x] " } else { "[ ] " });
            }
            Event::SoftBreak | Event::HardBreak => builder.push_raw("\n"),
            Event::Rule => {
                builder.flush_current();
                let (prefix, indent) = builder
                    .pending_item_prefix
                    .take()
                    .map_or((None, 0), |(prefix, indent)| (Some(prefix), indent));
                builder.blocks.push(Block {
                    kind: BlockKind::Rule,
                    spans: Vec::new(),
                    prefix,
                    indent,
                    quote_depth: builder.quote_depth,
                });
            }
        }
    }
    let mut blocks = builder.finish();
    if blocks.is_empty() && !body.trim().is_empty() {
        blocks.push(Block {
            kind: BlockKind::Paragraph,
            spans: vec![InlineSpan {
                text: body.to_owned(),
                bold: false,
                italic: false,
                strike: false,
                code: false,
                link: None,
                autolink: true,
            }],
            prefix: None,
            indent: 0,
            quote_depth: 0,
        });
    }
    for block in &mut blocks {
        autolink_block(block);
    }
    blocks
}

fn autolink_block(block: &mut Block) {
    if matches!(block.kind, BlockKind::Code | BlockKind::Rule) {
        return;
    }
    let mut text = String::new();
    let mut bounds = Vec::new();
    for span in &block.spans {
        let start = text.len();
        text.push_str(&span.text);
        bounds.push((start, text.len(), span.autolink));
    }
    let eligible: Vec<(Range<usize>, String)> = link_spans(&text)
        .into_iter()
        .filter_map(|link| {
            let mut overlaps = false;
            for &(start, end, autolink) in &bounds {
                if end <= link.range.start || start >= link.range.end {
                    continue;
                }
                overlaps = true;
                if !autolink {
                    return None;
                }
            }
            overlaps.then_some((link.range, link.url))
        })
        .collect();
    if eligible.is_empty() {
        return;
    }
    let mut spans = Vec::new();
    let mut offset = 0;
    for span in &block.spans {
        let start = offset;
        let end = offset + span.text.len();
        offset = end;
        let mut cuts = vec![start, end];
        for (range, _) in &eligible {
            if range.start < end && range.end > start {
                cuts.push(range.start.max(start));
                cuts.push(range.end.min(end));
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        for pair in cuts.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            if a >= b {
                continue;
            }
            let mut split = span.clone();
            split.text = text[a..b].to_owned();
            if let Some((_, url)) = eligible
                .iter()
                .find(|(range, _)| range.start <= a && range.end >= b)
            {
                split.link = Some(url.clone());
                split.autolink = false;
            }
            spans.push(split);
        }
    }
    block.spans = spans;
}

#[derive(Clone)]
pub(super) struct EmoteRender<'a> {
    pub(super) emotes: &'a [Emote],
    pub(super) images: &'a HashMap<String, Arc<Image>>,
    pub(super) context: Option<MessageTextContext>,
}

fn styled_text_element(
    palette: Palette,
    element_id: String,
    spans: &[InlineSpan],
    context: Option<MessageTextContext>,
) -> gpui::AnyElement {
    let mut text = String::new();
    let mut highlights = Vec::new();
    let mut clickable_ranges = Vec::new();
    let mut clickable_urls = Vec::new();
    for span in spans {
        let start = text.len();
        text.push_str(&span.text);
        let end = text.len();
        if start == end {
            continue;
        }
        let mut highlight = HighlightStyle {
            color: Some(col(palette.text)),
            ..Default::default()
        };
        if span.bold {
            highlight.font_weight = Some(gpui::FontWeight::BOLD);
        }
        if span.italic {
            highlight.font_style = Some(gpui::FontStyle::Italic);
        }
        if span.strike {
            highlight.strikethrough = Some(gpui::StrikethroughStyle {
                thickness: px(1.0),
                color: Some(col(palette.text)),
            });
        }
        if span.code {
            highlight.background_color = Some(col(palette.surface));
        }
        if let Some(url) = &span.link {
            let link_color = col(palette.accent_text());
            highlight.color = Some(link_color);
            highlight.underline = Some(UnderlineStyle {
                thickness: px(1.0),
                color: Some(link_color),
                wavy: false,
            });
            clickable_ranges.push(start..end);
            clickable_urls.push(url.clone());
        }
        highlights.push((start..end, highlight));
    }
    let base = div().text_color(col(palette.text));
    if let Some(context) = context {
        let links = clickable_ranges.into_iter().zip(clickable_urls).collect();
        return base
            .min_w_0()
            .child(SelectableTextElement {
                id: element_id.clone().into(),
                owner: element_id,
                text: text.into(),
                highlights,
                links,
                context,
                selection_color: palette.selection_fill(),
            })
            .into_any_element();
    }
    let styled = StyledText::new(text).with_highlights(highlights);
    if clickable_ranges.is_empty() {
        return base.min_w_0().child(styled).into_any_element();
    }
    let interactive = InteractiveText::new(element_id, styled).on_click(
        clickable_ranges,
        move |clicked, _window, cx| {
            if let Some(url) = clickable_urls.get(clicked) {
                open_external_url(cx, url);
            }
        },
    );
    base.min_w_0().child(interactive).into_any_element()
}

pub(super) fn emote_accessible_label(name: &str) -> String {
    format!(":{name}:")
}

fn emote_element(element_id: String, name: &str, image: Arc<Image>, size: f32) -> gpui::AnyElement {
    let label = emote_accessible_label(name);
    let debug_name = name.to_owned();
    div()
        .id(element_id)
        .debug_selector(move || format!("emote-{debug_name}"))
        .aria_label(label)
        .role(gpui::Role::Image)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .mx(px(1.0))
        .child(img(image).size(px(size)).object_fit(ObjectFit::Contain))
        .into_any_element()
}

enum InlinePiece {
    Text(Vec<InlineSpan>),
    Emote { name: String, image: Arc<Image> },
}

fn inline_element(
    palette: Palette,
    element_id: String,
    spans: &[InlineSpan],
    emote_px: f32,
    emote: EmoteRender,
) -> gpui::AnyElement {
    let context = emote.context.clone();
    let mut pieces: Vec<InlinePiece> = Vec::new();
    let mut current: Vec<InlineSpan> = Vec::new();
    let mut has_emote = false;
    for span in spans {
        if span.code || span.link.is_some() {
            current.push(span.clone());
            continue;
        }
        let split = split_emote_pieces(&span.text, emote.emotes, emote.images);
        if split.len() == 1 && matches!(split[0], EmotePiece::Text(_)) {
            current.push(span.clone());
            continue;
        }
        for piece in split {
            match piece {
                EmotePiece::Text(text) => {
                    let mut chunk = span.clone();
                    chunk.text = text.to_owned();
                    current.push(chunk);
                }
                EmotePiece::BuiltinEmoji { glyph, .. } => {
                    let mut chunk = span.clone();
                    chunk.text = glyph.to_owned();
                    current.push(chunk);
                }
                EmotePiece::Emote { name, url } => {
                    has_emote = true;
                    if !current.is_empty() {
                        pieces.push(InlinePiece::Text(std::mem::take(&mut current)));
                    }
                    if let Some(image) = emote.images.get(url) {
                        pieces.push(InlinePiece::Emote {
                            name: name.to_owned(),
                            image: image.clone(),
                        });
                    }
                }
            }
        }
    }
    if !has_emote {
        return styled_text_element(palette, element_id, &current, context);
    }
    if !current.is_empty() {
        pieces.push(InlinePiece::Text(current));
    }
    let mut row = div().flex().flex_row().flex_wrap().items_center().min_w_0();
    let mut part = 0usize;
    for piece in pieces {
        match piece {
            InlinePiece::Text(spans) => {
                if spans.iter().all(|span| span.text.is_empty()) {
                    continue;
                }
                row = row.child(div().min_w_0().flex().child(styled_text_element(
                    palette,
                    format!("{element_id}-part-{part}"),
                    &spans,
                    context.clone(),
                )));
                part += 1;
            }
            InlinePiece::Emote { name, image } => {
                row = row.child(emote_element(
                    format!("{element_id}-emote-{part}"),
                    &name,
                    image,
                    emote_px,
                ));
                part += 1;
            }
        }
    }
    row.into_any_element()
}

fn render_block(
    palette: Palette,
    element_id: String,
    block: Block,
    index: usize,
    emote: EmoteRender,
) -> gpui::AnyElement {
    let block_id = format!("{element_id}-markdown-{index}");
    let prefix = block.prefix.clone();
    let quote_depth = block.quote_depth;
    let indent = block.indent;
    let mut content = match block.kind {
        BlockKind::Heading(level) => {
            let mut heading = div()
                .min_w_0()
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(col(palette.text));
            heading = match level {
                1 => heading.text_lg(),
                2 => heading.text_base(),
                _ => heading.text_sm(),
            };
            let emote_px = match level {
                1 => 28.0,
                2 => 24.0,
                _ => 20.0,
            };
            heading.child(inline_element(
                palette,
                format!("{block_id}-inline"),
                &block.spans,
                emote_px,
                emote,
            ))
        }
        BlockKind::Code => {
            let code = block
                .spans
                .first()
                .map(|span| span.text.clone())
                .unwrap_or_default();
            let code_text: gpui::AnyElement = if let Some(context) = emote.context.clone() {
                let owner = format!("{block_id}-code");
                let highlights = (!code.is_empty())
                    .then(|| {
                        (
                            0..code.len(),
                            HighlightStyle {
                                color: Some(col(palette.secondary_text())),
                                ..Default::default()
                            },
                        )
                    })
                    .into_iter()
                    .collect();
                SelectableTextElement {
                    id: owner.clone().into(),
                    owner,
                    text: code.clone().into(),
                    highlights,
                    links: Vec::new(),
                    context,
                    selection_color: palette.selection_fill(),
                }
                .into_any_element()
            } else {
                code.into_any_element()
            };
            div()
                .min_w_0()
                .rounded(px(8.0))
                .border_1()
                .border_color(col(palette.hairline()))
                .bg(col(palette.input_bg()))
                .px_3()
                .py_2()
                .child(
                    div()
                        .font_family(super::code_font_family())
                        .text_xs()
                        .text_color(col(palette.secondary_text()))
                        .child(code_text),
                )
        }
        BlockKind::ListItem => div().min_w_0().text_sm().child(inline_element(
            palette,
            format!("{block_id}-inline"),
            &block.spans,
            20.0,
            emote,
        )),
        BlockKind::Paragraph => div().min_w_0().text_sm().child(inline_element(
            palette,
            format!("{block_id}-inline"),
            &block.spans,
            20.0,
            emote,
        )),
        BlockKind::Rule => div().w_full().h(px(1.0)).my_1().bg(col(palette.hairline())),
    };
    if let Some(prefix) = prefix {
        content = div()
            .min_w_0()
            .flex()
            .flex_row()
            .items_start()
            .gap_2()
            .child(
                div()
                    .flex_none()
                    .text_sm()
                    .text_color(col(palette.muted()))
                    .child(prefix),
            )
            .child(div().flex_1().min_w_0().child(content));
    }
    for _ in 0..quote_depth {
        content = div()
            .min_w_0()
            .border_l_2()
            .border_color(col(palette.accent_text()))
            .pl_3()
            .child(content);
    }
    if indent > 0 {
        content = content.ml(px(14.0 * indent as f32));
    }
    content.into_any_element()
}

pub(super) fn message_body_element(
    palette: Palette,
    element_id: String,
    body: String,
    emotes: &[Emote],
    emote_images: &HashMap<String, Arc<Image>>,
    context: Option<MessageTextContext>,
) -> gpui::AnyElement {
    let emote = EmoteRender {
        emotes,
        images: emote_images,
        context,
    };
    let blocks = parse_markdown(&body);
    if emote.context.is_none()
        && blocks.len() == 1
        && matches!(blocks[0].kind, BlockKind::Paragraph)
        && blocks[0].quote_depth == 0
        && blocks[0].spans.len() == 1
        && blocks[0].spans[0].link.is_none()
        && !blocks[0].spans[0].bold
        && !blocks[0].spans[0].italic
        && !blocks[0].spans[0].strike
        && !blocks[0].spans[0].code
    {
        let text = blocks[0].spans[0].text.clone();
        let pieces = split_emote_pieces(&text, emotes, emote_images);
        if pieces.len() == 1 && matches!(pieces[0], EmotePiece::Text(_)) {
            return div()
                .min_w_0()
                .text_sm()
                .text_color(col(palette.text))
                .child(text)
                .into_any_element();
        }
    }
    div()
        .flex()
        .flex_col()
        .gap_1()
        .min_w_0()
        .children(blocks.into_iter().enumerate().map(|(index, block)| {
            render_block(palette, element_id.clone(), block, index, emote.clone())
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emote_accessible_label_is_the_token_name() {
        assert_eq!(emote_accessible_label("party"), ":party:");
        assert_eq!(emote_accessible_label("wave_hi"), ":wave_hi:");
    }

    fn text_of(spans: &[InlineSpan]) -> String {
        spans.iter().map(|span| span.text.as_str()).collect()
    }

    fn all_text(blocks: &[Block]) -> String {
        blocks
            .iter()
            .flat_map(|block| block.spans.iter())
            .map(|span| span.text.as_str())
            .collect()
    }

    #[test]
    fn parses_commonmark_formatting_lists_code_and_headings() {
        let body = "# Title\n\n**bold** *italic* ~~gone~~ `code` [link](https://example.com/a)\n\n- one\n  - nested\n\n1. first\n2. second\n\n> quoted\n\n```rust\nfn main() {}\n```";
        let blocks = parse_markdown(body);
        let heading = blocks
            .iter()
            .find(|block| matches!(block.kind, BlockKind::Heading(1)))
            .unwrap();
        assert_eq!(text_of(&heading.spans), "Title");
        let paragraph = blocks
            .iter()
            .find(|block| {
                matches!(block.kind, BlockKind::Paragraph) && text_of(&block.spans).contains("bold")
            })
            .unwrap();
        let style = |needle: &str| {
            paragraph
                .spans
                .iter()
                .find(|span| span.text == needle)
                .unwrap()
        };
        assert!(style("bold").bold);
        assert!(style("italic").italic);
        assert!(style("gone").strike);
        assert!(style("code").code);
        assert_eq!(style("link").link.as_deref(), Some("https://example.com/a"));

        let items: Vec<_> = blocks
            .iter()
            .filter(|block| block.kind == BlockKind::ListItem)
            .collect();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0].prefix.as_deref(), Some("• "));
        assert_eq!(items[0].indent, 0);
        assert_eq!(items[1].indent, 1);
        assert_eq!(items[2].prefix.as_deref(), Some("1. "));
        assert_eq!(items[3].prefix.as_deref(), Some("2. "));

        let code = blocks
            .iter()
            .find(|block| block.kind == BlockKind::Code)
            .unwrap();
        assert_eq!(text_of(&code.spans), "fn main() {}");
        assert!(
            blocks
                .iter()
                .any(|block| block.quote_depth == 1 && text_of(&block.spans).contains("quoted"))
        );
    }

    #[test]
    fn autolinks_bare_urls_but_rejects_unsafe_markdown_destinations() {
        let blocks = parse_markdown(
            "Read https://safe.example/a and [bad](javascript:alert(1)) and [ok](https://ok.example/b)",
        );
        let spans = &blocks[0].spans;
        assert!(spans.iter().any(|span| {
            span.text == "https://safe.example/a"
                && span.link.as_deref() == Some("https://safe.example/a")
        }));
        assert!(spans.iter().any(|span| {
            span.text == "ok" && span.link.as_deref() == Some("https://ok.example/b")
        }));
        let bad = spans.iter().find(|span| span.text == "bad").unwrap();
        assert_eq!(bad.link, None);
        assert!(spans.iter().all(|span| {
            span.link
                .as_deref()
                .is_none_or(|link| link.starts_with("http://") || link.starts_with("https://"))
        }));
    }

    #[test]
    fn links_span_inline_formatting_and_entities() {
        let blocks = parse_markdown(
            "https://example.com/a*b*c https://example.com/_foo_/x https://example.com/?a=1&amp;b=2",
        );
        let linked_text = |url: &str| -> String {
            blocks
                .iter()
                .flat_map(|block| block.spans.iter())
                .filter(|span| span.link.as_deref() == Some(url))
                .map(|span| span.text.as_str())
                .collect()
        };
        assert_eq!(
            linked_text("https://example.com/abc"),
            "https://example.com/abc"
        );
        assert_eq!(
            linked_text("https://example.com/foo/x"),
            "https://example.com/foo/x"
        );
        assert_eq!(
            linked_text("https://example.com/?a=1&b=2"),
            "https://example.com/?a=1&b=2"
        );
        assert!(
            blocks
                .iter()
                .flat_map(|block| block.spans.iter())
                .all(|span| {
                    span.link.as_deref().is_none_or(|link| {
                        link.starts_with("http://") || link.starts_with("https://")
                    })
                })
        );
    }

    #[test]
    fn raw_html_is_text_and_malformed_markdown_falls_back() {
        let blocks = parse_markdown(
            "<a href=\"https://evil.example/x\">click</a> and https://safe.example/a",
        );
        assert!(all_text(&blocks).contains("<a href="));
        assert!(
            blocks
                .iter()
                .flat_map(|block| block.spans.iter())
                .any(|span| span.link.as_deref() == Some("https://safe.example/a"))
        );

        let blocks = parse_markdown("**unclosed [link](https://example.com");
        assert!(!blocks.is_empty());
        assert!(all_text(&blocks).contains("unclosed"));
    }

    #[test]
    fn loose_lists_do_not_duplicate_prefixes_and_plain_text_stays_plain() {
        let blocks = parse_markdown("1. first\n\n   second paragraph\n\n2. next");
        let items: Vec<_> = blocks
            .iter()
            .filter(|block| block.kind == BlockKind::ListItem)
            .collect();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].prefix.as_deref(), Some("1. "));
        assert_eq!(text_of(&items[0].spans), "first");
        assert_eq!(items[1].prefix.as_deref(), Some("2. "));
        assert_eq!(text_of(&items[1].spans), "next");
        let continuation = blocks
            .iter()
            .find(|block| {
                block.kind == BlockKind::Paragraph && text_of(&block.spans) == "second paragraph"
            })
            .unwrap();
        assert_eq!(continuation.indent, 1);

        let blocks = parse_markdown("plain text");
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].kind, BlockKind::Paragraph);
        assert_eq!(text_of(&blocks[0].spans), "plain text");
        assert!(blocks[0].spans[0].link.is_none());
    }

    struct MarkdownTestView;

    impl Render for MarkdownTestView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(message_body_element(
                Palette::DEFAULT,
                "markdown-body-link".into(),
                "[site](https://example.com/full)".into(),
                &[],
                &HashMap::new(),
                None,
            ))
        }
    }

    struct SelectableBodyView {
        context: MessageTextContext,
        body: String,
    }

    impl Render for SelectableBodyView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(message_body_element(
                Palette::DEFAULT,
                "selectable-body".into(),
                self.body.clone(),
                &[],
                &HashMap::new(),
                Some(self.context.clone()),
            ))
        }
    }

    fn selected_rendered_body(cx: &mut gpui::TestAppContext, body: &str) -> String {
        let holder: Rc<RefCell<Option<MessageTextContext>>> = Rc::new(RefCell::new(None));
        let holder_view = holder.clone();
        let body = body.to_owned();
        let (_view, cx) = cx.add_window_view(move |_, cx| {
            let context = MessageTextContext::new(cx.focus_handle());
            *holder_view.borrow_mut() = Some(context.clone());
            SelectableBodyView { context, body }
        });
        let context = holder.borrow().clone().expect("context");
        cx.run_until_parked();
        let start = gpui::point(px(1.0), px(10.0));
        let end = gpui::point(px(600.0), px(10.0));
        cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        context.selected_text().unwrap_or_default()
    }

    #[gpui::test]
    fn rendered_builtin_emoji_shortcodes_resolve_outside_code_and_urls(
        cx: &mut gpui::TestAppContext,
    ) {
        assert_eq!(selected_rendered_body(cx, "hi :eyes:!"), "hi 👀!");
        assert_eq!(
            selected_rendered_body(cx, "`:eyes:` https://example.com/:eyes:"),
            ":eyes: https://example.com/:eyes:"
        );
    }

    #[gpui::test]
    fn rendered_selectable_text_supports_drag_selection_and_link_clicks(
        cx: &mut gpui::TestAppContext,
    ) {
        let holder: Rc<RefCell<Option<MessageTextContext>>> = Rc::new(RefCell::new(None));
        let holder_view = holder.clone();
        let (_view, cx) = cx.add_window_view(move |_, cx| {
            let context = MessageTextContext::new(cx.focus_handle());
            *holder_view.borrow_mut() = Some(context.clone());
            SelectableBodyView {
                context,
                body: "hello world".into(),
            }
        });
        let context = holder.borrow().clone().expect("context");
        cx.run_until_parked();
        let start = gpui::point(px(1.0), px(10.0));
        let end = gpui::point(px(300.0), px(10.0));
        cx.simulate_mouse_move(start, None, gpui::Modifiers::none());
        cx.simulate_mouse_down(start, MouseButton::Left, gpui::Modifiers::none());
        cx.simulate_mouse_move(end, Some(MouseButton::Left), gpui::Modifiers::none());
        cx.simulate_mouse_up(end, MouseButton::Left, gpui::Modifiers::none());
        cx.run_until_parked();
        assert_eq!(context.selected_text().as_deref(), Some("hello world"));

        let holder: Rc<RefCell<Option<MessageTextContext>>> = Rc::new(RefCell::new(None));
        let holder_view = holder.clone();
        let (_view, cx) = cx.add_window_view(move |_, cx| {
            let context = MessageTextContext::new(cx.focus_handle());
            *holder_view.borrow_mut() = Some(context.clone());
            SelectableBodyView {
                context,
                body: "[site](https://example.com/full)".into(),
            }
        });
        cx.run_until_parked();
        assert_eq!(cx.opened_url(), None);
        let link = gpui::point(px(12.0), px(10.0));
        cx.simulate_mouse_move(link, None, gpui::Modifiers::none());
        cx.simulate_click(link, gpui::Modifiers::none());
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/full"));
    }

    #[gpui::test]
    fn rendered_markdown_link_opens_the_destination_on_click(cx: &mut gpui::TestAppContext) {
        let (_view, cx) = cx.add_window_view(|_window, _cx| MarkdownTestView);
        cx.run_until_parked();
        assert_eq!(cx.opened_url(), None);
        let point = gpui::point(px(12.0), px(10.0));
        cx.simulate_mouse_move(point, None, gpui::Modifiers::none());
        cx.simulate_click(point, gpui::Modifiers::none());
        assert_eq!(cx.opened_url().as_deref(), Some("https://example.com/full"));
    }

    #[test]
    fn list_items_starting_with_blocks_keep_markers_and_quotes_nest() {
        let blocks = parse_markdown(
            "- > quoted item\n\n- # heading item\n\n- ```\n  code item\n  ```\n\n> > nested quote\n\n> ---",
        );
        let quoted = blocks
            .iter()
            .find(|block| text_of(&block.spans).contains("quoted item"))
            .unwrap();
        assert_eq!(quoted.prefix.as_deref(), Some("• "));
        assert_eq!(quoted.quote_depth, 1);
        assert_eq!(quoted.indent, 0);

        let heading = blocks
            .iter()
            .find(|block| matches!(block.kind, BlockKind::Heading(1)))
            .unwrap();
        assert_eq!(heading.prefix.as_deref(), Some("• "));
        assert_eq!(text_of(&heading.spans), "heading item");

        let code = blocks
            .iter()
            .find(|block| block.kind == BlockKind::Code)
            .unwrap();
        assert_eq!(code.prefix.as_deref(), Some("• "));
        assert_eq!(text_of(&code.spans), "code item");

        let nested = blocks
            .iter()
            .find(|block| text_of(&block.spans).contains("nested quote"))
            .unwrap();
        assert_eq!(nested.quote_depth, 2);

        let rule = blocks
            .iter()
            .find(|block| block.kind == BlockKind::Rule)
            .unwrap();
        assert_eq!(rule.quote_depth, 1);
    }
}
