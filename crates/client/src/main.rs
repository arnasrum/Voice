mod api;
mod audio;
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
    chat::Chat,
    profile::{Profile, ProfileError},
    worker::{Command, Reply, Worker},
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
    form: JoinForm,
}

enum Screen {
    Loading,
    ProfileProblem(ProfileError),
    Join,
    Joining,
    RestoreProblem(ApiError),
    Home(Chat),
    WorkerStopped,
}

impl Desktop {
    fn new(profile: Profile, ctx: &Context) -> std::io::Result<Self> {
        // Tungstenite traces the serialized upgrade request, including sensitive headers.
        log::set_max_level(log::max_level().min(log::LevelFilter::Debug));
        let mut app = Self {
            worker: Worker::start(profile, ctx.clone())?,
            screen: Screen::Loading,
            form: JoinForm::default(),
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

    fn with_chat(&mut self, f: impl FnOnce(&mut Chat, &mut dyn FnMut(Command))) {
        if let Screen::Home(chat) = &mut self.screen {
            let mut stopped = false;
            f(chat, &mut |command| {
                stopped |= self.worker.commands.send(command).is_err();
            });
            if stopped {
                self.screen = Screen::WorkerStopped;
            }
        }
    }

    fn apply_reply(&mut self, reply: Reply) {
        match reply {
            Reply::NewProfile => {
                self.form.focus = Some(Field::Origin);
                self.screen = Screen::Join;
            }
            Reply::ProfileReadFailed(error) => self.screen = Screen::ProfileProblem(error),
            Reply::Joined(home) => {
                self.form = JoinForm::default();
                self.screen = Screen::Home(Chat::new(home));
            }
            Reply::JoinFailed { request, error } => {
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
                self.screen = Screen::Join;
            }
            Reply::HomeLoaded(result) => {
                self.screen = match result {
                    Ok(home) => Screen::Home(Chat::new(home)),
                    Err(error) => Screen::RestoreProblem(error),
                };
            }
            Reply::Text(update) => self.with_chat(|chat, send| chat.update(update, send)),
            Reply::Voice { id, update } => self.with_chat(|chat, _| chat.update_voice(id, update)),
            Reply::NotJoined(origin) => {
                self.form.origin = origin;
                self.form
                    .show_error(ApiError::MembershipUnknown.message(), Field::Invite);
                self.screen = Screen::Join;
            }
            Reply::MembershipLost { origin, cleared } => {
                self.form.origin = origin.as_str().to_owned();
                self.form.clear_problem = !cleared;
                self.form
                    .show_error(ApiError::MembershipLost.message(), Field::Invite);
                self.screen = Screen::Join;
            }
        }
    }

    fn ui(&mut self, ui: &mut Ui) -> Option<Command> {
        match &mut self.screen {
            Screen::Loading => loading(ui, "Loading membership…"),
            Screen::ProfileProblem(error) => {
                ui.heading("Could not open this profile");
                warning(ui, error.message());
                if ui.button("Retry").clicked() {
                    self.screen = Screen::Loading;
                    return Some(Command::OpenProfile);
                }
            }
            Screen::Join => {
                if let Some(command) = egui::ScrollArea::vertical()
                    .show(ui, |ui| self.form.ui(ui))
                    .inner
                {
                    self.screen = Screen::Joining;
                    return Some(command);
                }
            }
            Screen::Joining => loading(ui, "Joining server…"),
            Screen::RestoreProblem(error) => {
                ui.heading("Could not load your membership");
                warning(ui, error.message());
                ui.label("Your membership is still saved on this installation.");
                if ui.button("Retry").clicked() {
                    self.screen = Screen::Loading;
                    return Some(Command::FetchHome);
                }
            }
            Screen::Home(_) => self.with_chat(|chat, send| chat.ui(ui, send)),
            Screen::WorkerStopped => {
                warning(ui, "Voice stopped working. Close and reopen the app.")
            }
        }
        None
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.receive(ctx);
        if matches!(self.screen, Screen::Home(_)) {
            egui::TopBottomPanel::bottom("voice-status").show(ctx, |ui| {
                self.with_chat(|chat, send| chat.voice_bar(ui, send))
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
    clear_problem: bool,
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
        if self.clear_problem {
            warning(
                ui,
                "Could not remove the old membership file. Check this profile’s permissions.",
            );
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
