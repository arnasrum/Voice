use uuid::Uuid;

use crate::{api::Origin, audio::CaptureMode, voice, worker::Command};

#[derive(Clone)]
pub struct VoiceChannel {
    pub id: String,
    pub name: String,
}

#[derive(Default)]
pub struct VoiceBar {
    active: Option<Call>,
    notice: Option<VoiceNotice>,
    push_to_talk: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Microphone {
    Muted,
    PushToTalkIdle,
    PushToTalkLive,
    Open,
}

#[derive(Default, PartialEq, Eq)]
enum TalkKey {
    #[default]
    Released,
    Blocked,
    Held,
}

pub(crate) struct VoiceNotice {
    pub(crate) origin: Origin,
    pub(crate) generation: u64,
    pub(crate) server_name: String,
    pub(crate) channel: VoiceChannel,
    pub(crate) member_id: Option<Uuid>,
    pub(crate) end: voice::End,
}

pub(crate) struct Call {
    pub(crate) id: Uuid,
    pub(crate) origin: Origin,
    pub(crate) generation: u64,
    pub(crate) server_name: String,
    pub(crate) channel: VoiceChannel,
    pub(crate) member_id: Option<Uuid>,
    pub(crate) connected: bool,
    manual_mute: bool,
    talk_key: TalkKey,
    pub(crate) deafened: bool,
    pub(crate) microphone_error: Option<String>,
    pub(crate) screen: voice::ScreenView,
    pub(crate) screen_task: Option<gpui::Task<()>>,
    pub(crate) camera: voice::CameraView,
    pub(crate) camera_task: Option<gpui::Task<()>>,
    pub(crate) camera_quality: crate::camera_capture::CameraQuality,
    pub(crate) e2ee: voice::E2eeView,
    pub(crate) e2ee_task: Option<gpui::Task<()>>,
}

impl Call {
    pub(crate) fn owns_screen_share(&self) -> bool {
        self.screen.sharing
            || self.screen.share.as_ref().is_some_and(|share| {
                self.member_id
                    .zip(share.member_id.parse::<Uuid>().ok())
                    .is_some_and(|(own, sharer)| own == sharer)
            })
    }

    fn microphone(&self, push_to_talk: bool) -> Microphone {
        if self.manual_mute {
            Microphone::Muted
        } else if !push_to_talk {
            Microphone::Open
        } else if self.talk_key == TalkKey::Held {
            Microphone::PushToTalkLive
        } else {
            Microphone::PushToTalkIdle
        }
    }

    fn capture_command(&self, push_to_talk: bool) -> Command {
        let mode = match self.microphone(push_to_talk) {
            Microphone::Muted => CaptureMode::Off,
            Microphone::PushToTalkIdle => CaptureMode::Armed,
            Microphone::PushToTalkLive | Microphone::Open => CaptureMode::Sending,
        };
        Command::Voice(
            self.origin.clone(),
            self.generation,
            voice::Command::SetCapture { id: self.id, mode },
        )
    }
}

impl VoiceBar {
    pub(crate) fn new(push_to_talk: bool) -> Self {
        Self {
            push_to_talk,
            ..Self::default()
        }
    }

    #[cfg(test)]
    pub fn join(
        &mut self,
        origin: Origin,
        generation: u64,
        server_name: String,
        channel: VoiceChannel,
    ) -> Command {
        self.join_as(origin, generation, server_name, channel, None)
    }

    pub fn join_as(
        &mut self,
        origin: Origin,
        generation: u64,
        server_name: String,
        channel: VoiceChannel,
        member_id: Option<Uuid>,
    ) -> Command {
        let id = Uuid::new_v4();
        let channel_id = channel.id.clone();
        self.active = Some(Call {
            id,
            origin: origin.clone(),
            generation,
            server_name,
            channel,
            member_id,
            connected: false,
            manual_mute: true,
            microphone_error: None,
            talk_key: TalkKey::Released,
            deafened: false,
            screen: voice::ScreenView::default(),
            screen_task: None,
            camera: voice::CameraView::default(),
            camera_task: None,
            camera_quality: crate::camera_capture::CameraQuality::default(),
            e2ee: voice::E2eeView::default(),
            e2ee_task: None,
        });
        self.notice = None;
        Command::Voice(
            origin,
            generation,
            voice::Command::Join {
                id,
                channel_id,
                member_id,
            },
        )
    }

    pub(crate) fn active(&self) -> Option<&Call> {
        self.active.as_ref()
    }

    pub(crate) fn active_mut(&mut self) -> Option<&mut Call> {
        self.active.as_mut()
    }

    pub(crate) fn notice(&self) -> Option<&VoiceNotice> {
        self.notice.as_ref()
    }

    pub(crate) fn rejoin(&mut self, generation: u64) -> Option<Command> {
        let notice = self.notice.take()?;
        Some(self.join_as(
            notice.origin,
            generation,
            notice.server_name,
            notice.channel,
            notice.member_id,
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

    pub(crate) fn microphone(&self) -> Microphone {
        self.active
            .as_ref()
            .map_or(Microphone::Muted, |call| call.microphone(self.push_to_talk))
    }

    pub(crate) fn toggle_mute(&mut self) -> Option<Command> {
        let call = self.active.as_mut().filter(|call| call.connected)?;
        call.manual_mute = !call.manual_mute;
        Some(call.capture_command(self.push_to_talk))
    }

    /// Changing the mode or rebinding the key invalidates a held key.
    pub(crate) fn configure_push_to_talk(&mut self, enabled: bool) -> Option<Command> {
        self.push_to_talk = enabled;
        let call = self.active.as_mut().filter(|call| call.connected)?;
        call.talk_key = TalkKey::Released;
        Some(call.capture_command(enabled))
    }

    /// Returns whether the binding consumed the key, plus any command to send.
    pub(crate) fn push_to_talk_key(&mut self, pressed: bool) -> (bool, Option<Command>) {
        let Some(call) = self
            .active
            .as_mut()
            .filter(|call| call.connected && self.push_to_talk)
        else {
            return (false, None);
        };
        match (pressed, &call.talk_key) {
            (true, TalkKey::Released) if call.manual_mute => {
                // Unmuting mid-hold must not start transmitting.
                call.talk_key = TalkKey::Blocked;
                (true, None)
            }
            (true, TalkKey::Released) => {
                call.talk_key = TalkKey::Held;
                (true, Some(call.capture_command(self.push_to_talk)))
            }
            (false, TalkKey::Blocked | TalkKey::Held) => {
                call.talk_key = TalkKey::Released;
                (true, Some(call.capture_command(self.push_to_talk)))
            }
            _ => (false, None),
        }
    }

    pub(crate) fn cancel_push_to_talk(&mut self) -> Option<Command> {
        let call = self.active.as_mut()?;
        let was_held = std::mem::take(&mut call.talk_key) == TalkKey::Held;
        was_held.then(|| call.capture_command(self.push_to_talk))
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

    pub(crate) fn update(&mut self, id: Uuid, update: voice::Update) -> Option<Command> {
        let call = self.active.as_mut().filter(|call| call.id == id)?;
        match update {
            voice::Update::Connected => {
                call.connected = true;
                Some(call.capture_command(self.push_to_talk))
            }
            voice::Update::MicrophoneError(error) => {
                call.microphone_error = error;
                None
            }
            voice::Update::Screen(_) | voice::Update::Camera(_) | voice::Update::E2ee(_) => None,
            voice::Update::Ended(end) => {
                self.notice = self.active.take().map(|call| VoiceNotice {
                    origin: call.origin,
                    generation: call.generation,
                    server_name: call.server_name,
                    channel: call.channel,
                    member_id: call.member_id,
                    end,
                });
                None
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

    fn join_id(command: Command) -> Uuid {
        match command {
            Command::Voice(_, _, voice::Command::Join { id, .. }) => id,
            _ => panic!("expected join command"),
        }
    }

    fn expect_capture(command: Option<Command>, id: Uuid, mode: CaptureMode) {
        assert!(matches!(
            command,
            Some(Command::Voice(_, _, voice::Command::SetCapture { id: target, mode: value }))
                if target == id && value == mode
        ));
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
        let id = join_id(bar.join(origin, 3, "Srv".into(), channel()));
        assert!(bar.toggle_mute().is_none());
        expect_capture(
            bar.update(id, voice::Update::Connected),
            id,
            CaptureMode::Off,
        );
        let toggle = bar.toggle_mute().expect("mute command");
        assert!(matches!(
            toggle,
            Command::Voice(
                _,
                3,
                voice::Command::SetCapture {
                    mode: CaptureMode::Sending,
                    ..
                }
            )
        ));
        assert_eq!(bar.microphone(), Microphone::Open);
    }

    #[test]
    fn ended_notice_clears_active() {
        let (mut bar, origin) = bar();
        let id = join_id(bar.join(origin, 1, "Srv".into(), channel()));
        assert!(
            bar.update(id, voice::Update::Ended(voice::End::Left))
                .is_none()
        );
        assert!(bar.active().is_none());
        assert!(bar.notice().is_some());
    }

    #[test]
    fn deafen_and_mute_preserve_each_others_state() {
        let (mut bar, origin) = bar();
        let id = join_id(bar.join(origin, 2, "Srv".into(), channel()));
        expect_capture(
            bar.update(id, voice::Update::Connected),
            id,
            CaptureMode::Off,
        );
        assert!(bar.toggle_deafen().is_some());
        assert!(bar.active().unwrap().deafened);
        assert_eq!(bar.microphone(), Microphone::Muted);
        expect_capture(bar.toggle_mute(), id, CaptureMode::Sending);
        assert!(bar.active().unwrap().deafened);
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
        assert!(!bar.active().unwrap().deafened);
        assert_eq!(bar.microphone(), Microphone::Open);
    }

    #[test]
    fn push_to_talk_press_while_muted_requires_a_new_press_after_unmuting() {
        let (mut bar, origin) = bar();
        let _ = bar.configure_push_to_talk(true);
        let id = join_id(bar.join(origin, 4, "Srv".into(), channel()));
        expect_capture(
            bar.update(id, voice::Update::Connected),
            id,
            CaptureMode::Off,
        );
        let (consumed, command) = bar.push_to_talk_key(true);
        assert!(consumed && command.is_none());
        assert_eq!(bar.microphone(), Microphone::Muted);

        expect_capture(bar.toggle_mute(), id, CaptureMode::Armed);
        assert_eq!(bar.microphone(), Microphone::PushToTalkIdle);
        let (consumed, command) = bar.push_to_talk_key(true);
        assert!(!consumed && command.is_none());
        expect_capture(bar.push_to_talk_key(false).1, id, CaptureMode::Armed);
        expect_capture(bar.push_to_talk_key(true).1, id, CaptureMode::Sending);
        assert_eq!(bar.microphone(), Microphone::PushToTalkLive);
        expect_capture(bar.cancel_push_to_talk(), id, CaptureMode::Armed);
        assert_eq!(bar.microphone(), Microphone::PushToTalkIdle);
    }

    #[test]
    fn replacing_a_session_discards_the_old_hold_and_ignores_stale_updates() {
        let (mut bar, origin) = bar();
        let _ = bar.configure_push_to_talk(true);
        let old = join_id(bar.join(origin.clone(), 4, "Srv".into(), channel()));
        expect_capture(
            bar.update(old, voice::Update::Connected),
            old,
            CaptureMode::Off,
        );
        expect_capture(bar.toggle_mute(), old, CaptureMode::Armed);
        expect_capture(bar.push_to_talk_key(true).1, old, CaptureMode::Sending);

        let new = join_id(bar.join(origin, 4, "Srv".into(), channel()));
        expect_capture(
            bar.update(new, voice::Update::Connected),
            new,
            CaptureMode::Off,
        );
        assert!(bar.update(old, voice::Update::Connected).is_none());
        assert!(
            bar.update(old, voice::Update::Ended(voice::End::Left))
                .is_none()
        );
        assert!(bar.notice().is_none());
        assert_eq!(bar.microphone(), Microphone::Muted);
        expect_capture(bar.toggle_mute(), new, CaptureMode::Armed);
        assert_eq!(bar.microphone(), Microphone::PushToTalkIdle);
        assert!(bar.cancel_push_to_talk().is_none());
    }

    #[test]
    fn rebinding_a_held_key_mutes_until_the_new_key_is_pressed() {
        let (mut bar, origin) = bar();
        let _ = bar.configure_push_to_talk(true);
        let id = join_id(bar.join(origin, 4, "Srv".into(), channel()));
        expect_capture(
            bar.update(id, voice::Update::Connected),
            id,
            CaptureMode::Off,
        );
        expect_capture(bar.toggle_mute(), id, CaptureMode::Armed);
        expect_capture(bar.push_to_talk_key(true).1, id, CaptureMode::Sending);

        expect_capture(bar.configure_push_to_talk(true), id, CaptureMode::Armed);
        assert_eq!(bar.microphone(), Microphone::PushToTalkIdle);
        assert!(!bar.push_to_talk_key(false).0);
        expect_capture(bar.push_to_talk_key(true).1, id, CaptureMode::Sending);

        expect_capture(bar.configure_push_to_talk(false), id, CaptureMode::Sending);
        assert_eq!(bar.microphone(), Microphone::Open);
        assert!(!bar.push_to_talk_key(false).0);
    }

    #[test]
    fn rejoin_starts_a_new_muted_session_for_the_same_channel() {
        let (mut bar, origin) = bar();
        let id = join_id(bar.join(origin.clone(), 5, "Srv".into(), channel()));
        let _ = bar.update(
            id,
            voice::Update::Ended(voice::End::Unavailable("lost".into())),
        );
        let command = bar.rejoin(5).expect("rejoin command");
        assert!(matches!(
            command,
            Command::Voice(
                ref o,
                5,
                voice::Command::Join {
                    ref channel_id,
                    id: new_id,
                    ..
                },
            )
                if o == &origin && channel_id == "voice-1" && new_id != id
        ));
        assert_eq!(bar.microphone(), Microphone::Muted);
        assert!(!bar.active().unwrap().deafened);
    }
}
