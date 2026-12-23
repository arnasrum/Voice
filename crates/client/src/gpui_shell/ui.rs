use super::*;

#[derive(Clone, Copy)]
pub(super) enum ButtonKind {
    Primary,
    Secondary,
    Danger,
}

/// Compact button shared across the shell. Focus order stays with the
/// existing controls; callers attach clicks and keyboard handling.
fn button_base(
    palette: Palette,
    id: impl Into<String>,
    label: impl Into<String>,
    kind: ButtonKind,
    focusable: bool,
) -> gpui::Stateful<Div> {
    let id = id.into();
    let debug_id = id.clone();
    let label = label.into();
    let base = div()
        .id(id)
        .debug_selector(move || debug_id.clone().into())
        .aria_label(label.clone())
        .role(gpui::Role::Button)
        .when(focusable, |this| this.focusable().tab_stop(true))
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
        .font_weight(gpui::FontWeight::BOLD)
        .focus(|this| this.border_color(col(palette.accent_text())))
        .child(label);
    match kind {
        ButtonKind::Primary => base
            .bg(col(palette.accent))
            .border_color(col(palette.accent))
            .text_color(col(palette.accent_ink()))
            .hover(|this| this.opacity(0.9)),
        ButtonKind::Secondary => base
            .bg(col(palette.surface))
            .border_color(col(palette.outline()))
            .text_color(col(palette.text))
            .hover(|this| {
                this.bg(col(palette.hover()))
                    .border_color(col(palette.outline()))
            }),
        ButtonKind::Danger => base
            .bg(col(palette.danger()))
            .border_color(col(palette.danger()))
            .text_color(col(ink_on(palette.danger())))
            .hover(|this| this.opacity(0.9)),
    }
}

pub(super) fn button(
    palette: Palette,
    id: impl Into<String>,
    label: impl Into<String>,
    kind: ButtonKind,
) -> gpui::Stateful<Div> {
    button_base(palette, id, label, kind, false)
}

/// Shared button that keeps keyboard focus stops for existing dialogs and
/// edit flows without adding focus stops to the rest of the shell.
pub(super) fn focusable_button(
    palette: Palette,
    id: impl Into<String>,
    label: impl Into<String>,
    kind: ButtonKind,
) -> gpui::Stateful<Div> {
    button_base(palette, id, label, kind, true)
}

pub(super) fn disabled(button: gpui::Stateful<Div>, palette: Palette) -> gpui::Stateful<Div> {
    button
        .bg(col(palette.input_bg()))
        .border_color(col(palette.outline()))
        .text_color(col(palette.muted()))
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
        .role(gpui::Role::Button)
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
            .text_color(col(palette.text));
    } else {
        button = button
            .cursor_pointer()
            .border_color(col(palette.outline()))
            .text_color(col(palette.secondary_text()))
            .hover(|style| style.bg(col(palette.hover())).text_color(col(palette.text)));
    }
    button.child(
        gpui::svg()
            .data(icon)
            .size(px(16.0))
            .flex_none()
            .text_color(icon_color),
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
