use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;
use voice_protocol::ScreenShare;
use webrtc::rtp::packet::Packet;

use super::*;

pub(in crate::http::voice) struct Share {
    pub(in crate::http::voice) id: Uuid,
    pub(super) owner: Uuid,
    pub(in crate::http::voice) stopped: CancellationToken,
    pub(in crate::http::voice) packets: broadcast::Sender<Packet>,
    pub(in crate::http::voice) audio_packets: broadcast::Sender<Packet>,
    pub(in crate::http::voice) keyframe: Notify,
    pub(in crate::http::voice) audio: AtomicBool,
    changes: watch::Sender<()>,
    presence: broadcast::Sender<()>,
}

impl Share {
    pub(in crate::http::voice) fn stop(&self) {
        let was_active = !self.stopped.is_cancelled();
        self.stopped.cancel();
        self.changes.send_replace(());
        if was_active {
            publish(&self.presence);
        }
    }
}

const NOT_ACTIVE: &str = "Join voice before sharing or watching a screen.";
const NO_SHARE: &str = "That screen share is no longer available.";

impl Participation<'_> {
    fn connected(&self) -> bool {
        self.source.ready.is_cancelled() && !self.source.stopped.is_cancelled()
    }

    pub(in crate::http::voice) fn start_share(&self) -> Result<(), &'static str> {
        let mut registry = self.rooms.registry.lock().unwrap();
        if !self.connected() {
            return Err(NOT_ACTIVE);
        }
        let room = registry.rooms.get_mut(&self.room).ok_or(NOT_ACTIVE)?;
        if let Some(active) = room.active_share() {
            return if active.owner == self.member_id {
                Ok(())
            } else {
                Err("Someone is already sharing.")
            };
        }
        let share = Arc::new(Share {
            id: Uuid::new_v4(),
            owner: self.member_id,
            stopped: self.source.stopped.child_token(),
            packets: broadcast::channel(128).0,
            audio_packets: broadcast::channel(32).0,
            keyframe: Notify::new(),
            audio: AtomicBool::new(self.source.screen_audio.load(Ordering::Acquire)),
            changes: room.screen_changes.clone(),
            presence: self.rooms.presence.clone(),
        });
        self.source.screen.send_replace(Some(Arc::clone(&share)));
        room.share = Some(share);
        room.screen_changes.send_replace(());
        publish(&self.rooms.presence);
        Ok(())
    }

    pub(in crate::http::voice) fn stop_share(&self, id: Uuid) -> Result<(), &'static str> {
        let mut registry = self.rooms.registry.lock().unwrap();
        if !self.connected() {
            return Err(NOT_ACTIVE);
        }
        let room = registry.rooms.get_mut(&self.room).ok_or(NOT_ACTIVE)?;
        match room.active_share() {
            Some(share) if share.id == id && share.owner == self.member_id => {
                room.share.take().unwrap().stop();
                self.source.screen.send_replace(None);
                Ok(())
            }
            _ => Err(NO_SHARE),
        }
    }

    pub(in crate::http::voice) fn watch_share(&self, id: Uuid) -> Result<Arc<Share>, &'static str> {
        let registry = self.rooms.registry.lock().unwrap();
        if !self.connected() {
            return Err(NOT_ACTIVE);
        }
        let share = registry.rooms[&self.room]
            .active_share()
            .filter(|share| share.id == id);
        match share {
            Some(share) if share.owner != self.member_id => Ok(Arc::clone(share)),
            Some(_) => Err("You cannot watch your own screen share."),
            None => Err(NO_SHARE),
        }
    }

    pub(in crate::http::voice) fn screen_share(&self) -> Option<ScreenShare> {
        let registry = self.rooms.registry.lock().unwrap();
        if !self.connected() {
            return None;
        }
        let share = registry.rooms.get(&self.room)?.active_share()?;
        let (_, session) = registry.members.get(&share.owner)?;
        Some(ScreenShare {
            id: share.id.to_string(),
            member_id: share.owner.to_string(),
            display_name: registry.names.get(session)?.clone(),
            audio: share.audio.load(Ordering::Acquire),
        })
    }
}

impl Room {
    fn active_share(&self) -> Option<&Arc<Share>> {
        self.share
            .as_ref()
            .filter(|share| !share.stopped.is_cancelled())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_belongs_to_the_connected_session_and_channel_revision() {
        let rooms = Rooms::new(broadcast::channel(4).0);
        let channel = Uuid::new_v4();
        let owner = Uuid::new_v4();
        let sharer = rooms.join(owner, "Sharer".into(), (channel, 1));
        let viewer = rooms.join(Uuid::new_v4(), "Viewer".into(), (channel, 1));
        let other = rooms.join(Uuid::new_v4(), "Other".into(), (Uuid::new_v4(), 1));
        assert_eq!(sharer.start_share(), Err(NOT_ACTIVE));
        sharer.activate();
        sharer.start_share().unwrap();
        let share = sharer.source.screen.borrow().clone().unwrap();
        assert!(viewer.watch_share(share.id).is_err());
        viewer.activate();
        other.activate();
        assert_eq!(viewer.start_share(), Err("Someone is already sharing."));
        assert!(other.watch_share(share.id).is_err());
        assert!(viewer.stop_share(share.id).is_err());
        assert!(Arc::ptr_eq(&viewer.watch_share(share.id).unwrap(), &share));
        rooms.rename(owner, "New name");
        assert_eq!(viewer.screen_share().unwrap().display_name, "New name");

        let next = rooms.join(owner, "New name".into(), (channel, 1));
        assert!(share.stopped.is_cancelled());
        assert!(viewer.screen_share().is_none());
        assert_eq!(sharer.start_share(), Err(NOT_ACTIVE));
        drop(sharer);
        next.activate();
        next.start_share().unwrap();
        let replacement = next.source.screen.borrow().clone().unwrap();
        assert_ne!(share.id, replacement.id);
        assert!(viewer.watch_share(share.id).is_err());
        assert_eq!(next.stop_share(share.id), Err(NO_SHARE));

        rooms.archive_channel(channel);
        assert!(replacement.stopped.is_cancelled());
        let restored = rooms.join(owner, "New name".into(), (channel, 2));
        restored.activate();
        assert!(restored.screen_share().is_none());
        restored.start_share().unwrap();
        let new_share = restored.source.screen.borrow().clone().unwrap();
        assert!(viewer.watch_share(new_share.id).is_err());
        drop(restored);
        assert!(new_share.stopped.is_cancelled());
    }

    #[test]
    fn video_failure_releases_the_share_without_stopping_voice() {
        let rooms = Rooms::new(broadcast::channel(4).0);
        let channel = (Uuid::new_v4(), 1);
        let first = rooms.join(Uuid::new_v4(), "First".into(), channel);
        let second = rooms.join(Uuid::new_v4(), "Second".into(), channel);
        first.activate();
        second.activate();
        first.start_share().unwrap();
        let share = first.source.screen.borrow().clone().unwrap();
        share.stop();
        assert!(!first.source.stopped.is_cancelled());
        assert!(second.screen_share().is_none());
        second.start_share().unwrap();
        let next = first
            .watch_share(second.source.screen.borrow().as_ref().unwrap().id)
            .unwrap();
        rooms.revoke_member(second.member_id);
        assert!(next.stopped.is_cancelled());
        assert!(second.source.revoked.load(Ordering::Acquire));
        assert!(first.screen_share().is_none());
        assert!(!first.source.stopped.is_cancelled());
    }
}
