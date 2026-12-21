use eframe::egui::{self, Ui};
use uuid::Uuid;

use crate::{api::Origin, chat::VoiceChannel, voice, warning, worker::Command};

#[derive(Default)]
pub struct VoiceBar {
    active: Option<Call>,
    notice: Option<(Origin, voice::End)>,
}

struct Call {
    id: Uuid,
    origin: Origin,
    generation: u64,
    server_name: String,
    channel: VoiceChannel,
    connected: bool,
    muted: bool,
}

impl VoiceBar {
    pub fn join(
        &mut self,
        origin: Origin,
        generation: u64,
        server_name: String,
        channel: VoiceChannel,
    ) -> Command {
        let id = Uuid::new_v4();
        let channel_id = channel.id.clone();
        self.active = Some(Call {
            id,
            origin: origin.clone(),
            generation,
            server_name,
            channel,
            connected: false,
            muted: true,
        });
        self.notice = None;
        Command::Voice(origin, generation, voice::Command::Join { id, channel_id })
    }

    pub fn target(&self) -> Option<(&Origin, &str)> {
        self.active
            .as_ref()
            .map(|call| (&call.origin, call.channel.id.as_str()))
    }

    pub fn update(&mut self, id: Uuid, update: voice::Update) {
        let Some(call) = self.active.as_mut().filter(|call| call.id == id) else {
            return;
        };
        match update {
            voice::Update::Connected => call.connected = true,
            voice::Update::Ended(end) => {
                self.notice = self.active.take().map(|call| (call.origin, end));
            }
        }
    }

    pub fn membership_ended(&mut self, origin: &Origin) {
        if self
            .active
            .as_ref()
            .is_some_and(|call| &call.origin == origin)
        {
            self.active = None;
        }
    }

    pub fn ui(&mut self, ui: &mut Ui, channel_name: Option<&str>) -> Option<Command> {
        let Some(call) = &mut self.active else {
            match &self.notice {
                Some((origin, voice::End::Unavailable(message))) => {
                    ui.strong("Voice unavailable");
                    ui.label(origin.as_str().trim_end_matches('/'));
                    warning(ui, message);
                }
                Some((origin, voice::End::Server(message))) => {
                    ui.strong("Voice session ended");
                    ui.label(origin.as_str().trim_end_matches('/'));
                    warning(ui, message);
                }
                _ => {
                    ui.label("Not in a voice channel");
                }
            }
            return None;
        };
        ui.horizontal_wrapped(|ui| {
            ui.strong(if call.connected {
                "Voice connected"
            } else {
                "Joining voice…"
            });
            let channel_name = channel_name.unwrap_or(&call.channel.name);
            ui.label(format!("{} / {channel_name}", call.server_name));
            ui.label(call.origin.as_str().trim_end_matches('/'));
        });
        let action = ui
            .horizontal_wrapped(|ui| {
                let (status, control) = if call.muted {
                    ("Microphone muted", "Unmute microphone")
                } else {
                    ("Microphone unmuted", "Mute microphone")
                };
                ui.label(status);
                let mute = ui
                    .add_enabled(call.connected, egui::Button::new(control))
                    .clicked();
                if ui.button("Leave voice").clicked() {
                    return Some(voice::Command::Leave { id: call.id });
                }
                if mute {
                    call.muted = !call.muted;
                    return Some(voice::Command::SetMuted {
                        id: call.id,
                        muted: call.muted,
                    });
                }
                None
            })
            .inner?;
        let leaving = matches!(action, voice::Command::Leave { .. });
        let command = Command::Voice(call.origin.clone(), call.generation, action);
        if leaving {
            self.active = None;
            self.notice = None;
        }
        Some(command)
    }
}
