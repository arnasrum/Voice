use uuid::Uuid;

use crate::{api::Origin, voice, worker::Command};

#[derive(Clone)]
pub struct VoiceChannel {
    pub id: String,
    pub name: String,
}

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
        // Not connected yet: toggle is a no-op.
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
