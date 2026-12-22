//! GPUI shell: the migration-target UI (see `.scratch/gpui-migration`).
//! Ticket 01 scope: window, server rail, channel sidebar, placeholder
//! conversation pane, palette parity with the egui client, and the
//! worker-reply bridge. The egui UI remains the default entry point
//! until the final migration ticket.

use futures_util::StreamExt as _;
use gpui::prelude::*;
use gpui::{
    App, Bounds, Context, Hsla, QuitMode, TitlebarOptions, Window, WindowBounds, WindowOptions,
    div, px, rgb, size,
};
use gpui_platform::application;
use voice_protocol::ServerTheme;

use crate::{
    api::Origin,
    audio::AudioSettings,
    profile::Profile,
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

struct ShellServer {
    origin: Origin,
    name: Option<String>,
    theme: Option<ServerTheme>,
    channels: Vec<String>,
    signed_out: bool,
    failed: bool,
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
}

impl ShellState {
    fn new() -> Self {
        Self {
            servers: Vec::new(),
            selected: None,
            loaded: false,
            profile_failed: false,
            worker_stopped: false,
        }
    }

    fn palette(&self) -> Palette {
        self.selected
            .and_then(|index| self.servers.get(index))
            .map(|server| resolve_palette(server.theme.as_ref()))
            .unwrap_or(Palette::DEFAULT)
    }

    fn upsert_home(&mut self, origin: Origin, ready: ReadyServer) {
        let entry = ShellServer {
            origin: origin.clone(),
            name: Some(ready.home.server_name),
            theme: ready.home.theme,
            channels: ready
                .home
                .channels
                .iter()
                .map(|channel| channel.name.clone())
                .collect(),
            signed_out: false,
            failed: false,
        };
        if let Some(index) = self.servers.iter().position(|s| s.origin == origin) {
            self.servers[index] = entry;
        } else {
            self.servers.push(entry);
            if self.selected.is_none() {
                self.selected = Some(self.servers.len() - 1);
            }
        }
        self.loaded = true;
    }

    fn apply(&mut self, reply: Reply) {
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
                            signed_out,
                            failed: false,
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
            Reply::Joined { origin, server } => self.upsert_home(origin, server),
            Reply::AccountUpgraded { origin, server } => self.upsert_home(origin, server),
            Reply::HomeLoaded {
                origin,
                result: Ok(server),
            } => self.upsert_home(origin, server),
            Reply::HomeLoaded {
                origin,
                result: Err(_),
            } => {
                if let Some(server) = self.servers.iter_mut().find(|s| s.origin == origin) {
                    server.failed = true;
                }
                self.loaded = true;
            }
            Reply::MembershipLost { origin, cleared } => {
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
    }
}

impl Render for ShellState {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                    this.selected = Some(index);
                    cx.notify();
                }))
                .child(server.tile_label())
        };

        let placeholder = {
            let mut column = div()
                .flex()
                .flex_col()
                .gap_3()
                .p_6()
                .text_color(col(palette.text));
            if self.profile_failed {
                column = column.child("Your profile could not be read.");
            } else if self.worker_stopped {
                column = column.child("The background worker stopped.");
            } else if let Some(index) = self.selected {
                let server = &self.servers[index];
                if server.signed_out {
                    column = column.child("Signed out on this server.");
                } else if server.failed {
                    column = column.child("Couldn't load this server.");
                } else {
                    column = column
                        .child(
                            div()
                                .text_xl()
                                .child(server.name.clone().unwrap_or_else(|| "Loading…".into())),
                        )
                        .child(
                            div()
                                .text_color(col(palette.muted()))
                                .child(server.origin.as_str().to_owned()),
                        )
                        .child(format!("{} channels", server.channels.len()));
                }
            } else if self.loaded {
                column = column.child("No servers yet. Join one from the egui client for now.");
            } else {
                column = column.child("Loading…");
            }
            column
        };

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

            let selected_channels: Vec<String> = self
                .selected
                .and_then(|index| self.servers.get(index))
                .map(|server| server.channels.clone())
                .unwrap_or_default();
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
            for (i, name) in selected_channels.iter().enumerate() {
                sidebar = sidebar.child(
                    div()
                        .w_full()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .when(i == 0, |this| this.bg(col(palette.selection_fill())))
                        .text_color(col(palette.text))
                        .child(format!("# {name}")),
                );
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
                        .flex_1()
                        .h_full()
                        .bg(col(palette.surface))
                        .child(placeholder),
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
            let selected_channels: Vec<String> = self
                .selected
                .and_then(|index| self.servers.get(index))
                .map(|server| server.channels.clone())
                .unwrap_or_default();
            let mut chips = div()
                .flex()
                .flex_row()
                .gap_2()
                .px_3()
                .py_2()
                .bg(col(palette.window_fill()))
                .border_b_1()
                .border_color(col(palette.outline()));
            for (i, name) in selected_channels.iter().enumerate() {
                chips = chips.child(
                    div()
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .when(i == 0, |this| this.bg(col(palette.selection_fill())))
                        .text_color(col(palette.text))
                        .child(format!("# {name}")),
                );
            }
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .child(top)
                .child(chips)
                .child(div().flex_1().bg(col(palette.surface)).child(placeholder))
        };

        div()
            .font_family("Helvetica")
            .size_full()
            .flex()
            .flex_col()
            .bg(col(palette.background))
            .text_color(col(palette.text))
            .child(body)
    }
}

pub fn run(profile: Profile) -> Result<(), String> {
    let audio_settings = profile
        .load_audio_settings()
        .unwrap_or_else(|_| AudioSettings::default());
    let worker = Worker::start(profile, audio_settings, eframe::egui::Context::default())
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
            |_window, cx| {
                cx.new(|cx| {
                    let state = ShellState::new();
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
                                            view.apply(reply);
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
