mod api;
mod audio;
mod call;
mod chat;
mod profile;
mod text;
mod voice;
mod worker;

use std::{env, path::PathBuf, process::ExitCode, sync::mpsc::TryRecvError};

use eframe::egui::{self, Context, Response, TextEdit, Ui};
use voice_protocol::JoinRequest;

use crate::{
    api::{ApiError, ORIGIN_ERROR, Origin},
    call::VoiceBar,
    chat::Chat,
    profile::{Profile, ProfileError},
    worker::{Command, ReadyServer, Reply, Worker},
};

fn main() -> ExitCode {
    let directory = match profile_directory() {
        Ok(directory) => directory,
        Err(message) => {
            eprintln!("{message}");
            return ExitCode::FAILURE;
        }
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([640.0, 520.0])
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

fn profile_directory() -> Result<PathBuf, &'static str> {
    let mut args = env::args_os().skip(1);
    match args.next() {
        None => dirs::data_local_dir()
            .map(|directory| directory.join("voice"))
            .ok_or("Could not find your application data directory. Use --profile <directory>."),
        Some(flag) if flag == "--profile" => match args.next() {
            Some(path) if !path.is_empty() && args.next().is_none() => Ok(path.into()),
            _ => Err("Usage: voice-client [--profile <directory>]"),
        },
        _ => Err("Usage: voice-client [--profile <directory>]"),
    }
}

struct Desktop {
    worker: Worker,
    screen: Screen,
    servers: Vec<Server>,
    selected: Option<usize>,
    show_join: bool,
    joining: bool,
    form: JoinForm,
    voice: VoiceBar,
}

enum Screen {
    Loading,
    ProfileProblem(ProfileError),
    Ready,
    WorkerStopped,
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
}

impl Server {
    fn label(&self) -> std::borrow::Cow<'_, str> {
        let address = self.origin.as_str().trim_end_matches('/');
        match &self.state {
            ServerState::Home { chat, .. } => {
                let status = if chat.is_text_offline() {
                    " · Text offline"
                } else {
                    ""
                };
                format!("{} · {address}{status}", chat.server_name()).into()
            }
            ServerState::Unavailable(_) => format!("{address} · Offline").into(),
            _ => address.into(),
        }
    }
}

impl Desktop {
    fn new(profile: Profile, ctx: &Context) -> std::io::Result<Self> {
        // Tungstenite traces the serialized upgrade request, including sensitive headers.
        log::set_max_level(log::max_level().min(log::LevelFilter::Debug));
        let mut app = Self {
            worker: Worker::start(profile, ctx.clone())?,
            screen: Screen::Loading,
            servers: Vec::new(),
            selected: None,
            show_join: false,
            joining: false,
            form: JoinForm::default(),
            voice: VoiceBar::default(),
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
                Ok(reply) => self.apply_reply(reply),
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
            if !matches!(state, ServerState::Home { generation: current, .. } if *current == generation)
            {
                *state = ServerState::Home {
                    chat: Chat::new(home),
                    generation,
                };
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

    fn apply_reply(&mut self, reply: Reply) {
        match reply {
            Reply::ProfileOpened(origins) => {
                self.servers = origins
                    .into_iter()
                    .map(|origin| Server {
                        origin,
                        state: ServerState::Loading,
                    })
                    .collect();
                self.selected = (!self.servers.is_empty()).then_some(0);
                self.show_join = self.selected.is_none();
                self.form.focus = Some(Field::Origin);
                self.screen = Screen::Ready;
            }
            Reply::ProfileReadFailed(error) => self.screen = Screen::ProfileProblem(error),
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
                let focus = match error {
                    worker::JoinFailure::Api(ApiError::NameTaken) => Field::DisplayName,
                    worker::JoinFailure::Api(ApiError::InvalidInput | ApiError::InviteUnusable) => {
                        Field::Invite
                    }
                    _ => Field::Submit,
                };
                self.form.show_error(error.message(), focus);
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

    fn servers_ui(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!self.show_join, egui::Button::new("Add server"))
                .clicked()
            {
                self.show_join = true;
                if self.form.error.is_none() && !self.joining {
                    self.form.focus = Some(Field::Origin);
                }
            }
            egui::ScrollArea::horizontal()
                .id_salt("servers")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (index, server) in self.servers.iter().enumerate() {
                            let selected = !self.show_join && self.selected == Some(index);
                            if ui.selectable_label(selected, server.label()).clicked() {
                                self.selected = Some(index);
                                self.show_join = false;
                            }
                        }
                    });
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
                    .show(ui, |ui| self.form.ui(ui))
                    .inner
                {
                    self.joining = true;
                    return Some(command);
                }
            }
            Screen::Ready => return self.server_ui(ui),
            Screen::WorkerStopped => {
                warning(ui, "Voice stopped working. Close and reopen the app.")
            }
        }
        None
    }

    fn server_ui(&mut self, ui: &mut Ui) -> Option<Command> {
        let index = self.selected?;
        let Server { origin, state } = &mut self.servers[index];
        ui.label(origin.as_str().trim_end_matches('/'));
        match state {
            ServerState::Loading => loading(ui, "Loading membership…"),
            ServerState::Home { chat, generation } => {
                let active = self
                    .voice
                    .target()
                    .filter(|(owner, _)| *owner == origin)
                    .map(|(_, channel)| channel);
                let mut stopped = false;
                let join = ui
                    .push_id(origin.as_str(), |ui| {
                        chat.ui(ui, active, &mut |request| {
                            stopped |= self
                                .worker
                                .commands
                                .send(Command::Text(origin.clone(), *generation, request))
                                .is_err();
                        })
                    })
                    .inner;
                if stopped {
                    self.screen = Screen::WorkerStopped;
                } else if let Some(channel) = join {
                    return Some(self.voice.join(
                        origin.clone(),
                        *generation,
                        chat.server_name().to_owned(),
                        channel,
                    ));
                }
            }
            ServerState::Unavailable(error) => {
                ui.heading("Server unavailable");
                warning(ui, "Reconnecting automatically");
                ui.label(error.message());
                if ui.button("Retry now").clicked() {
                    return Some(Command::FetchHome(origin.clone()));
                }
            }
            ServerState::MembershipLost { cleared } => {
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
        }
        None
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

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.receive(ctx);
        if matches!(self.screen, Screen::Ready) {
            if !self.servers.is_empty() {
                egui::TopBottomPanel::top("server-list").show(ctx, |ui| self.servers_ui(ui));
            }
            egui::TopBottomPanel::bottom("voice-status").show(ctx, |ui| {
                let servers = &self.servers;
                let name = self.voice.target().and_then(|(origin, channel)| {
                    let server = servers.iter().find(|server| &server.origin == origin)?;
                    match &server.state {
                        ServerState::Home { chat, .. } => chat.channel_name(channel),
                        _ => None,
                    }
                });
                if let Some(command) = self.voice.ui(ui, name) {
                    self.send(command, ctx);
                }
            });
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            if let Some(command) = self.ui(ui) {
                self.send(command, ctx);
            }
        });
    }
}

enum Field {
    Origin,
    Invite,
    DisplayName,
    Submit,
}

#[derive(Default)]
struct JoinForm {
    origin: String,
    invite: String,
    display_name: String,
    error: Option<&'static str>,
    focus: Option<Field>,
}

impl JoinForm {
    fn ui(&mut self, ui: &mut Ui) -> Option<Command> {
        ui.heading("Join a server");
        ui.label("Use the server address and invite code from your host.");
        ui.add_space(8.0);
        let origin = field(
            ui,
            "Server address",
            TextEdit::singleline(&mut self.origin).hint_text("https://voice.example.com"),
        );
        let invite = field(
            ui,
            "Invite code",
            TextEdit::singleline(&mut self.invite).password(true),
        );
        let display_name = field(
            ui,
            "Display name",
            TextEdit::singleline(&mut self.display_name),
        );
        ui.add_space(8.0);
        if let Some(error) = self.error {
            warning(ui, error);
        }
        let submit = ui.button("Join server");
        if let Some(focus) = self.focus.take() {
            match focus {
                Field::Origin => &origin,
                Field::Invite => &invite,
                Field::DisplayName => &display_name,
                Field::Submit => &submit,
            }
            .request_focus();
        }

        let entered_in_field = ui.input(|input| input.key_pressed(egui::Key::Enter))
            && (origin.lost_focus() || invite.lost_focus() || display_name.lost_focus());
        if !submit.clicked() && !entered_in_field {
            return None;
        }
        ui.ctx().request_repaint();
        let Some(origin) = Origin::parse(&self.origin) else {
            self.show_error(ORIGIN_ERROR, Field::Origin);
            return None;
        };
        if self.invite.trim().is_empty() {
            self.show_error("Enter an invite code from your host.", Field::Invite);
            return None;
        }
        if self.display_name.trim().is_empty() {
            self.show_error("Enter a display name.", Field::DisplayName);
            return None;
        }
        Some(Command::Join(
            origin,
            JoinRequest {
                invite: std::mem::take(&mut self.invite),
                display_name: std::mem::take(&mut self.display_name),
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
