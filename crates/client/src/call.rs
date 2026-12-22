use eframe::egui::{self, Ui};
use uuid::Uuid;

use crate::{api::Origin, chat::VoiceChannel, voice, warning, worker::Command};

#[derive(Default)]
pub struct VoiceBar {
    active: Option<Call>,
    notice: Option<(Origin, voice::End)>,
}

pub(crate) struct Call {
    pub(crate) id: Uuid,
    pub(crate) origin: Origin,
    pub(crate) generation: u64,
    pub(crate) server_name: String,
    pub(crate) channel: VoiceChannel,
    pub(crate) connected: bool,
    pub(crate) muted: bool,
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

    pub(crate) fn active(&self) -> Option<&Call> {
        self.active.as_ref()
    }

    pub(crate) fn notice(&self) -> Option<&(Origin, voice::End)> {
        self.notice.as_ref()
    }

    pub(crate) fn leave(&mut self) -> Option<Command> {
        let call = self.active.take()?;
        self.notice = None;
        Some(Command::Voice(
            call.origin,
            call.generation,
            voice::Command::Leave { id: call.id },
        ))
    }

    pub(crate) fn toggle_mute(&mut self) -> Option<Command> {
        let call = self.active.as_mut().filter(|call| call.connected)?;
        call.muted = !call.muted;
        Some(Command::Voice(
            call.origin.clone(),
            call.generation,
            voice::Command::SetMuted {
                id: call.id,
                muted: call.muted,
            },
        ))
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

    pub fn ui(
        &mut self,
        ui: &mut Ui,
        channel_name: Option<&str>,
        selected_server: Option<&Origin>,
    ) -> Option<Command> {
        let Some(call) = &self.active else {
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
        let channel_name = channel_name.unwrap_or(&call.channel.name);
        let address = call.origin.as_str().trim_end_matches('/');
        let other_server = selected_server.is_some_and(|origin| origin != &call.origin);
        let (mute_clicked, leave_clicked) = if ui.available_width() >= 680.0 {
            let mut clicks = (false, false);
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    call_info(
                        ui,
                        call.connected,
                        &call.server_name,
                        channel_name,
                        address,
                        call.muted,
                        other_server,
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    clicks = call_controls(ui, call.connected, call.muted, true);
                });
            });
            clicks
        } else {
            let mut clicks = (false, false);
            ui.horizontal_wrapped(|ui| {
                ui.vertical(|ui| {
                    call_info(
                        ui,
                        call.connected,
                        &call.server_name,
                        channel_name,
                        address,
                        call.muted,
                        other_server,
                    );
                });
                clicks = call_controls(ui, call.connected, call.muted, false);
            });
            clicks
        };
        if leave_clicked {
            let id = call.id;
            let command = Command::Voice(
                call.origin.clone(),
                call.generation,
                voice::Command::Leave { id },
            );
            self.active = None;
            self.notice = None;
            return Some(command);
        }
        if mute_clicked {
            let call = self.active.as_mut().expect("active call exists");
            call.muted = !call.muted;
            return Some(Command::Voice(
                call.origin.clone(),
                call.generation,
                voice::Command::SetMuted {
                    id: call.id,
                    muted: call.muted,
                },
            ));
        }
        None
    }
}

fn call_info(
    ui: &mut Ui,
    connected: bool,
    server_name: &str,
    channel_name: &str,
    address: &str,
    muted: bool,
    other_server: bool,
) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            egui::RichText::new(if connected {
                "VOICE CONNECTED"
            } else {
                "JOINING VOICE…"
            })
            .strong()
            .size(11.0)
            .color(egui::Color32::from_rgb(34, 150, 84)),
        );
        ui.strong(format!("{server_name} / {channel_name}"));
    });
    let mic = if muted {
        "Microphone muted"
    } else {
        "Microphone unmuted"
    };
    let mut line = format!("{address} · {mic}");
    if other_server {
        line.push_str(" · Other server");
    }
    ui.small(line);
}

fn call_controls(ui: &mut Ui, connected: bool, muted: bool, leave_first: bool) -> (bool, bool) {
    let control = if muted {
        "Unmute microphone"
    } else {
        "Mute microphone"
    };
    let leave = |ui: &mut Ui| {
        ui.add(egui::Button::new("Leave voice").fill(crate::mix(
            ui.visuals().error_fg_color,
            egui::Color32::BLACK,
            0.5,
        )))
        .clicked()
    };
    let mute = |ui: &mut Ui| {
        ui.add_enabled(connected, egui::Button::new(control))
            .clicked()
    };
    if leave_first {
        let leave_clicked = leave(ui);
        let mute_clicked = mute(ui);
        (mute_clicked, leave_clicked)
    } else {
        let mute_clicked = mute(ui);
        let leave_clicked = leave(ui);
        (mute_clicked, leave_clicked)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Origin;

    fn bar() -> (VoiceBar, Origin) {
        let origin: Origin = Origin::parse("https://localhost:8443/").unwrap();
        (VoiceBar::default(), origin)
    }

    fn channel() -> VoiceChannel {
        VoiceChannel {
            id: "voice-1".into(),
            name: "Lobby".into(),
        }
    }

    #[test]
    fn join_then_leave_round_trip() {
        let (mut bar, origin) = bar();
        let command = bar.join(origin.clone(), 7, "Voice Local".into(), channel());
        assert!(matches!(
            command,
            Command::Voice(ref o, 7, voice::Command::Join { ref channel_id, .. })
                if o == &origin && channel_id == "voice-1"
        ));
        assert!(
            bar.target()
                .is_some_and(|(o, id)| o == &origin && id == "voice-1")
        );
        let leave = bar.leave().expect("leave command");
        assert!(matches!(
            leave,
            Command::Voice(_, 7, voice::Command::Leave { .. })
        ));
        assert!(bar.target().is_none());
        assert!(bar.leave().is_none());
    }

    #[test]
    fn mute_toggle_requires_connection() {
        let (mut bar, origin) = bar();
        let command = bar.join(origin.clone(), 3, "Srv".into(), channel());
        let id = match command {
            Command::Voice(_, _, voice::Command::Join { id, .. }) => id,
            _ => unreachable!(),
        };
        // Not connected yet: toggle is a no-op (egui disables the button).
        assert!(bar.toggle_mute().is_none());
        bar.update(id, voice::Update::Connected);
        let toggle = bar.toggle_mute().expect("mute command");
        assert!(matches!(
            toggle,
            Command::Voice(_, 3, voice::Command::SetMuted { muted: false, .. })
        ));
        assert!(bar.active().is_some_and(|call| !call.muted));
    }

    #[test]
    fn ended_notice_clears_active() {
        let (mut bar, origin) = bar();
        let command = bar.join(origin.clone(), 1, "Srv".into(), channel());
        let id = match command {
            Command::Voice(_, _, voice::Command::Join { id, .. }) => id,
            _ => unreachable!(),
        };
        bar.update(id, voice::Update::Ended(voice::End::Left));
        assert!(bar.active().is_none());
        assert!(bar.notice().is_some());
    }
}
