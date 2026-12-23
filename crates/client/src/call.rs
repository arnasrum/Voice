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
    notice: Option<VoiceNotice>,
}

pub(crate) struct VoiceNotice {
    pub(crate) origin: Origin,
    pub(crate) generation: u64,
    pub(crate) server_name: String,
    pub(crate) channel: VoiceChannel,
    pub(crate) end: voice::End,
}

pub(crate) struct Call {
    pub(crate) id: Uuid,
    pub(crate) origin: Origin,
    pub(crate) generation: u64,
    pub(crate) server_name: String,
    pub(crate) channel: VoiceChannel,
    pub(crate) connected: bool,
    pub(crate) muted: bool,
    pub(crate) deafened: bool,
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
            deafened: false,
        });
        self.notice = None;
        Command::Voice(origin, generation, voice::Command::Join { id, channel_id })
    }

    pub(crate) fn active(&self) -> Option<&Call> {
        self.active.as_ref()
    }

    pub(crate) fn notice(&self) -> Option<&VoiceNotice> {
        self.notice.as_ref()
    }

    pub(crate) fn rejoin(&mut self, generation: u64) -> Option<Command> {
        let notice = self.notice.take()?;
        Some(self.join(
            notice.origin,
            generation,
            notice.server_name,
            notice.channel,
        ))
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

    #[cfg(test)]
    pub(crate) fn toggle_mute(&mut self) -> Option<Command> {
        self.toggle_mute_state()?;
        let call = self.active.as_ref().filter(|call| call.connected)?;
        self.mute_command(call.muted)
    }

    pub(crate) fn toggle_mute_state(&mut self) -> Option<()> {
        let call = self.active.as_mut().filter(|call| call.connected)?;
        call.muted = !call.muted;
        Some(())
    }

    pub(crate) fn mute_command(&self, muted: bool) -> Option<Command> {
        let call = self.active.as_ref().filter(|call| call.connected)?;
        Some(Command::Voice(
            call.origin.clone(),
            call.generation,
            voice::Command::SetMuted { id: call.id, muted },
        ))
    }

    pub(crate) fn toggle_deafen(&mut self) -> Option<Command> {
        let call = self.active.as_mut().filter(|call| call.connected)?;
        call.deafened = !call.deafened;
        Some(Command::Voice(
            call.origin.clone(),
            call.generation,
            voice::Command::SetDeafened {
                id: call.id,
                deafened: call.deafened,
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
                self.notice = self.active.take().map(|call| VoiceNotice {
                    origin: call.origin,
                    generation: call.generation,
                    server_name: call.server_name,
                    channel: call.channel,
                    end,
                });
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
        if self
            .notice
            .as_ref()
            .is_some_and(|notice| &notice.origin == origin)
        {
            self.notice = None;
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

    #[test]
    fn deafen_and_mute_preserve_each_others_state() {
        let (mut bar, origin) = bar();
        let command = bar.join(origin, 2, "Srv".into(), channel());
        let id = match command {
            Command::Voice(_, _, voice::Command::Join { id, .. }) => id,
            _ => unreachable!(),
        };
        bar.update(id, voice::Update::Connected);
        assert!(bar.toggle_deafen().is_some());
        assert!(bar.active().is_some_and(|call| call.deafened && call.muted));
        assert!(bar.toggle_mute().is_some());
        assert!(
            bar.active()
                .is_some_and(|call| call.deafened && !call.muted)
        );
        let undeafen = bar.toggle_deafen().expect("undeafen command");
        assert!(matches!(
            undeafen,
            Command::Voice(
                _,
                2,
                voice::Command::SetDeafened {
                    deafened: false,
                    ..
                }
            )
        ));
        assert!(
            bar.active()
                .is_some_and(|call| !call.deafened && !call.muted)
        );
    }

    #[test]
    fn ptt_mute_command_does_not_change_manual_mute_state() {
        let (mut bar, origin) = bar();
        let command = bar.join(origin, 4, "Srv".into(), channel());
        let id = match command {
            Command::Voice(_, _, voice::Command::Join { id, .. }) => id,
            _ => unreachable!(),
        };
        bar.update(id, voice::Update::Connected);
        assert!(bar.active().is_some_and(|call| call.muted));
        let command = bar.mute_command(false).expect("mute command");
        assert!(matches!(
            command,
            Command::Voice(_, 4, voice::Command::SetMuted { muted: false, .. })
        ));
        assert!(bar.active().is_some_and(|call| call.muted));
    }

    #[test]
    fn rejoin_starts_a_new_muted_session_for_the_same_channel() {
        let (mut bar, origin) = bar();
        let command = bar.join(origin.clone(), 5, "Srv".into(), channel());
        let id = match command {
            Command::Voice(_, _, voice::Command::Join { id, .. }) => id,
            _ => unreachable!(),
        };
        bar.update(
            id,
            voice::Update::Ended(voice::End::Unavailable("lost".into())),
        );
        let command = bar.rejoin(5).expect("rejoin command");
        assert!(matches!(
            command,
            Command::Voice(ref o, 5, voice::Command::Join { ref channel_id, id: new_id })
                if o == &origin && channel_id == "voice-1" && new_id != id
        ));
        assert!(
            bar.active()
                .is_some_and(|call| call.muted && !call.deafened)
        );
    }
}
