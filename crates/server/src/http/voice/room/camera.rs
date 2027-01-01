use tokio::sync::Notify;
use uuid::Uuid;
use voice_protocol::{CameraInfo, media_stats::ListenerQuality};
use webrtc::rtp::packet::Packet;

use super::*;

/// One member's active camera video stream.
pub(in crate::http::voice) struct CameraShare {
    pub(in crate::http::voice) id: Uuid,
    pub(in crate::http::voice) owner: Uuid,
    pub(in crate::http::voice) stopped: CancellationToken,
    pub(in crate::http::voice) packets: broadcast::Sender<Packet>,
    pub(in crate::http::voice) keyframe: Notify,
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

impl CameraShare {
    pub(in crate::http::voice) fn stop(&self) {
        let was_active = !self.stopped.is_cancelled();
        self.stopped.cancel();
        if was_active {
            self.changes.send_replace(());
            publish(&self.presence);
        }
    }
}

impl VideoStream for CameraShare {
    fn id(&self) -> Uuid {
        self.id
    }

    fn stopped(&self) -> &CancellationToken {
        &self.stopped
    }

    fn stop(&self) {
        CameraShare::stop(self);
    }

    fn packets(&self) -> &broadcast::Sender<Packet> {
        &self.packets
    }

    fn e2ee(&self) -> bool {
        self.e2ee
    }

    fn keyframe(&self) -> &Notify {
        &self.keyframe
    }

    fn update_viewer_quality(&self, viewer: Uuid, fraction_lost: u8, jitter: u32) {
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

    fn remove_viewer_quality(&self, viewer: Uuid) {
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

const NOT_ACTIVE: &str = "Join voice before starting or watching a camera.";
const NO_CAMERA: &str = "That camera is no longer available.";

impl Participation<'_> {
    fn camera_connected(&self) -> bool {
        self.source.ready.is_cancelled() && !self.source.stopped.is_cancelled()
    }

    pub(in crate::http::voice) fn start_camera(&self) -> Result<(), &'static str> {
        let mut registry = self.rooms.registry.lock().unwrap();
        if !self.camera_connected() {
            return Err(NOT_ACTIVE);
        }
        let room = registry.rooms.get_mut(&self.room).ok_or(NOT_ACTIVE)?;
        if room
            .active_share()
            .is_some_and(|share| share.owner == self.member_id)
        {
            return Err("Stop sharing your screen before starting your camera.");
        }
        if room
            .cameras
            .get(&self.member_id)
            .is_some_and(|camera| !camera.stopped.is_cancelled())
        {
            return Ok(());
        }
        let camera = Arc::new(CameraShare {
            id: Uuid::new_v4(),
            owner: self.member_id,
            stopped: self.source.stopped.child_token(),
            packets: broadcast::channel(128).0,
            keyframe: Notify::new(),
            e2ee: self.source.e2ee.load(Ordering::Acquire),
            viewers: Mutex::new(HashMap::new()),
            quality: watch::channel(ListenerQuality::default()).0,
            changes: room.camera_changes.clone(),
            presence: self.rooms.presence.clone(),
        });
        self.source.camera.send_replace(Some(Arc::clone(&camera)));
        room.cameras.insert(self.member_id, camera);
        room.camera_changes.send_replace(());
        publish(&self.rooms.presence);
        Ok(())
    }

    pub(in crate::http::voice) fn stop_camera(&self, id: Uuid) -> Result<(), &'static str> {
        let mut registry = self.rooms.registry.lock().unwrap();
        if !self.camera_connected() {
            return Err(NOT_ACTIVE);
        }
        let room = registry.rooms.get_mut(&self.room).ok_or(NOT_ACTIVE)?;
        match room.cameras.get(&self.member_id) {
            Some(camera) if camera.id == id => {
                let camera = room.cameras.remove(&self.member_id).unwrap();
                camera.stop();
                self.source.camera.send_replace(None);
                Ok(())
            }
            _ => Err(NO_CAMERA),
        }
    }

    pub(in crate::http::voice) fn watch_camera(
        &self,
        id: Uuid,
    ) -> Result<Arc<CameraShare>, &'static str> {
        let registry = self.rooms.registry.lock().unwrap();
        if !self.camera_connected() {
            return Err(NOT_ACTIVE);
        }
        let camera = registry.rooms[&self.room]
            .cameras
            .values()
            .find(|camera| camera.id == id && !camera.stopped.is_cancelled());
        match camera {
            Some(camera) if camera.owner != self.member_id => Ok(Arc::clone(camera)),
            Some(_) => Err("You cannot watch your own camera."),
            None => Err(NO_CAMERA),
        }
    }

    pub(in crate::http::voice) fn camera_list(&self) -> Vec<CameraInfo> {
        let registry = self.rooms.registry.lock().unwrap();
        if !self.camera_connected() {
            return Vec::new();
        }
        let Some(room) = registry.rooms.get(&self.room) else {
            return Vec::new();
        };
        let mut cameras: Vec<CameraInfo> = room
            .cameras
            .values()
            .filter(|camera| !camera.stopped.is_cancelled())
            .filter_map(|camera| {
                let (_, session) = registry.members.get(&camera.owner)?;
                let name = registry.names.get(session)?.clone();
                Some(CameraInfo {
                    id: camera.id.to_string(),
                    member_id: camera.owner.to_string(),
                    display_name: name,
                })
            })
            .collect();
        cameras.sort_by(|a, b| {
            a.display_name
                .cmp(&b.display_name)
                .then(a.member_id.cmp(&b.member_id))
        });
        cameras
    }

    #[cfg(test)]
    pub(in crate::http::voice) fn camera_active(&self) -> Option<Uuid> {
        let registry = self.rooms.registry.lock().unwrap();
        registry.rooms.get(&self.room).and_then(|room| {
            room.cameras
                .get(&self.member_id)
                .filter(|camera| !camera.stopped.is_cancelled())
                .map(|camera| camera.id)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cameras_are_per_member_and_exclusive_with_the_same_members_screen() {
        let rooms = Rooms::new(broadcast::channel(8).0);
        let room = (Uuid::new_v4(), 1);
        let ann_id = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let bob_id = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
        let ann = rooms.join(ann_id, "Ann".into(), room);
        let bob = rooms.join(bob_id, "Bob".into(), room);
        ann.activate();
        bob.activate();

        ann.start_camera().unwrap();
        let ann_camera = ann.source.camera.borrow().clone().unwrap();
        assert_eq!(ann.camera_active(), Some(ann_camera.id));
        assert_eq!(bob.camera_list().len(), 1);
        assert!(bob.watch_camera(ann_camera.id).is_ok());
        assert!(ann.watch_camera(ann_camera.id).is_err());

        // Another member can publish their own camera at the same time.
        bob.start_camera().unwrap();
        assert_eq!(ann.camera_list().len(), 2);
        // A member cannot publish their camera and screen together.
        assert_eq!(
            bob.start_share(),
            Err("Stop your camera before sharing your screen.")
        );
        bob.stop_camera(bob.camera_active().unwrap()).unwrap();
        bob.start_share().unwrap();
        assert_eq!(
            bob.start_camera(),
            Err("Stop sharing your screen before starting your camera.")
        );

        let presence = rooms.presence_snapshot();
        let ann_presence = presence[0]
            .participants
            .iter()
            .find(|p| p.member_id == ann_id.to_string())
            .unwrap();
        assert!(ann_presence.camera);
        ann.stop_camera(ann_camera.id).unwrap();
        assert!(ann.camera_list().is_empty());
    }

    #[test]
    fn camera_stops_on_stop_leave_revoke_and_archive_without_stopping_others() {
        let rooms = Rooms::new(broadcast::channel(8).0);
        let channel = (Uuid::new_v4(), 1);
        let ann_id = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let bob_id = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
        let ann = rooms.join(ann_id, "Ann".into(), channel);
        let bob = rooms.join(bob_id, "Bob".into(), channel);
        ann.activate();
        bob.activate();
        ann.start_camera().unwrap();
        let first_id = ann.camera_active().unwrap();
        assert!(bob.watch_camera(first_id).is_ok());
        ann.stop_camera(first_id).unwrap();
        assert!(bob.watch_camera(first_id).is_err());
        assert_eq!(ann.stop_camera(first_id), Err(NO_CAMERA));
        ann.start_camera().unwrap();
        let second_id = ann.camera_active().unwrap();
        assert_ne!(first_id, second_id);
        assert!(bob.watch_camera(second_id).is_ok());

        rooms.revoke_member(ann_id);
        assert!(ann.source.stopped.is_cancelled());
        assert!(ann.source.revoked.load(Ordering::Acquire));
        assert!(bob.watch_camera(second_id).is_err());
        assert!(!bob.source.stopped.is_cancelled());
        assert!(bob.camera_list().is_empty());

        bob.start_camera().unwrap();
        let bob_camera = bob.camera_active().unwrap();
        rooms.archive_channel(channel.0);
        assert!(bob.source.stopped.is_cancelled());
        assert!(bob.watch_camera(bob_camera).is_err());
        let next = rooms.join(bob_id, "Bob".into(), (channel.0, 2));
        next.activate();
        assert!(next.camera_active().is_none());
        assert!(next.watch_camera(bob_camera).is_err());
        next.start_camera().unwrap();
        assert_ne!(next.camera_active().unwrap(), bob_camera);
    }

    #[test]
    fn e2ee_roster_rejects_mixed_members_and_relays_opaque_bytes() {
        let rooms = Rooms::new(broadcast::channel(8).0);
        let room = (Uuid::new_v4(), 1);
        let ann_id = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let bob_id = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
        let carol_id = Uuid::parse_str("00000000-0000-0000-0000-000000000003").unwrap();
        let ann = rooms.join(ann_id, "Ann".into(), room);
        let bob = rooms.join(bob_id, "Bob".into(), room);
        ann.enable_e2ee(true).unwrap();
        bob.enable_e2ee(true).unwrap();
        ann.activate();
        bob.activate();
        let (version, members, leader, ids) = ann.e2ee_roster().unwrap();
        assert_eq!(members.len(), 2);
        assert_eq!(leader, Some(ann_id));
        assert_eq!(ids, vec![ann_id.to_string(), bob_id.to_string()]);

        let mut bob_events = bob.e2ee_events();
        ann.relay_key_package(version, vec![0xaa, 0xbb]).unwrap();
        match bob_events.try_recv().unwrap() {
            E2eeRelay::KeyPackage {
                version: got,
                member_id,
                package,
            } => {
                assert_eq!(got, version);
                assert_eq!(member_id, ann_id);
                assert_eq!(package, vec![0xaa, 0xbb]);
            }
            other => panic!("unexpected relay: {other:?}"),
        }
        assert!(bob.relay_welcome(version, ids.clone(), vec![1]).is_err());
        ann.relay_welcome(version, ids, vec![1]).unwrap();
        assert!(matches!(
            bob_events.try_recv().unwrap(),
            E2eeRelay::Welcome { from, .. } if from == ann_id
        ));

        // A third, unencrypted session cannot join an encrypted call.
        let carol = rooms.join(carol_id, "Carol".into(), room);
        assert!(carol.enable_e2ee(false).is_err());
        assert!(carol.enable_e2ee(true).is_ok());
    }
}
