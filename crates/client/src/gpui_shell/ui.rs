use super::*;

#[derive(Clone, Copy)]
pub(super) enum ButtonKind {
    Primary,
    Secondary,
    Danger,
}

pub(super) trait FocusRing {
    fn focus_ring(self, palette: Palette) -> gpui::Stateful<Div>;
}

impl FocusRing for gpui::Stateful<Div> {
    fn focus_ring(self, palette: Palette) -> gpui::Stateful<Div> {
        self.focus_visible(move |style| {
            let ring = col(palette.accent_text());
            style.border_color(ring).shadow(vec![
                gpui::BoxShadow::new(px(0.0), px(0.0), ring).spread_radius(px(1.0)),
            ])
        })
    }
}

pub(super) fn focus_ring(element: gpui::Stateful<Div>, palette: Palette) -> gpui::Stateful<Div> {
    element.focus_ring(palette)
}

/// Compact button shared across the shell. Every button is a keyboard focus
/// stop and activates with Enter/Space through GPUI's focusable click support.
fn button_base(
    palette: Palette,
    id: impl Into<String>,
    label: impl Into<String>,
    kind: ButtonKind,
) -> gpui::Stateful<Div> {
    let id = id.into();
    let debug_id = id.clone();
    let label = label.into();
    let base = div()
        .id(id)
        .debug_selector(move || debug_id.clone().into())
        .aria_label(label.clone())
        .role(gpui::Role::Button)
        .focusable()
        .tab_stop(true)
        .cursor_pointer()
        .h(px(32.0))
        .px_3()
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .rounded(px(8.0))
        .border_1()
        .text_sm()
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .child(label);
    let styled = match kind {
        ButtonKind::Primary => base
            .bg(col(palette.accent))
            .border_color(col(palette.accent))
            .text_color(col(palette.accent_ink()))
            .hover(|this| this.opacity(0.9)),
        ButtonKind::Secondary => base
            .bg(col(palette.surface))
            .border_color(col(palette.hairline()))
            .text_color(col(palette.text))
            .hover(|this| this.bg(col(palette.hover()))),
        ButtonKind::Danger => base
            .bg(col(palette.danger()))
            .border_color(col(palette.danger()))
            .text_color(col(ink_on(palette.danger())))
            .hover(|this| this.opacity(0.9)),
    };
    focus_ring(styled, palette)
}

/// Enter or Space without modifiers activates the focused control.
pub(super) fn activation_key(event: &KeyDownEvent) -> bool {
    let modifiers = &event.keystroke.modifiers;
    matches!(event.keystroke.key.as_str(), "enter" | "space")
        && !modifiers.control
        && !modifiers.platform
        && !modifiers.alt
        && !modifiers.shift
}

pub(super) fn button(
    palette: Palette,
    id: impl Into<String>,
    label: impl Into<String>,
    kind: ButtonKind,
) -> gpui::Stateful<Div> {
    button_base(palette, id, label, kind)
}

pub(super) fn focusable_button(
    palette: Palette,
    id: impl Into<String>,
    label: impl Into<String>,
    kind: ButtonKind,
) -> gpui::Stateful<Div> {
    button_base(palette, id, label, kind)
}

pub(super) fn disabled(button: gpui::Stateful<Div>, palette: Palette) -> gpui::Stateful<Div> {
    button
        .tab_stop(false)
        .cursor_default()
        .capture_any_mouse_down(|_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .capture_key_down(|event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                cx.stop_propagation();
            }
        })
        .capture_key_up(|event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                window.prevent_default();
                cx.stop_propagation();
            }
        })
        .bg(col(palette.input_bg()))
        .border_color(col(palette.hairline()))
        .text_color(col(palette.muted()))
}

struct TooltipLabel {
    text: String,
    palette: Palette,
}

impl Render for TooltipLabel {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .rounded(px(6.0))
            .border_1()
            .border_color(col(self.palette.outline()))
            .bg(col(self.palette.raised()))
            .px_2()
            .py_1()
            .text_xs()
            .text_color(col(self.palette.text))
            .child(self.text.clone())
    }
}

pub(super) fn tooltip(
    text: impl Into<String>,
    palette: Palette,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView + 'static {
    let text = text.into();
    move |_window, cx| {
        cx.new(|_| TooltipLabel {
            text: text.clone(),
            palette,
        })
        .into()
    }
}

pub(super) fn icon_button(
    palette: Palette,
    id: impl Into<String>,
    icon: &'static [u8],
    label: &'static str,
    active: bool,
    disabled: bool,
) -> gpui::Stateful<Div> {
    let id = id.into();
    let debug_id = id.clone();
    let icon_color = col(if disabled {
        palette.muted()
    } else if active {
        palette.text
    } else {
        palette.secondary_text()
    });
    let mut button = div()
        .id(id)
        .debug_selector(move || debug_id.clone().into())
        .aria_label(label)
        .tooltip(tooltip(label, palette))
        .role(gpui::Role::Button)
        .when(!disabled, |this| this.focusable().tab_stop(true))
        .size(px(28.0))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .border_1();
    if disabled {
        button = button
            .bg(col(palette.surface))
            .border_color(col(palette.hairline()));
    } else if active {
        button = button
            .cursor_pointer()
            .bg(col(palette.selection_fill()))
            .border_color(col(palette.accent_text()))
            .text_color(col(palette.text))
            .hover(|style| style.border_color(col(palette.text)));
    } else {
        button = button
            .cursor_pointer()
            .border_color(gpui::transparent_black())
            .text_color(col(palette.secondary_text()))
            .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)));
    }
    focus_ring(
        button.child(
            gpui::svg()
                .data(icon)
                .size(px(16.0))
                .flex_none()
                .text_color(icon_color),
        ),
        palette,
    )
}

pub(super) fn icon_button_sized(
    palette: Palette,
    id: impl Into<String>,
    icon: &'static [u8],
    label: impl Into<String>,
    kind: ButtonKind,
    active: bool,
    disabled: bool,
    size: f32,
) -> gpui::Stateful<Div> {
    let id = id.into();
    let debug_id = id.clone();
    let label = label.into();
    let tooltip_text = label.clone();
    let icon_color = if disabled {
        palette.muted()
    } else if matches!(kind, ButtonKind::Primary) {
        palette.accent_ink()
    } else if matches!(kind, ButtonKind::Danger) {
        ink_on(palette.danger())
    } else if active {
        palette.text
    } else {
        palette.secondary_text()
    };
    let mut button = div()
        .id(id)
        .debug_selector(move || debug_id.clone().into())
        .aria_label(label)
        .tooltip(tooltip(tooltip_text, palette))
        .role(gpui::Role::Button)
        .when(!disabled, |this| this.focusable().tab_stop(true))
        .size(px(size))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(if size >= 32.0 { 9.0 } else { 6.0 }))
        .border_1();
    if disabled {
        button = button
            .bg(col(palette.surface))
            .border_color(col(palette.hairline()));
    } else {
        match kind {
            ButtonKind::Primary => {
                button = button
                    .cursor_pointer()
                    .bg(col(palette.accent))
                    .border_color(col(palette.accent))
                    .text_color(col(palette.accent_ink()))
                    .hover(|style| style.opacity(0.9));
            }
            ButtonKind::Secondary if active => {
                button = button
                    .cursor_pointer()
                    .bg(col(palette.selection_fill()))
                    .border_color(col(palette.accent_text()))
                    .text_color(col(palette.text))
                    .hover(|style| style.border_color(col(palette.text)));
            }
            ButtonKind::Secondary => {
                button = button
                    .cursor_pointer()
                    .bg(col(palette.surface))
                    .border_color(col(palette.hairline()))
                    .text_color(col(palette.secondary_text()))
                    .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)));
            }
            ButtonKind::Danger => {
                button = button
                    .cursor_pointer()
                    .bg(col(palette.danger()))
                    .border_color(col(palette.danger()))
                    .hover(|style| style.opacity(0.9));
            }
        }
    }
    focus_ring(
        button.child(
            gpui::svg()
                .data(icon)
                .size(px((size * 0.47).max(16.0)))
                .flex_none()
                .text_color(col(icon_color)),
        ),
        palette,
    )
}

pub(super) fn section_label(muted: Rgb, text: &'static str) -> Div {
    div()
        .px_2()
        .pt_2()
        .pb_1()
        .text_xs()
        .font_weight(gpui::FontWeight::BOLD)
        .text_color(col(muted))
        .child(text)
}

#[derive(Clone, Copy)]
pub(super) enum NoticeTone {
    Info,
    Warning,
    Error,
}

pub(super) fn notice(palette: Palette, tone: NoticeTone, message: String) -> Div {
    let color = match tone {
        NoticeTone::Info => palette.secondary_text(),
        NoticeTone::Warning => palette.warning(),
        NoticeTone::Error => palette.danger(),
    };
    div()
        .mx_4()
        .my_1()
        .px_3()
        .py_2()
        .rounded(px(8.0))
        .border_1()
        .border_color(col(palette.hairline()))
        .bg(col(palette.surface))
        .text_xs()
        .text_color(col(color))
        .child(message)
}
