use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::Notify;
use voice_protocol::{ScreenShare, media_stats::ListenerQuality};
use webrtc::rtp::packet::Packet;

use super::*;

pub(in crate::http::voice) struct Share {
    pub(in crate::http::voice) id: Uuid,
    pub(in crate::http::voice) owner: Uuid,
    pub(in crate::http::voice) stopped: CancellationToken,
    pub(in crate::http::voice) packets: broadcast::Sender<Packet>,
    pub(in crate::http::voice) audio_packets: broadcast::Sender<Packet>,
    pub(in crate::http::voice) keyframe: Notify,
    pub(in crate::http::voice) audio: AtomicBool,
    pub(in crate::http::voice) e2ee: bool,
    viewers: Mutex<HashMap<Uuid, ViewerQuality>>,
    pub(in crate::http::voice) quality: watch::Sender<ListenerQuality>,
    changes: watch::Sender<()>,
    presence: broadcast::Sender<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ViewerQuality {
    reports: u64,
    fraction_lost: u8,
    jitter: u32,
}

fn aggregate_viewer_quality(viewers: &HashMap<Uuid, ViewerQuality>) -> ListenerQuality {
    let mut quality = ListenerQuality {
        listeners: viewers.len() as u32,
        ..Default::default()
    };
    for viewer in viewers.values() {
        quality.reports = quality.reports.saturating_add(viewer.reports);
        quality.fraction_lost = quality.fraction_lost.max(viewer.fraction_lost);
        quality.jitter = quality.jitter.max(viewer.jitter);
    }
    quality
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

    pub(in crate::http::voice) fn update_viewer_quality(
        &self,
        viewer: Uuid,
        fraction_lost: u8,
        jitter: u32,
    ) {
        let next = {
            let mut viewers = self.viewers.lock().unwrap();
            let entry = viewers.entry(viewer).or_insert(ViewerQuality {
                reports: 0,
                fraction_lost,
                jitter,
            });
            entry.reports = entry.reports.saturating_add(1);
            entry.fraction_lost = fraction_lost;
            entry.jitter = jitter;
            aggregate_viewer_quality(&viewers)
        };
        self.quality.send_if_modified(|current| {
            if *current == next {
                false
            } else {
                *current = next;
                true
            }
        });
    }

    pub(in crate::http::voice) fn remove_viewer_quality(&self, viewer: Uuid) {
        let next = {
            let mut viewers = self.viewers.lock().unwrap();
            viewers
                .remove(&viewer)
                .map(|_| aggregate_viewer_quality(&viewers))
        };
        if let Some(next) = next {
            self.quality.send_if_modified(|current| {
                if *current == next {
                    false
                } else {
                    *current = next;
                    true
                }
            });
        }
    }
}

impl VideoStream for Share {
    fn id(&self) -> Uuid {
        self.id
    }

    fn stopped(&self) -> &CancellationToken {
        &self.stopped
    }

    fn stop(&self) {
        Share::stop(self);
    }

    fn packets(&self) -> &broadcast::Sender<Packet> {
        &self.packets
    }

    fn audio_packets(&self) -> Option<&broadcast::Sender<Packet>> {
        Some(&self.audio_packets)
    }

    fn e2ee(&self) -> bool {
        self.e2ee
    }

    fn keyframe(&self) -> &Notify {
        &self.keyframe
    }

    fn update_viewer_quality(&self, viewer: Uuid, fraction_lost: u8, jitter: u32) {
        Share::update_viewer_quality(self, viewer, fraction_lost, jitter);
    }

    fn remove_viewer_quality(&self, viewer: Uuid) {
        Share::remove_viewer_quality(self, viewer);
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
        if self
            .source
            .camera
            .borrow()
            .as_ref()
            .is_some_and(|camera| !camera.stopped.is_cancelled())
        {
            return Err("Stop your camera before sharing your screen.");
        }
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
            e2ee: self.source.e2ee.load(Ordering::Acquire),
            viewers: Mutex::new(HashMap::new()),
            quality: watch::channel(ListenerQuality::default()).0,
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
    pub(super) fn active_share(&self) -> Option<&Arc<Share>> {
        self.share
            .as_ref()
            .filter(|share| !share.stopped.is_cancelled())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_quality_tracks_the_worst_viewer_and_forgets_removed_viewers() {
        let rooms = Rooms::new(broadcast::channel(4).0);
        let owner = rooms.join(Uuid::new_v4(), "Sharer".into(), (Uuid::new_v4(), 1));
        let viewer = rooms.join(Uuid::new_v4(), "Viewer".into(), (Uuid::new_v4(), 1));
        owner.activate();
        viewer.activate();
        owner.start_share().unwrap();
        let share = owner.source.screen.borrow().clone().unwrap();
        assert_eq!(*share.quality.borrow(), ListenerQuality::default());
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        share.update_viewer_quality(first, 10, 40);
        share.update_viewer_quality(second, 60, 20);
        let quality = *share.quality.borrow();
        assert_eq!(quality.listeners, 2);
        assert_eq!(quality.reports, 2);
        assert_eq!(quality.fraction_lost, 60);
        assert_eq!(quality.jitter, 40);
        share.remove_viewer_quality(second);
        let quality = *share.quality.borrow();
        assert_eq!(quality.listeners, 1);
        assert_eq!(quality.fraction_lost, 10);
        assert_eq!(quality.jitter, 40);
        share.remove_viewer_quality(first);
        assert_eq!(*share.quality.borrow(), ListenerQuality::default());
    }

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
