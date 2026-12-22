#![recursion_limit = "512"]

mod api;
mod audio;
mod call;
mod chat;
mod creds;
mod gpui_shell;
mod profile;
mod text;
mod voice;
mod worker;

use std::{env, path::PathBuf, process::ExitCode, sync::mpsc::TryRecvError, time::Duration};

use eframe::egui::{self, Color32, Context, Response, RichText, TextEdit, Ui};
use voice_protocol::{
    JoinRequest, Membership, ResetPasswordRequest, SignInRequest, UpgradeRequest,
};

use crate::{
    api::{ApiError, ORIGIN_ERROR, Origin},
    audio::{AudioSettings, DeviceChoice},
    call::VoiceBar,
    chat::Chat,
    profile::{Profile, ProfileError},
    worker::{Command, ReadyServer, Reply, Worker},
};

const RAIL_WIDTH: f32 = 64.0;
const CHANNEL_WIDTH: f32 = 230.0;
const MIN_CONVERSATION_WIDTH: f32 = 430.0;

/// A four-color server theme plus the shades the chrome derives from it.
/// The selected server's palette drives the main window; the unselected
/// server rail always uses [`Palette::DEFAULT`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Palette {
    pub(crate) accent: Color32,
    pub(crate) background: Color32,
    pub(crate) surface: Color32,
    pub(crate) text: Color32,
}

impl Palette {
    /// Redesigned default: near-black blue-grey surfaces, bright text,
    /// periwinkle accent. Text on background/surface contrasts well above
    /// 7:1.
    pub(crate) const DEFAULT: Self = Self {
        accent: Color32::from_rgb(150, 160, 255),
        background: Color32::from_rgb(16, 18, 22),
        surface: Color32::from_rgb(27, 31, 39),
        text: Color32::from_rgb(232, 234, 240),
    };

    fn window_fill(&self) -> Color32 {
        mix(self.background, self.surface, 0.5)
    }

    fn extreme_bg(&self) -> Color32 {
        mix(self.background, Color32::BLACK, 0.35)
    }

    fn outline(&self) -> Color32 {
        mix(self.text, self.background, 0.7)
    }

    fn inactive_fill(&self) -> Color32 {
        mix(self.surface, Color32::WHITE, 0.07)
    }

    fn hover_fill(&self) -> Color32 {
        mix(self.surface, Color32::WHITE, 0.15)
    }

    fn selection_fill(&self) -> Color32 {
        let fill = mix(self.accent, self.surface, 0.55);
        // Accent is not contrast-checked at resolve time; guarantee the
        // selected-label background stays readable for `text` by falling
        // back to `surface` (which `resolve_palette` did check).
        if contrast_ratio(self.text, fill) < 3.0 {
            self.surface
        } else {
            fill
        }
    }

    fn call_fill(&self) -> Color32 {
        mix(self.surface, self.accent, 0.12)
    }

    fn visuals(&self) -> egui::Visuals {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = self.surface;
        visuals.window_fill = self.window_fill();
        visuals.extreme_bg_color = self.extreme_bg();
        visuals.override_text_color = Some(self.text);
        visuals.hyperlink_color = if contrast_ratio(self.accent, self.surface) >= 3.0 {
            self.accent
        } else {
            self.text
        };
        visuals.selection.bg_fill = self.selection_fill();
        visuals.selection.stroke = egui::Stroke::new(1.5_f32, self.accent);
        let outline = egui::Stroke::new(1.0_f32, self.outline());
        let corner = egui::CornerRadius::same(8);
        for widgets in [
            &mut visuals.widgets.inactive,
            &mut visuals.widgets.hovered,
            &mut visuals.widgets.active,
            &mut visuals.widgets.open,
        ] {
            widgets.corner_radius = corner;
            widgets.bg_stroke = outline;
        }
        visuals.widgets.inactive.weak_bg_fill = self.inactive_fill();
        visuals.widgets.inactive.bg_fill = self.inactive_fill();
        visuals.widgets.inactive.fg_stroke.color = self.text;
        visuals.widgets.hovered.weak_bg_fill = self.hover_fill();
        visuals.widgets.hovered.bg_fill = self.hover_fill();
        visuals.widgets.hovered.fg_stroke.color = self.text;
        visuals.widgets.active.weak_bg_fill = self.selection_fill();
        visuals.widgets.active.bg_fill = self.selection_fill();
        visuals.widgets.active.fg_stroke.color = self.text;
        visuals.widgets.open.weak_bg_fill = self.hover_fill();
        visuals.widgets.open.bg_fill = self.hover_fill();
        visuals.widgets.open.fg_stroke.color = self.text;
        visuals.widgets.noninteractive.fg_stroke.color = mix(self.text, self.background, 0.45);
        visuals.widgets.noninteractive.bg_stroke = outline;
        visuals
    }
}

pub(crate) fn mix(a: Color32, b: Color32, amount: f32) -> Color32 {
    let amount = amount.clamp(0.0, 1.0);
    let channel =
        |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * amount).round() as u8;
    Color32::from_rgb(
        channel(a.r(), b.r()),
        channel(a.g(), b.g()),
        channel(a.b(), b.b()),
    )
}

fn parse_hex_color(value: &str) -> Option<Color32> {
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
    Some(Color32::from_rgb(
        byte(&hex[0..2])?,
        byte(&hex[2..4])?,
        byte(&hex[4..6])?,
    ))
}

fn relative_luminance(color: Color32) -> f32 {
    let linear = |channel: u8| {
        let srgb = f32::from(channel) / 255.0;
        if srgb <= 0.04045 {
            srgb / 12.92
        } else {
            ((srgb + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(color.r()) + 0.7152 * linear(color.g()) + 0.0722 * linear(color.b())
}

fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let (light, dark) = {
        let (x, y) = (relative_luminance(a), relative_luminance(b));
        if x >= y { (x, y) } else { (y, x) }
    };
    (light + 0.05) / (dark + 0.05)
}

/// Resolve a server theme to a palette, discarding the whole theme for the
/// default palette when any color is unparsable or `text` contrasts below
/// 3:1 against `background` or `surface`.
fn resolve_palette(theme: Option<&voice_protocol::ServerTheme>) -> Palette {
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

fn is_wide(width: f32) -> bool {
    width - 2.0 * f32::from(gutter(width)) >= RAIL_WIDTH + CHANNEL_WIDTH + MIN_CONVERSATION_WIDTH
}

fn gutter(width: f32) -> i8 {
    (width * 0.028).clamp(12.0, 36.0).round() as i8
}

fn main() -> ExitCode {
    let (directory, use_gpui) = match profile_directory() {
        Ok(parsed) => parsed,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    if use_gpui {
        return match gpui_shell::run(Profile::new(directory)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("Could not open Voice: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 680.0])
            .with_min_inner_size([320.0, 390.0]),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let result = eframe::run_native(
        "Voice",
        options,
        Box::new(move |cc| {
            Ok(Box::new(Desktop::new(
                Profile::new(directory),
                &cc.egui_ctx,
            )?))
        }),
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Could not open Voice: {error}");
            ExitCode::FAILURE
        }
    }
}

fn profile_directory() -> Result<(PathBuf, bool), &'static str> {
    const USAGE: &str = "Usage: voice-client [--profile <directory>] [--ui gpui|egui]";
    let mut args = env::args_os().skip(1).peekable();
    let mut directory: Option<PathBuf> = None;
    let mut use_gpui = false;
    while let Some(flag) = args.next() {
        if flag == "--profile" {
            match args.next() {
                Some(path) if !path.is_empty() && directory.is_none() => {
                    directory = Some(path.into());
                }
                _ => return Err(USAGE),
            }
        } else if flag == "--ui" {
            match args.next().as_deref() {
                Some(value) if value == "gpui" => use_gpui = true,
                Some(value) if value == "egui" => use_gpui = false,
                _ => return Err(USAGE),
            }
        } else {
            return Err(USAGE);
        }
    }
    match directory {
        Some(directory) => Ok((directory, use_gpui)),
        None => dirs::data_local_dir()
            .map(|directory| (directory.join("voice"), use_gpui))
            .ok_or("Could not find your application data directory. Use --profile <directory>."),
    }
}

struct Desktop {
    worker: Worker,
    screen: Screen,
    servers: Vec<Server>,
    selected: Option<usize>,
    show_join: bool,
    joining: bool,
    show_settings: bool,
    audio_settings: AudioSettings,
    audio_save_failed: bool,
    settings_load_failed: bool,
    device_lists: Option<crate::audio::DeviceLists>,
    call_devices: Option<(String, String)>,
    mic_test: Option<audio::MicTest>,
    mic_level: Option<tokio::sync::watch::Receiver<f32>>,
    mic_error: Option<String>,
    test_playback: Option<audio::LocalPlayback>,
    playback_error: Option<String>,
    settings_tab: SettingsTab,
    palette: Palette,
    remember_me: bool,
    plaintext_credentials: Vec<Origin>,
    upgrade_form: Option<UpgradeForm>,
    admin_origin: Option<Origin>,
    admin_members: Vec<Membership>,
    admin_token: Option<String>,
    admin_error: Option<String>,
    account_checked_origin: Option<Origin>,
    form: JoinForm,
    voice: VoiceBar,
    navigation: NavigationState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Chooser {
    Servers,
    Channels,
}

impl Chooser {
    fn label(self) -> &'static str {
        match self {
            Self::Servers => "Servers",
            Self::Channels => "Channels",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavFocus {
    Opener(Chooser),
    Selection(Chooser),
}

#[derive(Default)]
struct NavigationState {
    chooser: Option<Chooser>,
    focus: Option<NavFocus>,
}

impl NavigationState {
    fn take_focus(&mut self, target: NavFocus) -> bool {
        if self.focus == Some(target) {
            self.focus = None;
            true
        } else {
            false
        }
    }

    fn close(&mut self, wide: bool) {
        if let Some(chooser) = self.chooser.take() {
            self.focus = Some(if wide {
                NavFocus::Selection(chooser)
            } else {
                NavFocus::Opener(chooser)
            });
        }
    }

    fn picker(&mut self, ui: &mut Ui, chooser: Chooser) {
        let response =
            ui.add(egui::Button::new(chooser.label()).selected(self.chooser == Some(chooser)));
        if self.take_focus(NavFocus::Opener(chooser)) {
            response.request_focus();
        }
        if response.clicked() {
            if self.chooser == Some(chooser) {
                self.close(false);
            } else {
                self.chooser = Some(chooser);
                self.focus = Some(NavFocus::Selection(chooser));
            }
        }
    }
}

fn layout_style(ctx: &Context) {
    // Visuals are applied per frame from the active palette (see
    // `Desktop::apply_palette`); only spacing and text styles live here.
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(8.0, 7.0);
    style.spacing.button_padding = egui::vec2(10.0, 6.0);
    style
        .text_styles
        .insert(egui::TextStyle::Heading, egui::FontId::proportional(22.0));
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::proportional(12.0));
    ctx.set_style(style);
}

enum Screen {
    Loading,
    ProfileProblem(ProfileError),
    Ready,
    WorkerStopped,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum SettingsTab {
    Account,
    #[default]
    Audio,
}

struct Server {
    origin: Origin,
    state: ServerState,
}

enum ServerState {
    Loading,
    Home { chat: Chat, generation: u64 },
    Unavailable(ApiError),
    MembershipLost { cleared: bool },
    SignedOut,
}

impl Server {
    fn name(&self) -> Option<&str> {
        match &self.state {
            ServerState::Home { chat, .. } => Some(chat.server_name()),
            _ => None,
        }
    }

    fn status(&self) -> Option<&'static str> {
        match &self.state {
            ServerState::Home { chat, .. } if chat.is_text_offline() => Some("Text offline"),
            ServerState::Unavailable(_) => Some("Offline"),
            ServerState::MembershipLost { .. } => Some("Removed"),
            ServerState::SignedOut => Some("Signed out"),
            ServerState::Loading => Some("Loading"),
            _ => None,
        }
    }

    fn address(&self) -> &str {
        self.origin.as_str().trim_end_matches('/')
    }
}

fn centered_tile(
    ui: &mut Ui,
    caption: egui::WidgetText,
    height: f32,
    selected: bool,
    enabled: bool,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let visuals = ui.style().interact(&response);
    let (fill, stroke) = if selected {
        (
            ui.visuals().selection.bg_fill,
            ui.visuals().selection.stroke,
        )
    } else {
        (visuals.bg_fill, visuals.bg_stroke)
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        egui::CornerRadius::same(8),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );
    if response.has_focus() {
        painter.rect(
            rect.expand(1.0),
            egui::CornerRadius::same(8),
            egui::Color32::TRANSPARENT,
            egui::Stroke::new(1.5_f32, Palette::DEFAULT.accent),
            egui::StrokeKind::Outside,
        );
    }
    let galley = caption.into_galley(
        ui,
        Some(egui::TextWrapMode::Extend),
        rect.width(),
        egui::TextStyle::Button,
    );
    let width = galley
        .rows
        .iter()
        .map(|row| row.rect.width())
        .fold(0.0_f32, f32::max);
    let pos = egui::pos2(
        rect.center().x - width * 0.5,
        rect.center().y - galley.size().y * 0.5,
    );
    painter.galley(pos, galley, visuals.text_color());
    if enabled && response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn device_picker(
    ui: &mut Ui,
    label: &str,
    current: &DeviceChoice,
    names: &[String],
) -> Option<DeviceChoice> {
    ui.label(label);
    let missing = match current {
        DeviceChoice::Named(name) if !names.contains(name) => {
            Some(format!("{name} (not available)"))
        }
        _ => None,
    };
    let selected = match current {
        DeviceChoice::SystemDefault => "System default".to_owned(),
        DeviceChoice::Named(name) => missing.clone().unwrap_or_else(|| name.clone()),
    };
    let mut chosen = None;
    egui::ComboBox::from_id_salt(label)
        .selected_text(selected)
        .show_ui(ui, |ui| {
            if ui
                .selectable_label(
                    matches!(current, DeviceChoice::SystemDefault),
                    "System default",
                )
                .clicked()
            {
                chosen = Some(DeviceChoice::SystemDefault);
            }
            for name in names {
                if ui
                    .selectable_label(
                        matches!(current, DeviceChoice::Named(selected) if selected == name),
                        name,
                    )
                    .clicked()
                {
                    chosen = Some(DeviceChoice::Named(name.clone()));
                }
            }
            if let Some(missing) = &missing {
                let _ = ui.selectable_label(true, missing);
            }
        });
    chosen
}

impl Desktop {
    fn new(profile: Profile, ctx: &Context) -> std::io::Result<Self> {
        // Tungstenite traces the serialized upgrade request, including sensitive headers.
        log::set_max_level(log::max_level().min(log::LevelFilter::Debug));
        layout_style(ctx);
        let (audio_settings, settings_load_failed) = match profile.load_audio_settings() {
            Ok(settings) => (settings, false),
            Err(_) => (AudioSettings::default(), true),
        };
        let mut app = Self {
            worker: Worker::start(profile, audio_settings.clone(), ctx.clone())?,
            screen: Screen::Loading,
            servers: Vec::new(),
            selected: None,
            show_join: false,
            joining: false,
            show_settings: false,
            audio_settings,
            audio_save_failed: false,
            settings_load_failed,
            device_lists: None,
            call_devices: None,
            mic_test: None,
            mic_level: None,
            mic_error: None,
            test_playback: None,
            playback_error: None,
            settings_tab: SettingsTab::default(),
            palette: Palette::DEFAULT,
            remember_me: true,
            plaintext_credentials: Vec::new(),
            upgrade_form: None,
            admin_origin: None,
            admin_members: Vec::new(),
            admin_token: None,
            admin_error: None,
            account_checked_origin: None,
            form: JoinForm::default(),
            voice: VoiceBar::default(),
            navigation: NavigationState::default(),
        };
        app.send(Command::OpenProfile, ctx);
        Ok(app)
    }

    fn send(&mut self, command: Command, ctx: &Context) {
        if self.worker.commands.send(command).is_err() {
            self.screen = Screen::WorkerStopped;
        }
        ctx.request_repaint();
    }

    fn receive(&mut self, ctx: &Context) {
        for _ in 0..128 {
            match self.worker.replies.try_recv() {
                Ok(reply) => self.apply_reply(reply, ctx),
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.screen = Screen::WorkerStopped;
                    return;
                }
            }
        }
        ctx.request_repaint();
    }

    fn server_index(&self, origin: &Origin) -> Option<usize> {
        self.servers
            .iter()
            .position(|server| &server.origin == origin)
    }

    fn add_server(&mut self, origin: Origin, state: ServerState) -> usize {
        let index = self.servers.len();
        self.servers.push(Server { origin, state });
        index
    }

    fn open_home(
        &mut self,
        origin: Origin,
        ReadyServer { home, generation }: ReadyServer,
    ) -> usize {
        if let Some(index) = self.server_index(&origin) {
            let state = &mut self.servers[index].state;
            match state {
                ServerState::Home {
                    chat,
                    generation: current,
                } if *current == generation => {
                    chat.apply_theme(home.theme);
                    chat.apply_membership(home.membership);
                }
                _ => {
                    *state = ServerState::Home {
                        chat: Chat::new(home),
                        generation,
                    };
                }
            }
            index
        } else {
            self.add_server(
                origin,
                ServerState::Home {
                    chat: Chat::new(home),
                    generation,
                },
            )
        }
    }

    fn remove_unrecognized(&mut self, origin: &Origin) {
        self.voice.membership_ended(origin);
        let Some(index) = self.server_index(origin) else {
            return;
        };
        self.servers.remove(index);
        match self.selected {
            Some(selected) if selected == index => {
                self.selected =
                    (!self.servers.is_empty()).then(|| index.min(self.servers.len() - 1));
                if !self.show_join && !self.joining {
                    self.form = JoinForm {
                        origin: origin.as_str().to_owned(),
                        ..Default::default()
                    };
                    self.form
                        .show_error(ApiError::MembershipUnknown.message(), Field::Invite);
                }
                self.show_join = true;
            }
            Some(selected) if selected > index => self.selected = Some(selected - 1),
            _ => {}
        }
    }

    fn apply_reply(&mut self, reply: Reply, ctx: &Context) {
        match reply {
            Reply::ProfileOpened {
                origins,
                signed_out,
            } => {
                self.servers = origins
                    .into_iter()
                    .map(|origin| {
                        let state = if signed_out.contains(&origin) {
                            ServerState::SignedOut
                        } else {
                            ServerState::Loading
                        };
                        Server { origin, state }
                    })
                    .collect();
                self.selected = (!self.servers.is_empty()).then_some(0);
                self.show_join = self.selected.is_none();
                self.form.focus = Some(Field::Origin);
                self.screen = Screen::Ready;
            }
            Reply::ProfileReadFailed(error) => self.screen = Screen::ProfileProblem(error),
            Reply::AudioSettingsSaveFailed => self.audio_save_failed = true,
            Reply::CredentialStorage {
                remember_me,
                plaintext,
            } => {
                self.remember_me = remember_me;
                self.plaintext_credentials = plaintext;
            }
            Reply::Joined { origin, server } => {
                let index = self.open_home(origin, server);
                if self.show_join || self.selected.is_none() {
                    self.selected = Some(index);
                    self.show_join = false;
                }
                self.form = JoinForm::default();
                self.joining = false;
            }
            Reply::JoinFailed { request, error } => {
                self.joining = false;
                self.form.invite = request.invite;
                self.form.display_name = request.display_name;
                self.form.username = request.username;
                self.form.password = request.password;
                let focus = match error {
                    worker::JoinFailure::Api(ApiError::NameTaken) => Field::DisplayName,
                    worker::JoinFailure::Api(
                        ApiError::UsernameTaken | ApiError::InvalidUsername,
                    ) => Field::Username,
                    worker::JoinFailure::Api(ApiError::InvalidPassword) => Field::Password,
                    worker::JoinFailure::Api(ApiError::InvalidInput | ApiError::InviteUnusable) => {
                        Field::Invite
                    }
                    _ => Field::Submit,
                };
                self.form.show_error(error.message(), focus);
            }
            Reply::ResetPasswordFailed {
                username,
                reset_token,
                password,
                error,
            } => {
                self.joining = false;
                self.form.mode = JoinMode::ResetPassword;
                self.form.username = username;
                self.form.reset_token = reset_token;
                self.form.password = password;
                let focus = match error {
                    worker::ResetPasswordFailure::InvalidToken => Field::ResetToken,
                    worker::ResetPasswordFailure::Api(ApiError::InvalidPassword) => Field::Password,
                    worker::ResetPasswordFailure::Api(ApiError::InvalidUsername) => Field::Username,
                    _ => Field::Submit,
                };
                self.form.show_error(error.message(), focus);
            }
            Reply::SignInFailed {
                username,
                password,
                error,
            } => {
                self.joining = false;
                self.form.mode = JoinMode::SignIn;
                self.form.username = username;
                self.form.password = password;
                let focus = match error {
                    worker::SignInFailure::InvalidCredentials => Field::Password,
                    _ => Field::Submit,
                };
                self.form.show_error(error.message(), focus);
            }
            Reply::AdminUpdated { origin, data } => {
                if self.admin_origin.as_ref() == Some(&origin) {
                    match data {
                        worker::AdminData::Members(members) => self.admin_members = members,
                        worker::AdminData::ResetToken(token) => self.admin_token = Some(token),
                        worker::AdminData::Changed(id, is_admin) => {
                            for member in &mut self.admin_members {
                                if member.id == id {
                                    member.is_admin = is_admin;
                                }
                            }
                        }
                        worker::AdminData::Removed(id) => {
                            self.admin_members.retain(|member| member.id != id);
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
                        self.send(Command::FetchHome(origin), ctx);
                    }
                }
            }
            Reply::AccountUpgraded { origin, server, .. } => {
                let form_matches = self
                    .upgrade_form
                    .as_ref()
                    .is_some_and(|form| form.origin == origin);
                self.open_home(origin, server);
                if form_matches {
                    self.upgrade_form = None;
                }
            }
            Reply::AccountUpgradeFailed {
                origin,
                username,
                password,
                error,
            } => {
                if error == ApiError::AccountAlreadyUpgraded {
                    self.send(Command::FetchHome(origin.clone()), ctx);
                }
                if self
                    .upgrade_form
                    .as_ref()
                    .is_some_and(|form| form.origin == origin)
                {
                    let form = self.upgrade_form.as_mut().expect("checked above");
                    form.username = username;
                    form.password = password;
                    form.error = Some(error.message().to_owned());
                    form.focus = match error {
                        ApiError::UsernameTaken | ApiError::InvalidUsername => {
                            Some(UpgradeField::Username)
                        }
                        ApiError::InvalidPassword => Some(UpgradeField::Password),
                        _ => None,
                    };
                }
            }
            Reply::HomeLoaded { origin, result } => match result {
                Ok(server) => {
                    let index = self.open_home(origin, server);
                    if self.selected.is_none() {
                        self.selected = Some(index);
                        if !self.joining && self.form.origin.is_empty() {
                            self.show_join = false;
                        }
                    }
                }
                Err(ApiError::MembershipUnknown) => self.remove_unrecognized(&origin),
                Err(error) => {
                    if let Some(index) = self.server_index(&origin) {
                        self.servers[index].state = ServerState::Unavailable(error);
                    } else {
                        let index = self.add_server(origin, ServerState::Unavailable(error));
                        if self.selected.is_none() {
                            self.selected = Some(index);
                            if !self.joining && self.form.origin.is_empty() {
                                self.show_join = false;
                            }
                        }
                    }
                }
            },
            Reply::Text { origin, update } => {
                if let Some(index) = self.server_index(&origin)
                    && let ServerState::Home { chat, generation } = &mut self.servers[index].state
                {
                    let mut stopped = false;
                    chat.update(update, &mut |request| {
                        stopped |= self
                            .worker
                            .commands
                            .send(Command::Text(origin.clone(), *generation, request))
                            .is_err();
                    });
                    if stopped {
                        self.screen = Screen::WorkerStopped;
                    }
                }
            }
            Reply::Voice { id, update } => self.voice.update(id, update),
            Reply::MembershipLost { origin, cleared } => {
                self.voice.membership_ended(&origin);
                if let Some(index) = self.server_index(&origin) {
                    self.servers[index].state = ServerState::MembershipLost { cleared };
                }
            }
        }
    }

    fn servers_ui(&mut self, ui: &mut Ui, rail: bool) -> bool {
        let focus = self
            .navigation
            .take_focus(NavFocus::Selection(Chooser::Servers));
        if rail {
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("V")
                        .strong()
                        .color(Palette::DEFAULT.accent)
                        .size(18.0),
                );
            });
            ui.add_space(4.0);
        }
        let mut plus_job = egui::text::LayoutJob::default();
        plus_job.append(
            "+",
            0.0,
            egui::TextFormat {
                font_id: egui::FontId::proportional(18.0),
                ..Default::default()
            },
        );
        let add = if rail {
            centered_tile(
                ui,
                egui::WidgetText::from(plus_job),
                44.0,
                false,
                !self.show_join,
            )
            .on_hover_text("Add server")
        } else {
            ui.add_enabled(
                !self.show_join,
                egui::Button::new("Add server")
                    .wrap()
                    .min_size(egui::vec2(ui.available_width(), 0.0)),
            )
        };
        if add.clicked() {
            self.show_join = true;
            self.close_settings();
            self.navigation = NavigationState::default();
            if self.form.error.is_none() && !self.joining {
                self.form.focus = Some(Field::Origin);
            }
            return true;
        }
        ui.separator();
        let clicked = egui::ScrollArea::vertical()
            .id_salt("server-list")
            .auto_shrink([false, false])
            .max_height(if rail {
                (ui.available_height() - 44.0).max(0.0)
            } else {
                f32::INFINITY
            })
            .show(ui, |ui| {
                let mut clicked = None;
                for (index, server) in self.servers.iter().enumerate() {
                    let selected = !self.show_join && self.selected == Some(index);
                    let name = server.name();
                    let address = server.address();
                    let status = server.status();
                    let mut label = name
                        .map_or_else(|| address.to_owned(), |name| format!("{name}\n{address}"));
                    if selected {
                        label.push_str("\nSelected");
                    }
                    if let Some(status) = status {
                        label.push('\n');
                        label.push_str(status);
                    }
                    let caption: egui::WidgetText = if rail {
                        let initial = name.and_then(|value| value.chars().next()).unwrap_or('#');
                        let mut job = egui::text::LayoutJob::default();
                        job.append(
                            &initial.to_string(),
                            0.0,
                            egui::TextFormat {
                                font_id: egui::FontId::proportional(17.0),
                                ..Default::default()
                            },
                        );
                        if let Some(status) = status {
                            let short = match status {
                                "Text offline" | "Offline" => "Off",
                                other => other,
                            };
                            job.append("\n", 0.0, Default::default());
                            job.append(
                                short,
                                0.0,
                                egui::TextFormat {
                                    font_id: egui::FontId::proportional(9.0),
                                    color: ui.visuals().weak_text_color(),
                                    ..Default::default()
                                },
                            );
                        }
                        egui::WidgetText::from(job)
                    } else {
                        egui::WidgetText::from(label.clone())
                    };
                    let response = ui
                        .push_id(&server.origin, |ui| {
                            if rail {
                                centered_tile(ui, caption, 44.0, selected, true)
                            } else {
                                ui.add(
                                    egui::Button::new(caption)
                                        .selected(selected)
                                        .min_size(egui::vec2(ui.available_width(), 0.0)),
                                )
                            }
                        })
                        .inner;
                    if focus && index == self.selected.unwrap_or(0) {
                        response.request_focus();
                        response.scroll_to_me(Some(egui::Align::Center));
                    }
                    if rail {
                        response.widget_info(|| {
                            egui::WidgetInfo::selected(
                                egui::WidgetType::SelectableLabel,
                                true,
                                selected,
                                &label,
                            )
                        });
                    }
                    if response.clicked() {
                        clicked = Some(index);
                    }
                    if rail {
                        if response.has_focus() || response.hovered() {
                            response.show_tooltip_text(label);
                        }
                    }
                }
                clicked
            })
            .inner;
        if let Some(index) = clicked {
            self.selected = Some(index);
            self.show_join = false;
            return true;
        }
        if rail {
            let button = match chat::lucide_texture(
                ui.ctx(),
                "settings",
                include_bytes!("../assets/settings.png"),
            ) {
                Some(texture) => egui::Button::image(
                    egui::Image::from_texture(egui::load::SizedTexture::from_handle(&texture))
                        .fit_to_exact_size(egui::vec2(20.0, 20.0)),
                )
                .image_tint_follows_text_color(true),
                None => egui::Button::new("Settings"),
            };
            let response = ui
                .vertical_centered(|ui| {
                    ui.add_enabled(
                        !self.show_join,
                        button.min_size(egui::vec2(ui.available_width(), 36.0)),
                    )
                })
                .inner
                .on_hover_text("Settings");
            if response.clicked() {
                self.toggle_settings();
            }
        }
        false
    }

    fn composer_focused(&self) -> bool {
        self.selected
            .filter(|_| !self.show_join)
            .is_some_and(|index| match &self.servers[index].state {
                ServerState::Home { chat, .. } => chat.composer_focused(),
                _ => false,
            })
    }

    fn can_browse_channels(&self) -> bool {
        !self.show_join
            && self
                .selected
                .is_some_and(|index| matches!(self.servers[index].state, ServerState::Home { .. }))
    }

    fn channels_ui(&mut self, ui: &mut Ui) -> bool {
        let Some(index) = self.selected else {
            return false;
        };
        let Server {
            origin,
            state: ServerState::Home { chat, generation },
        } = &mut self.servers[index]
        else {
            return false;
        };
        let focus = self
            .navigation
            .take_focus(NavFocus::Selection(Chooser::Channels));
        let active = self
            .voice
            .target()
            .filter(|(owner, _)| *owner == origin)
            .map(|(_, channel)| channel);
        let mut stopped = false;
        let selection = ui
            .push_id(origin.as_str(), |ui| {
                egui::ScrollArea::vertical()
                    .id_salt("channel-sidebar")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        chat.navigation(ui, origin.as_str(), active, focus, &mut |request| {
                            stopped |= self
                                .worker
                                .commands
                                .send(Command::Text(origin.clone(), *generation, request))
                                .is_err();
                        })
                    })
                    .inner
            })
            .inner;
        if stopped {
            self.screen = Screen::WorkerStopped;
            return false;
        }
        if let Some(channel) = selection.voice {
            let command = self.voice.join(
                origin.clone(),
                *generation,
                chat.server_name().to_owned(),
                channel,
            );
            self.stop_device_tests();
            self.call_devices = Some(self.resolve_call_devices());
            self.send(command, ui.ctx());
            return true;
        }
        selection.selected_text
    }

    fn chooser_ui(&mut self, ctx: &Context, bounds: egui::Rect, chooser: Chooser) {
        let bounds = bounds.shrink(8.0);
        egui::Area::new(egui::Id::new("navigation-chooser"))
            .order(egui::Order::Foreground)
            .fixed_pos(bounds.min)
            .constrain_to(bounds)
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style())
                    .fill(self.palette.window_fill())
                    .show(ui, |ui| {
                        ui.set_width((bounds.width() - 24.0).clamp(0.0, 370.0));
                        ui.set_height((bounds.height() - 22.0).max(0.0));
                        let close = ui
                            .horizontal(|ui| {
                                ui.heading(chooser.label());
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| ui.button("Close").clicked(),
                                )
                                .inner
                            })
                            .inner;
                        ui.separator();
                        let picked = !close
                            && match chooser {
                                Chooser::Servers => self.servers_ui(ui, false),
                                Chooser::Channels => self.channels_ui(ui),
                            };
                        if close || picked {
                            self.navigation.close(false);
                            ctx.request_repaint();
                        }
                    });
            });
    }

    fn ui(&mut self, ui: &mut Ui) -> Option<Command> {
        match &mut self.screen {
            Screen::Loading => loading(ui, "Loading memberships…"),
            Screen::ProfileProblem(error) => {
                ui.heading("Could not open this profile");
                warning(ui, error.message());
                if ui.button("Retry").clicked() {
                    self.screen = Screen::Loading;
                    return Some(Command::OpenProfile);
                }
            }
            Screen::Ready if self.show_join => {
                if self.joining {
                    loading(ui, "Joining server…");
                } else if let Some(command) = egui::ScrollArea::vertical()
                    .show(ui, |ui| {
                        let width = ui.available_width().min(560.0);
                        let inset = ((ui.available_width() - width) * 0.5).max(0.0);
                        ui.horizontal_top(|ui| {
                            if inset > 0.0 {
                                ui.add_space(inset);
                            }
                            ui.vertical(|ui| {
                                ui.set_max_width(width);
                                self.form.ui(ui)
                            })
                            .inner
                        })
                        .inner
                    })
                    .inner
                {
                    self.joining = true;
                    return Some(command);
                }
            }
            Screen::Ready if self.show_settings => {
                self.settings_ui(ui);
            }
            Screen::Ready => return self.server_ui(ui),
            Screen::WorkerStopped => {
                warning(ui, "Voice stopped working. Close and reopen the app.")
            }
        }
        None
    }

    fn stop_mic_test(&mut self) {
        if self.mic_test.take().is_some() {
            self.test_playback = None;
        }
        self.mic_level = None;
    }

    fn stop_device_tests(&mut self) {
        self.stop_mic_test();
        self.test_playback = None;
    }

    fn close_settings(&mut self) {
        self.show_settings = false;
        self.stop_device_tests();
    }

    fn toggle_settings(&mut self) {
        if self.show_settings {
            self.close_settings();
        } else {
            self.show_settings = true;
            self.show_join = false;
            self.account_checked_origin = None;
            self.device_lists = Some(audio::list_devices());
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

    fn settings_ui(&mut self, ui: &mut Ui) {
        let width = ui.available_width().min(560.0);
        let inset = ((ui.available_width() - width) * 0.5).max(0.0);
        ui.horizontal_top(|ui| {
            if inset > 0.0 {
                ui.add_space(inset);
            }
            ui.vertical(|ui| {
                ui.set_max_width(width);
                ui.heading("Settings");
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui
                        .selectable_label(self.settings_tab == SettingsTab::Account, "Account")
                        .clicked()
                    {
                        self.settings_tab = SettingsTab::Account;
                        self.stop_device_tests();
                    }
                    if ui
                        .selectable_label(self.settings_tab == SettingsTab::Audio, "Audio")
                        .clicked()
                    {
                        self.settings_tab = SettingsTab::Audio;
                    }
                });
                ui.separator();
                match self.settings_tab {
                    SettingsTab::Account => self.account_ui(ui),
                    SettingsTab::Audio => self.audio_ui(ui),
                }
            });
        });
    }

    fn account_ui(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut remember_me = self.remember_me;
            if ui
                .checkbox(&mut remember_me, "Remember me on this device")
                .changed()
            {
                self.remember_me = remember_me;
                self.send(Command::SetRememberMe(remember_me), ui.ctx());
                if !remember_me {
                    self.plaintext_credentials.clear();
                }
            }
            if self.remember_me {
                for origin in &self.plaintext_credentials {
                    warning(
                        ui,
                        &format!(
                            "Secure storage is unavailable on this system; the credential for {} is stored in plain text in this profile.",
                            origin.as_str()
                        ),
                    );
                }
            }
            ui.add_space(6.0);
            if self.servers.is_empty() {
                ui.label("No servers joined yet. Use + to join a server.");
                return;
            }
            let selected_info = self
                .selected
                .and_then(|index| self.servers.get(index))
                .and_then(|server| match &server.state {
                    ServerState::Home { chat, .. } => Some((
                        server.origin.clone(),
                        chat.username().map(str::to_owned),
                        chat.is_admin(),
                        chat.membership_id().to_owned(),
                    )),
                    _ => None,
                });
            for (index, server) in self.servers.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.strong(server.name().unwrap_or_else(|| server.address()));
                    if self.selected == Some(index) {
                        ui.small("(current)");
                    }
                });
                ui.small(server.address());
                if let ServerState::Home { chat, .. } = &server.state {
                    ui.small(format!("Display name: {}", chat.display_name()));
                }
                if let Some(status) = server.status() {
                    ui.small(status);
                }
                ui.add_space(6.0);
            }
            if let Some((origin, _, _, _)) = &selected_info
                && self.account_checked_origin.as_ref() != Some(origin)
            {
                self.account_checked_origin = Some(origin.clone());
                self.send(Command::FetchHome(origin.clone()), ui.ctx());
            }
            let admin_origin = selected_info
                .as_ref()
                .filter(|(_, _, is_admin, _)| *is_admin)
                .map(|(origin, _, _, _)| origin.clone());
            if self.admin_origin.is_some() && self.admin_origin.as_ref() != admin_origin.as_ref() {
                self.admin_origin = None;
                self.admin_members.clear();
                self.admin_token = None;
                self.admin_error = None;
            }
            let own_id = selected_info
                .as_ref()
                .map(|(_, _, _, id)| id.clone())
                .unwrap_or_default();
            if let Some((origin, username, _, _)) = selected_info {
                ui.separator();
                ui.label(RichText::new("Membership").strong());
                match username {
                    Some(username) => {
                        ui.small(format!("Username: @{username}"));
                    }
                    None => {
                        ui.small(
                            "Add a username and password so you can sign in on another device.",
                        );
                        if self
                            .upgrade_form
                            .as_ref()
                            .is_none_or(|form| form.origin != origin)
                        {
                            self.upgrade_form = Some(UpgradeForm {
                                origin: origin.clone(),
                                username: String::new(),
                                password: String::new(),
                                error: None,
                                focus: None,
                            });
                        }
                        let command = {
                            let form = self
                                .upgrade_form
                                .as_mut()
                                .expect("upgrade form scoped above");
                            ui.label("Username");
                            let username_response = ui.add(
                                TextEdit::singleline(&mut form.username)
                                    .desired_width(ui.available_width()),
                            );
                            ui.label("Password");
                            let password_response = ui.add(
                                TextEdit::singleline(&mut form.password)
                                    .password(true)
                                    .desired_width(ui.available_width()),
                            );
                            if let Some(error) = &form.error {
                                warning(ui, error);
                            }
                            let submit = ui.button("Add username and password");
                            if let Some(focus) = form.focus.take() {
                                match focus {
                                    UpgradeField::Username => username_response.request_focus(),
                                    UpgradeField::Password => password_response.request_focus(),
                                }
                            }
                            let entered = ui.input(|input| input.key_pressed(egui::Key::Enter))
                                && (username_response.lost_focus()
                                    || password_response.lost_focus());
                            if submit.clicked() || entered {
                                if form.username.trim().is_empty() {
                                    form.error = Some("Enter a username.".to_owned());
                                    form.focus = Some(UpgradeField::Username);
                                    None
                                } else if !(8..=128).contains(&form.password.chars().count()) {
                                    form.error = Some(
                                        "Use a password between 8 and 128 characters.".to_owned(),
                                    );
                                    form.focus = Some(UpgradeField::Password);
                                    None
                                } else {
                                    form.error = None;
                                    Some(UpgradeRequest {
                                        username: form.username.trim().to_owned(),
                                        password: std::mem::take(&mut form.password),
                                    })
                                }
                            } else {
                                None
                            }
                        };
                        if let Some(request) = command {
                            self.send(Command::UpgradeAccount(origin, request), ui.ctx());
                        }
                    }
                }
            }
            if let Some(origin) = admin_origin {
                ui.separator();
                ui.label(RichText::new("Administrator").strong());
                if self.admin_origin.as_ref() != Some(&origin) {
                    self.admin_origin = Some(origin.clone());
                    self.admin_members.clear();
                    self.admin_token = None;
                    self.admin_error = None;
                    self.send(
                        Command::Admin(origin.clone(), worker::AdminAction::Members),
                        ui.ctx(),
                    );
                }
                if let Some(error) = &self.admin_error {
                    warning(ui, error);
                }
                if let Some(token) = &self.admin_token {
                    ui.label("Reset token — share it privately (valid 1 hour):");
                    ui.label(RichText::new(token).text_style(egui::TextStyle::Monospace));
                    if ui.button("Done").clicked() {
                        self.admin_token = None;
                    }
                }
                let mut action = None;
                for member in &self.admin_members {
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&member.display_name);
                        match &member.username {
                            Some(username) => {
                                ui.small(format!("@{username}"));
                            }
                            None => {
                                ui.small("no username");
                            }
                        }
                        if member.is_admin {
                            ui.small("(administrator)");
                        }
                        let own = member.id == own_id;
                        if ui
                            .add_enabled(
                                !own && member.username.is_some(),
                                egui::Button::new("Reset password"),
                            )
                            .clicked()
                        {
                            action = Some(worker::AdminAction::ResetToken(member.id.clone()));
                        }
                        if ui
                            .add_enabled(
                                !own && member.username.is_some(),
                                egui::Button::new(if member.is_admin {
                                    "Revoke admin"
                                } else {
                                    "Make admin"
                                }),
                            )
                            .clicked()
                        {
                            action = Some(worker::AdminAction::SetAdmin(
                                member.id.clone(),
                                !member.is_admin,
                            ));
                        }
                        if ui.add_enabled(!own, egui::Button::new("Remove")).clicked() {
                            action = Some(worker::AdminAction::Remove(member.id.clone()));
                        }
                    });
                }
                if self.admin_members.is_empty() && self.admin_error.is_none() {
                    ui.small("No members loaded.");
                }
                if ui.button("Refresh members").clicked() {
                    self.admin_origin = None;
                }
                if let Some(action) = action {
                    self.send(Command::Admin(origin, action), ui.ctx());
                }
            }
        });
    }

    fn audio_ui(&mut self, ui: &mut Ui) {
        egui::ScrollArea::vertical().show(ui, |ui| {
            let width = ui.available_width().min(560.0);
            let inset = ((ui.available_width() - width) * 0.5).max(0.0);
            ui.horizontal_top(|ui| {
                if inset > 0.0 {
                    ui.add_space(inset);
                }
                ui.vertical(|ui| {
                    ui.set_max_width(width);
                    ui.heading("Audio settings");
                    ui.small("Device selections apply on the next call. Settings are saved on this device.");
                    if self.settings_load_failed {
                        warning(
                            ui,
                            "Saved audio settings could not be read; defaults are in use.",
                        );
                    }
                    if self.audio_save_failed {
                        warning(ui, "Could not save audio settings on this device.");
                    }
                    ui.add_space(8.0);
                    if self.device_lists.is_none() {
                        self.device_lists = Some(audio::list_devices());
                    }
                    let lists = self.device_lists.clone().expect("populated above");
                    let mut changed = false;
                    if let Some(choice) =
                        device_picker(ui, "Microphone", &self.audio_settings.input, &lists.inputs)
                    {
                        self.audio_settings.input = choice;
                        changed = true;
                        self.stop_mic_test();
                    }
                    ui.add_space(6.0);
                    if let Some(choice) = device_picker(
                        ui,
                        "Playback device",
                        &self.audio_settings.output,
                        &lists.outputs,
                    ) {
                        self.audio_settings.output = choice;
                        self.test_playback = None;
                        changed = true;
                    }
                    ui.add_space(6.0);
                    changed |= ui
                        .checkbox(&mut self.audio_settings.noise_suppression, "Noise suppression")
                        .on_hover_text("Reduce steady background noise in outgoing microphone audio. Applies immediately.")
                        .changed();
                    if changed {
                        self.audio_save_failed = false;
                        self.send(
                            Command::SetAudioDevices(self.audio_settings.clone()),
                            ui.ctx(),
                        );
                    }
                    ui.separator();
                    ui.label(RichText::new("Device tests").strong());
                    let in_call = self.voice.target().is_some();
                    if in_call {
                        ui.small("Available outside a call.");
                    }
                    if let Some(error) = self.mic_test.as_ref().and_then(|test| test.error()) {
                        self.stop_mic_test();
                        self.mic_error = Some(error);
                    }
                    let mic_on = self.mic_test.is_some();
                    if ui
                        .add_enabled(
                            !in_call,
                            egui::Button::new(if mic_on {
                                "Stop microphone test"
                            } else {
                                "Test microphone"
                            }),
                        )
                        .clicked()
                    {
                        if mic_on {
                            self.stop_mic_test();
                        } else {
                            let (level_tx, level_rx) = tokio::sync::watch::channel(0.0_f32);
                            match audio::MicTest::start(&self.audio_settings.input, level_tx) {
                                Ok(test) => {
                                    self.mic_test = Some(test);
                                    self.mic_level = Some(level_rx);
                                    self.mic_error = None;
                                }
                                Err(error) => self.mic_error = Some(error),
                            }
                        }
                    }
                    if let Some(level) = &self.mic_level {
                        let value = *level.borrow();
                        ui.add(
                            egui::ProgressBar::new(value.clamp(0.0, 1.0))
                                .desired_width(240.0)
                                .text(format!("{:.0}%", value * 100.0)),
                        );
                        ui.ctx().request_repaint_after(Duration::from_millis(50));
                    }
                    if let Some(error) = &self.mic_error {
                        warning(ui, error);
                    }
                    if !in_call {
                        self.local_playback_ui(ui);
                    }
                    if self.voice.target().is_some() {
                        ui.separator();
                        ui.label("In use now");
                        if let Some((input, output)) = &self.call_devices {
                            ui.label(format!("Microphone: {input}"));
                            ui.label(format!("Playback: {output}"));
                        }
                    }
                    ui.add_space(8.0);
                    if ui.button("Close").clicked() {
                        self.close_settings();
                    }
                });
            });
        });
    }

    fn local_playback_ui(&mut self, ui: &mut Ui) {
        use audio::SampleState;

        let playing = self.test_playback.is_some();
        let mut recording = false;
        let mut playback = None;
        if let Some(test) = &self.mic_test {
            let state = test.sample_state();
            recording = state == SampleState::Recording;
            ui.small("Compare the same 3-second sample. It stays on this device and is discarded when the test closes.");
            if ui
                .add_enabled(!playing && !recording, egui::Button::new("Record sample"))
                .clicked()
            {
                test.record();
                recording = true;
            }
            if recording {
                ui.label("Recording…");
            } else if state == SampleState::Ready {
                ui.horizontal_wrapped(|ui| {
                    for (label, suppressed) in [
                        ("Play without suppression", false),
                        ("Play with suppression", true),
                    ] {
                        if ui.add_enabled(!playing, egui::Button::new(label)).clicked() {
                            playback =
                                Some(test.play_sample(&self.audio_settings.output, suppressed));
                        }
                    }
                });
            }
        }
        if ui
            .add_enabled(!playing && !recording, egui::Button::new("Test speakers"))
            .clicked()
        {
            playback = Some(audio::play_tone(&self.audio_settings.output));
        }
        if let Some(result) = playback {
            self.playback_error = None;
            match result {
                Ok(handle) => self.test_playback = Some(handle),
                Err(error) => self.playback_error = Some(error),
            }
        }
        if self.test_playback.is_some() {
            ui.horizontal(|ui| {
                ui.label("Playing local audio…");
                if ui.button("Stop playback").clicked() {
                    self.test_playback = None;
                }
            });
            ui.ctx().request_repaint_after(Duration::from_millis(50));
        }
        if let Some(error) = &self.playback_error {
            warning(ui, error);
        }
    }

    fn server_ui(&mut self, ui: &mut Ui) -> Option<Command> {
        let index = self.selected?;
        let Server { origin, state } = &mut self.servers[index];
        let address = origin.as_str().trim_end_matches('/');
        match state {
            ServerState::Loading => {
                ui.label(address);
                loading(ui, "Loading membership…");
            }
            ServerState::Home { chat, generation } => {
                let mut stopped = false;
                ui.push_id(origin.as_str(), |ui| {
                    chat.conversation(ui, address, &mut |request| {
                        stopped |= self
                            .worker
                            .commands
                            .send(Command::Text(origin.clone(), *generation, request))
                            .is_err();
                    });
                });
                if stopped {
                    self.screen = Screen::WorkerStopped;
                }
            }
            ServerState::Unavailable(error) => {
                ui.label(address);
                ui.heading("Server unavailable");
                warning(ui, "Reconnecting automatically");
                ui.label(error.message());
                if ui.button("Retry now").clicked() {
                    return Some(Command::FetchHome(origin.clone()));
                }
            }
            ServerState::MembershipLost { cleared } => {
                ui.label(address);
                ui.heading("Membership removed");
                warning(ui, ApiError::MembershipLost.message());
                if !*cleared {
                    warning(
                        ui,
                        "Could not remove the old membership from this profile. Check its permissions.",
                    );
                }
                if ui.button("Join with an invite").clicked() {
                    self.invite_for(index);
                }
            }
            ServerState::SignedOut => {
                ui.label(address);
                ui.heading("Signed out");
                ui.label(
                    "No credential is stored for this server on this device. Sign in again to reconnect.",
                );
                if ui.button("Sign in").clicked() {
                    self.signin_for(index);
                }
            }
        }
        None
    }

    fn signin_for(&mut self, index: usize) {
        self.show_join = true;
        if !self.joining {
            self.form = JoinForm {
                mode: JoinMode::SignIn,
                origin: self.servers[index].origin.as_str().to_owned(),
                focus: Some(Field::Username),
                ..Default::default()
            };
        }
    }

    fn invite_for(&mut self, index: usize) {
        self.show_join = true;
        if !self.joining {
            self.form = JoinForm {
                origin: self.servers[index].origin.as_str().to_owned(),
                focus: Some(Field::Invite),
                ..Default::default()
            };
        }
    }
}

impl Desktop {
    fn server_palette(&self, origin: &Origin) -> Palette {
        self.servers
            .iter()
            .find(|server| &server.origin == origin)
            .map(|server| match &server.state {
                ServerState::Home { chat, .. } => resolve_palette(chat.theme()),
                _ => Palette::DEFAULT,
            })
            .unwrap_or(Palette::DEFAULT)
    }

    fn apply_palette(&mut self, ctx: &Context) {
        self.palette = self
            .selected
            .filter(|_| !self.show_join)
            .and_then(|index| self.servers.get(index))
            .map(|server| server.origin.clone())
            .map(|origin| self.server_palette(&origin))
            .unwrap_or(Palette::DEFAULT);
        ctx.set_visuals(self.palette.visuals());
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.receive(ctx);
        self.apply_palette(ctx);
        if self.voice.target().is_none() {
            self.call_devices = None;
        }
        if self.voice.target().is_some()
            || !self.show_settings
            || self.show_join
            || self.settings_tab != SettingsTab::Audio
            || !matches!(self.screen, Screen::Ready)
        {
            self.stop_device_tests();
        }
        if let Some(result) = self
            .test_playback
            .as_mut()
            .and_then(audio::LocalPlayback::poll)
        {
            self.test_playback = None;
            self.playback_error = result.err();
        }
        let width = ctx.screen_rect().width();
        let wide = is_wide(width);
        let gutter = gutter(width);
        if wide {
            self.navigation.close(true);
        } else if self
            .navigation
            .chooser
            .is_some_and(|chooser| match chooser {
                Chooser::Servers => self.servers.is_empty(),
                Chooser::Channels => !self.can_browse_channels(),
            })
        {
            self.navigation.chooser = None;
            self.navigation.focus = None;
        }
        if self.navigation.chooser.is_some()
            && !self.composer_focused()
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
        {
            self.navigation.close(false);
        }
        if matches!(self.screen, Screen::Ready) {
            let (fill_palette, fill) = match self.voice.target() {
                Some((origin, _)) => {
                    let palette = self.server_palette(origin);
                    (palette, palette.call_fill())
                }
                None => (self.palette, self.palette.window_fill()),
            };
            egui::TopBottomPanel::bottom("voice-status")
                .frame(
                    egui::Frame::new()
                        .fill(fill)
                        .inner_margin(egui::Margin::symmetric(gutter, 9)),
                )
                .show(ctx, |ui| {
                    ui.style_mut().visuals.override_text_color = Some(fill_palette.text);
                    let name = self.voice.target().and_then(|(origin, channel)| {
                        let server = self
                            .servers
                            .iter()
                            .find(|server| &server.origin == origin)?;
                        match &server.state {
                            ServerState::Home { chat, .. } => chat.channel_name(channel),
                            _ => None,
                        }
                    });
                    let selected = self
                        .selected
                        .filter(|_| !self.show_join)
                        .map(|index| &self.servers[index].origin);
                    if let Some(command) = self.voice.ui(ui, name, selected) {
                        self.send(command, ctx);
                    }
                });
            if !self.servers.is_empty() {
                if wide {
                    let rail_panel = egui::Frame::new()
                        .fill(Palette::DEFAULT.window_fill())
                        .stroke(egui::Stroke::new(1.0_f32, Palette::DEFAULT.outline()))
                        .inner_margin(egui::Margin::symmetric(10, 12));
                    egui::SidePanel::left("server-rail")
                        .resizable(false)
                        .exact_width(RAIL_WIDTH)
                        .frame(rail_panel)
                        .show(ctx, |ui| {
                            ui.style_mut().visuals = Palette::DEFAULT.visuals();
                            self.servers_ui(ui, true);
                        });
                    if self.can_browse_channels() {
                        let channel_panel = egui::Frame::new()
                            .fill(self.palette.window_fill())
                            .stroke(egui::Stroke::new(1.0_f32, self.palette.outline()))
                            .inner_margin(egui::Margin::symmetric(10, 12));
                        egui::SidePanel::left("channel-list")
                            .resizable(false)
                            .exact_width(CHANNEL_WIDTH)
                            .frame(channel_panel)
                            .show(ctx, |ui| {
                                self.channels_ui(ui);
                            });
                    }
                } else {
                    egui::TopBottomPanel::top("navigation")
                        .frame(
                            egui::Frame::new()
                                .fill(self.palette.window_fill())
                                .inner_margin(egui::Margin::symmetric(gutter, 7)),
                        )
                        .show(ctx, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                self.navigation.picker(ui, Chooser::Servers);
                                if self.can_browse_channels() {
                                    self.navigation.picker(ui, Chooser::Channels);
                                }
                                if ui.button("Settings").clicked() {
                                    self.toggle_settings();
                                }
                            });
                        });
                }
            }
        }
        let central = egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .inner_margin(egui::Margin::symmetric(gutter, 10)),
            )
            .show(ctx, |ui| {
                let bounds = ui.max_rect();
                if let Some(command) = self.ui(ui) {
                    self.send(command, ctx);
                }
                bounds
            })
            .inner;
        if let Some(chooser) = self.navigation.chooser
            && matches!(self.screen, Screen::Ready)
            && !wide
        {
            self.chooser_ui(ctx, central, chooser);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum JoinMode {
    #[default]
    Join,
    SignIn,
    ResetPassword,
}

#[derive(Clone, Copy)]
enum UpgradeField {
    Username,
    Password,
}

struct UpgradeForm {
    origin: Origin,
    username: String,
    password: String,
    error: Option<String>,
    focus: Option<UpgradeField>,
}

enum Field {
    Origin,
    Invite,
    DisplayName,
    Username,
    ResetToken,
    Password,
    Submit,
}

#[derive(Default)]
struct JoinForm {
    mode: JoinMode,
    origin: String,
    invite: String,
    display_name: String,
    username: String,
    reset_token: String,
    password: String,
    error: Option<&'static str>,
    focus: Option<Field>,
}

impl JoinForm {
    fn ui(&mut self, ui: &mut Ui) -> Option<Command> {
        let joining = self.mode == JoinMode::Join;
        let resetting = self.mode == JoinMode::ResetPassword;
        ui.heading(match self.mode {
            JoinMode::Join => "Join a server",
            JoinMode::SignIn => "Sign in",
            JoinMode::ResetPassword => "Reset password",
        });
        ui.label(match self.mode {
            JoinMode::Join => "Use the server address and invite code from your host.",
            JoinMode::SignIn => "Use your username and password for this server.",
            JoinMode::ResetPassword => {
                "Use your username, reset token from your administrator, and a new password."
            }
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .selectable_label(!joining && !resetting, "Sign in")
                .clicked()
            {
                self.mode = JoinMode::SignIn;
                self.error = None;
            }
            if ui
                .selectable_label(joining, "Join with an invite")
                .clicked()
            {
                self.mode = JoinMode::Join;
                self.error = None;
            }
            if ui.selectable_label(resetting, "Reset password").clicked() {
                self.mode = JoinMode::ResetPassword;
                self.error = None;
            }
        });
        ui.add_space(8.0);
        let origin = field(
            ui,
            "Server address",
            TextEdit::singleline(&mut self.origin).hint_text("https://voice.example.com"),
        );
        let invite = joining.then(|| {
            field(
                ui,
                "Invite code",
                TextEdit::singleline(&mut self.invite).password(true),
            )
        });
        let display_name = joining.then(|| {
            field(
                ui,
                "Display name",
                TextEdit::singleline(&mut self.display_name),
            )
        });
        let username = field(ui, "Username", TextEdit::singleline(&mut self.username));
        let reset_token = resetting.then(|| {
            field(
                ui,
                "Reset token",
                TextEdit::singleline(&mut self.reset_token).password(true),
            )
        });
        let password = field(
            ui,
            if resetting {
                "New password"
            } else {
                "Password"
            },
            TextEdit::singleline(&mut self.password).password(true),
        );
        ui.add_space(8.0);
        if let Some(error) = self.error {
            warning(ui, error);
        }
        let submit = ui.button(match self.mode {
            JoinMode::Join => "Join server",
            JoinMode::SignIn => "Sign in",
            JoinMode::ResetPassword => "Reset password",
        });
        if let Some(focus) = self.focus.take() {
            match focus {
                Field::Origin => origin.request_focus(),
                Field::Invite => {
                    if let Some(invite) = &invite {
                        invite.request_focus();
                    }
                }
                Field::DisplayName => {
                    if let Some(display_name) = &display_name {
                        display_name.request_focus();
                    }
                }
                Field::Username => username.request_focus(),
                Field::ResetToken => {
                    if let Some(reset_token) = &reset_token {
                        reset_token.request_focus();
                    }
                }
                Field::Password => password.request_focus(),
                Field::Submit => submit.request_focus(),
            }
        }

        let entered_in_field = ui.input(|input| input.key_pressed(egui::Key::Enter))
            && (origin.lost_focus()
                || username.lost_focus()
                || password.lost_focus()
                || invite.as_ref().is_some_and(|field| field.lost_focus())
                || reset_token.as_ref().is_some_and(|field| field.lost_focus())
                || display_name
                    .as_ref()
                    .is_some_and(|field| field.lost_focus()));
        if !submit.clicked() && !entered_in_field {
            return None;
        }
        ui.ctx().request_repaint();
        let Some(origin) = Origin::parse(&self.origin) else {
            self.show_error(ORIGIN_ERROR, Field::Origin);
            return None;
        };
        if self.mode == JoinMode::ResetPassword {
            if self.username.trim().is_empty() {
                self.show_error("Enter a username.", Field::Username);
                return None;
            }
            if self.reset_token.trim().is_empty() {
                self.show_error(
                    "Enter the reset token from your administrator.",
                    Field::ResetToken,
                );
                return None;
            }
            if !(8..=128).contains(&self.password.chars().count()) {
                self.show_error(
                    "Use a password between 8 and 128 characters.",
                    Field::Password,
                );
                return None;
            }
            let reset_token = std::mem::take(&mut self.reset_token);
            return Some(Command::ResetPassword(
                origin,
                ResetPasswordRequest {
                    username: self.username.trim().to_owned(),
                    reset_token: reset_token.trim().to_owned(),
                    password: std::mem::take(&mut self.password),
                },
            ));
        }
        if self.mode == JoinMode::SignIn {
            if self.username.trim().is_empty() {
                self.show_error("Enter a username.", Field::Username);
                return None;
            }
            if self.password.is_empty() {
                self.show_error("Enter your password.", Field::Password);
                return None;
            }
            return Some(Command::SignIn(
                origin,
                SignInRequest {
                    username: self.username.trim().to_owned(),
                    password: std::mem::take(&mut self.password),
                },
            ));
        }
        if self.invite.trim().is_empty() {
            self.show_error("Enter an invite code from your host.", Field::Invite);
            return None;
        }
        if self.display_name.trim().is_empty() {
            self.show_error("Enter a display name.", Field::DisplayName);
            return None;
        }
        if self.username.trim().is_empty() {
            self.show_error("Enter a username.", Field::Username);
            return None;
        }
        if !(8..=128).contains(&self.password.chars().count()) {
            self.show_error(
                "Use a password between 8 and 128 characters.",
                Field::Password,
            );
            return None;
        }
        Some(Command::Join(
            origin,
            JoinRequest {
                invite: std::mem::take(&mut self.invite),
                display_name: std::mem::take(&mut self.display_name),
                username: self.username.trim().to_owned(),
                password: std::mem::take(&mut self.password),
            },
        ))
    }

    fn show_error(&mut self, message: &'static str, focus: Field) {
        self.error = Some(message);
        self.focus = Some(focus);
    }
}

fn field(ui: &mut Ui, name: &str, edit: TextEdit<'_>) -> Response {
    let label = ui.label(name);
    ui.add(edit.desired_width(ui.available_width()))
        .labelled_by(label.id)
}

fn warning(ui: &mut Ui, message: &str) {
    ui.colored_label(ui.visuals().error_fg_color, message);
}

fn loading(ui: &mut Ui, message: &str) {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(message);
    });
}

#[cfg(test)]
mod theme_tests {
    use super::*;

    fn theme(
        accent: &str,
        background: &str,
        surface: &str,
        text: &str,
    ) -> voice_protocol::ServerTheme {
        voice_protocol::ServerTheme {
            accent: accent.to_owned(),
            background: background.to_owned(),
            surface: surface.to_owned(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn hex_parsing() {
        assert_eq!(
            parse_hex_color("#FF8800"),
            Some(Color32::from_rgb(255, 136, 0))
        );
        assert_eq!(
            parse_hex_color("#ff8800"),
            Some(Color32::from_rgb(255, 136, 0))
        );
        assert_eq!(parse_hex_color("ff8800"), None);
        assert_eq!(parse_hex_color("#ff880"), None);
        assert_eq!(parse_hex_color("#gggggg"), None);
        assert_eq!(parse_hex_color(""), None);
        // Non-ASCII 6-byte payloads must not panic on slicing.
        assert_eq!(parse_hex_color("#ééé"), None);
        assert_eq!(parse_hex_color("#aééa"), None);
    }

    #[test]
    fn selection_fill_guards_text_contrast() {
        // Accent identical to text with a light surface: the naive mix
        // lands within 3:1 of the text color, so the guard falls back
        // to the surface color itself.
        let palette = Palette {
            accent: Color32::from_rgb(238, 238, 238),
            background: Color32::from_rgb(16, 16, 16),
            surface: Color32::from_rgb(180, 180, 180),
            text: Color32::from_rgb(238, 238, 238),
        };
        assert_eq!(palette.selection_fill(), palette.surface);
        // Default palette: text on selection and accent on surface are strong.
        let default = Palette::DEFAULT;
        assert!(contrast_ratio(default.text, default.selection_fill()) >= 4.5);
        assert!(contrast_ratio(default.accent, default.surface) >= 3.0);
    }

    #[test]
    fn contrast_known_values() {
        let black = Color32::from_rgb(0, 0, 0);
        let white = Color32::from_rgb(255, 255, 255);
        assert!((contrast_ratio(black, white) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(white, black) - 21.0).abs() < 0.01);
        assert!((contrast_ratio(white, white) - 1.0).abs() < 0.01);
        // WCAG reference: #767676 on white is 4.54:1.
        let grey = Color32::from_rgb(0x76, 0x76, 0x76);
        assert!((contrast_ratio(grey, white) - 4.54).abs() < 0.02);
    }

    #[test]
    fn valid_theme_maps_to_palette() {
        let palette = resolve_palette(Some(&theme("#FF8800", "#101010", "#202020", "#EEEEEE")));
        assert_eq!(palette.accent, Color32::from_rgb(255, 136, 0));
        assert_eq!(palette.background, Color32::from_rgb(16, 16, 16));
        assert_eq!(palette.surface, Color32::from_rgb(32, 32, 32));
        assert_eq!(palette.text, Color32::from_rgb(238, 238, 238));
        assert_eq!(resolve_palette(None), Palette::DEFAULT);
    }

    #[test]
    fn low_contrast_theme_is_discarded_wholesale() {
        // Text too close to background.
        assert_eq!(
            resolve_palette(Some(&theme("#FF8800", "#888888", "#202020", "#777777"))),
            Palette::DEFAULT
        );
        // Text fine on background but too close to surface.
        assert_eq!(
            resolve_palette(Some(&theme("#FF8800", "#101010", "#DDDDDD", "#EEEEEE"))),
            Palette::DEFAULT
        );
        // Unparsable color discards everything.
        assert_eq!(
            resolve_palette(Some(&theme("orange", "#101010", "#202020", "#EEEEEE"))),
            Palette::DEFAULT
        );
    }

    #[test]
    fn contrast_boundary_at_three_to_one() {
        // On white: #949494 is just above 3:1, #969696 just below.
        let above = resolve_palette(Some(&theme("#0000FF", "#FFFFFF", "#FFFFFF", "#949494")));
        assert_eq!(above.text, Color32::from_rgb(0x94, 0x94, 0x94));
        let below = resolve_palette(Some(&theme("#0000FF", "#FFFFFF", "#FFFFFF", "#969696")));
        assert_eq!(below, Palette::DEFAULT);
    }

    #[test]
    fn derived_shades_stay_between_endpoints() {
        let palette = Palette::DEFAULT;
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 0.0), Color32::BLACK);
        assert_eq!(mix(Color32::BLACK, Color32::WHITE, 1.0), Color32::WHITE);
        assert_eq!(
            mix(
                Color32::from_rgb(0, 0, 0),
                Color32::from_rgb(100, 200, 50),
                0.5
            ),
            Color32::from_rgb(50, 100, 25)
        );
        // Default derivations are ordered dark-to-light for the dark theme.
        let luminance = |c: Color32| relative_luminance(c);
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

    #[test]
    fn visuals_use_palette_colors() {
        let palette = resolve_palette(Some(&theme("#FF8800", "#101010", "#202020", "#EEEEEE")));
        let visuals = palette.visuals();
        assert_eq!(visuals.panel_fill, palette.surface);
        assert_eq!(visuals.window_fill, palette.window_fill());
        assert_eq!(visuals.extreme_bg_color, palette.extreme_bg());
        assert_eq!(visuals.override_text_color, Some(palette.text));
        assert_eq!(visuals.selection.bg_fill, palette.selection_fill());
        assert_eq!(visuals.selection.stroke.color, palette.accent);
        assert_eq!(visuals.hyperlink_color, palette.accent);
    }
}
