use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use tokio::sync::{Notify, broadcast, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use voice_protocol::{
    VoiceParticipant, VoiceRoomPresence,
    media_stats::{LegStats, ListenerQuality},
};
use webrtc::rtp::packet::Packet;

mod camera;
mod e2ee;
mod screen;
pub(super) use camera::CameraShare;
pub(super) use e2ee::E2eeRelay;
pub(super) use screen::Share;

// A restored channel is a new room: newly admitted members must never exchange RTP
// with sessions still winding down from before the archive.
type RoomKey = (Uuid, i64);

pub(crate) struct Rooms {
    registry: Mutex<Registry>,
    presence: broadcast::Sender<()>,
}

#[derive(Default)]
struct Registry {
    generation: u64,
    members: HashMap<Uuid, (RoomKey, u64)>,
    rooms: HashMap<RoomKey, Room>,
    names: HashMap<u64, String>,
}

struct Room {
    archived: CancellationToken,
    changes: watch::Sender<()>,
    screen_changes: watch::Sender<()>,
    camera_changes: watch::Sender<()>,
    share: Option<Arc<Share>>,
    cameras: HashMap<Uuid, Arc<CameraShare>>,
    e2ee: broadcast::Sender<E2eeRelay>,
    e2ee_version: AtomicU64,
    sources: HashMap<u64, Arc<Source>>,
}

/// A video stream the relay can forward: a screen share or one member's camera.
pub(in crate::http::voice) trait VideoStream: Send + Sync {
    fn id(&self) -> Uuid;
    fn stopped(&self) -> &CancellationToken;
    fn stop(&self);
    fn packets(&self) -> &broadcast::Sender<Packet>;
    fn audio_packets(&self) -> Option<&broadcast::Sender<Packet>> {
        None
    }
    fn e2ee(&self) -> bool {
        false
    }
    fn keyframe(&self) -> &Notify;
    fn update_viewer_quality(&self, viewer: Uuid, fraction_lost: u8, jitter: u32);
    fn remove_viewer_quality(&self, viewer: Uuid);
}

pub(super) struct Source {
    pub(super) member_id: Uuid,
    pub(super) packets: broadcast::Sender<Packet>,
    pub(super) ready: CancellationToken,
    pub(super) stopped: CancellationToken,
    pub(super) revoked: AtomicBool,
    pub(super) screen: watch::Sender<Option<Arc<Share>>>,
    pub(super) camera: watch::Sender<Option<Arc<CameraShare>>>,
    pub(super) screen_audio: AtomicBool,
    pub(super) e2ee: AtomicBool,
    pub(super) e2ee_decided: AtomicBool,
    listener_quality: Mutex<HashMap<u64, ListenerLegQuality>>,
    pub(super) quality: watch::Sender<ListenerQuality>,
    muted: AtomicBool,
    speaking: AtomicBool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ListenerLegQuality {
    reports: u64,
    fraction_lost: u8,
    jitter: u32,
    rtt_ms: Option<u32>,
}

impl ListenerLegQuality {
    fn from_leg(stats: &LegStats) -> Self {
        Self {
            reports: stats.reports,
            fraction_lost: stats.fraction_lost,
            jitter: stats.jitter,
            rtt_ms: stats
                .rtt
                .map(|rtt| rtt.as_millis().try_into().unwrap_or(u32::MAX)),
        }
    }
}

fn aggregate_listener_quality(legs: &HashMap<u64, ListenerLegQuality>) -> ListenerQuality {
    let mut quality = ListenerQuality {
        listeners: legs.len() as u32,
        ..Default::default()
    };
    for leg in legs.values() {
        quality.reports = quality.reports.saturating_add(leg.reports);
        quality.fraction_lost = quality.fraction_lost.max(leg.fraction_lost);
        quality.jitter = quality.jitter.max(leg.jitter);
        quality.rtt_ms = match (quality.rtt_ms, leg.rtt_ms) {
            (Some(current), Some(value)) => Some(current.max(value)),
            (Some(current), None) => Some(current),
            (None, value) => value,
        };
    }
    quality
}

impl Source {
    pub(super) fn update_listener_quality(&self, listener_id: u64, stats: &LegStats) {
        let next = {
            let mut legs = self.listener_quality.lock().unwrap();
            if stats.reports == 0 {
                legs.remove(&listener_id);
            } else {
                legs.insert(listener_id, ListenerLegQuality::from_leg(stats));
            }
            aggregate_listener_quality(&legs)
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

    pub(super) fn remove_listener_quality(&self, listener_id: u64) {
        let next = {
            let mut legs = self.listener_quality.lock().unwrap();
            if legs.remove(&listener_id).is_some() {
                Some(aggregate_listener_quality(&legs))
            } else {
                None
            }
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

pub(super) struct Participation<'a> {
    rooms: &'a Rooms,
    member_id: Uuid,
    room: RoomKey,
    id: u64,
    pub(super) source: Arc<Source>,
    pub(super) archived: CancellationToken,
    pub(super) changes: watch::Receiver<()>,
    pub(super) screen_changes: watch::Receiver<()>,
    pub(super) camera_changes: watch::Receiver<()>,
    pub(super) e2ee_events: broadcast::Receiver<E2eeRelay>,
}

impl Rooms {
    pub(super) fn new(presence: broadcast::Sender<()>) -> Self {
        Self {
            registry: Mutex::new(Registry::default()),
            presence,
        }
    }

    pub(crate) fn presence_snapshot(&self) -> Vec<VoiceRoomPresence> {
        snapshot(&self.registry.lock().unwrap())
    }

    /// Stop every active session in a channel that has just been archived.
    pub(crate) fn archive_channel(&self, channel_id: Uuid) {
        let changed = {
            let registry = self.registry.lock().unwrap();
            let mut changed = false;
            for ((room_channel, _), room) in &registry.rooms {
                if *room_channel == channel_id && !room.archived.is_cancelled() {
                    room.archived.cancel();
                    if let Some(share) = &room.share {
                        share.stop();
                    }
                    changed = true;
                }
            }
            changed
        };
        if changed {
            publish(&self.presence);
        }
    }

    pub(crate) fn revoke_member(&self, member_id: Uuid) {
        let mut registry = self.registry.lock().unwrap();
        if let Some((room, id)) = registry.members.remove(&member_id) {
            registry.rooms[&room].sources[&id]
                .revoked
                .store(true, Ordering::Release);
            if registry.remove(room, id) {
                publish(&self.presence);
            }
        }
    }

    /// Update the roster name for a member who is currently in (or joining) a
    /// voice room; publishes a presence change so text sessions refresh.
    pub(crate) fn rename(&self, member_id: Uuid, display_name: &str) {
        let changed = {
            let mut registry = self.registry.lock().unwrap();
            let Some((room, id)) = registry.members.get(&member_id).copied() else {
                return;
            };
            let Some(name) = registry.names.get_mut(&id) else {
                return;
            };
            if name == display_name {
                return;
            }
            *name = display_name.to_owned();
            if let Some(room) = registry.rooms.get(&room)
                && room
                    .share
                    .as_ref()
                    .is_some_and(|share| share.owner == member_id)
            {
                room.screen_changes.send_replace(());
            }
            true
        };
        if changed {
            publish(&self.presence);
        }
    }

    pub(super) fn join(
        &self,
        member_id: Uuid,
        display_name: String,
        room: RoomKey,
    ) -> Participation<'_> {
        let mut registry = self.registry.lock().unwrap();
        // An explicit join can move a membership without waiting for its old socket to close.
        let mut changed = false;
        if let Some((previous_room, previous_id)) = registry.members.remove(&member_id) {
            changed = registry.remove(previous_room, previous_id);
        }
        registry.generation += 1;
        let id = registry.generation;
        registry.members.insert(member_id, (room, id));
        registry.names.insert(id, display_name);
        let current = registry.rooms.entry(room).or_insert_with(|| Room {
            archived: CancellationToken::new(),
            changes: watch::channel(()).0,
            screen_changes: watch::channel(()).0,
            camera_changes: watch::channel(()).0,
            share: None,
            cameras: HashMap::new(),
            e2ee: broadcast::channel(64).0,
            e2ee_version: AtomicU64::new(0),
            sources: HashMap::new(),
        });
        let source = Arc::new(Source {
            member_id,
            // Drop old audio instead of allowing a slow receiver to stall the room.
            packets: broadcast::channel(4).0,
            ready: CancellationToken::new(),
            stopped: current.archived.child_token(),
            revoked: AtomicBool::new(false),
            screen: watch::channel(None).0,
            camera: watch::channel(None).0,
            screen_audio: AtomicBool::new(false),
            e2ee: AtomicBool::new(false),
            e2ee_decided: AtomicBool::new(false),
            listener_quality: Mutex::new(HashMap::new()),
            quality: watch::channel(ListenerQuality::default()).0,
            muted: AtomicBool::new(true),
            speaking: AtomicBool::new(false),
        });
        current.sources.insert(id, Arc::clone(&source));
        let participation = Participation {
            rooms: self,
            member_id,
            room,
            id,
            source,
            archived: current.archived.clone(),
            changes: current.changes.subscribe(),
            screen_changes: current.screen_changes.subscribe(),
            camera_changes: current.camera_changes.subscribe(),
            e2ee_events: current.e2ee.subscribe(),
        };
        if changed {
            publish(&self.presence);
        }
        participation
    }
}

fn snapshot(registry: &Registry) -> Vec<VoiceRoomPresence> {
    let mut rooms: Vec<VoiceRoomPresence> = registry
        .rooms
        .iter()
        .filter_map(|((channel_id, _), room)| {
            let share_owner = room
                .share
                .as_ref()
                .filter(|share| !share.stopped.is_cancelled())
                .map(|share| share.owner);
            let mut participants: Vec<VoiceParticipant> = room
                .sources
                .iter()
                .filter_map(|(id, source)| {
                    if !source.ready.is_cancelled() || source.stopped.is_cancelled() {
                        return None;
                    }
                    let member_id = registry
                        .members
                        .iter()
                        .find(|(_, (_, session))| session == id)?
                        .0;
                    let muted = source.muted.load(Ordering::Relaxed);
                    Some(VoiceParticipant {
                        member_id: member_id.to_string(),
                        display_name: registry.names.get(id)?.clone(),
                        muted,
                        speaking: !muted && source.speaking.load(Ordering::Relaxed),
                        sharing_screen: share_owner == Some(*member_id),
                        camera: source
                            .camera
                            .borrow()
                            .as_ref()
                            .is_some_and(|camera| !camera.stopped.is_cancelled()),
                    })
                })
                .collect();
            if participants.is_empty() {
                return None;
            }
            participants.sort_by(|a, b| {
                a.display_name
                    .cmp(&b.display_name)
                    .then(a.member_id.cmp(&b.member_id))
            });
            Some(VoiceRoomPresence {
                channel_id: channel_id.to_string(),
                participants,
            })
        })
        .collect();
    rooms.sort_by(|a, b| a.channel_id.cmp(&b.channel_id));
    rooms
}

fn publish(presence: &broadcast::Sender<()>) {
    let _ = presence.send(());
}

impl Registry {
    fn remove(&mut self, room: RoomKey, id: u64) -> bool {
        self.names.remove(&id);
        let current = self.rooms.get_mut(&room).unwrap();
        let source = current.sources.remove(&id).unwrap();
        let present = source.ready.is_cancelled();
        source.stopped.cancel();
        if present {
            current.e2ee_version.fetch_add(1, Ordering::AcqRel);
        }
        if current
            .share
            .as_ref()
            .is_some_and(|share| share.owner == source.member_id)
            && let Some(share) = current.share.take()
        {
            share.stop();
        }
        if let Some(camera) = current.cameras.remove(&source.member_id) {
            camera.stop();
        }
        if current.sources.is_empty() {
            self.rooms.remove(&room);
        } else if source.ready.is_cancelled() {
            current.changes.send_replace(());
        }
        present
    }
}

impl Participation<'_> {
    pub(super) fn id(&self) -> u64 {
        self.id
    }

    pub(super) fn activate(&self) {
        let registry = self.rooms.registry.lock().unwrap();
        if !self.source.stopped.is_cancelled() {
            self.source.ready.cancel();
            let room = &registry.rooms[&self.room];
            room.e2ee_version.fetch_add(1, Ordering::AcqRel);
            room.changes.send_replace(());
            publish(&self.rooms.presence);
        }
    }

    pub(super) fn set_muted(&self, muted: bool) {
        let changed = self.source.muted.swap(muted, Ordering::Relaxed) != muted;
        let cleared = muted && self.source.speaking.swap(false, Ordering::Relaxed);
        if changed || cleared {
            publish(&self.rooms.presence);
        }
    }

    pub(super) fn set_speaking(&self, active: bool) {
        let active = active && !self.source.muted.load(Ordering::Relaxed);
        if self.source.speaking.swap(active, Ordering::Relaxed) != active {
            publish(&self.rooms.presence);
        }
    }

    pub(super) fn new_sources(&self, known: impl Fn(u64) -> bool) -> Vec<(u64, Arc<Source>)> {
        self.rooms
            .registry
            .lock()
            .unwrap()
            .rooms
            .get(&self.room)
            .into_iter()
            .flat_map(|room| &room.sources)
            .filter(|(id, source)| {
                **id != self.id
                    && source.ready.is_cancelled()
                    && !source.stopped.is_cancelled()
                    && !known(**id)
            })
            .map(|(&id, source)| (id, Arc::clone(source)))
            .collect()
    }
}

impl Drop for Participation<'_> {
    fn drop(&mut self) {
        let mut registry = self.rooms.registry.lock().unwrap();
        if registry.members.get(&self.member_id) == Some(&(self.room, self.id)) {
            registry.members.remove(&self.member_id);
            if registry.remove(self.room, self.id) {
                publish(&self.rooms.presence);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names<'a>(rooms: &'a [VoiceRoomPresence]) -> Vec<Vec<(&'a str, bool)>> {
        rooms
            .iter()
            .map(|room| {
                room.participants
                    .iter()
                    .map(|p| (p.display_name.as_str(), p.muted))
                    .collect()
            })
            .collect()
    }

    #[test]
    fn listener_quality_aggregates_worst_listener_and_updates_on_removal() {
        use std::time::Duration;

        let (presence_tx, _presence_rx) = broadcast::channel(8);
        let rooms = Rooms::new(presence_tx);
        let room = (Uuid::new_v4(), 1);
        let ann = rooms.join(Uuid::new_v4(), "Ann".to_owned(), room);
        let mut quality = ann.source.quality.subscribe();
        let leg = |reports: u64, loss: u8, jitter: u32, rtt: Option<u64>| LegStats {
            reports,
            fraction_lost: loss,
            jitter,
            rtt: rtt.map(Duration::from_millis),
            ..Default::default()
        };

        ann.source
            .update_listener_quality(10, &leg(0, 200, 9_600, Some(900)));
        assert_eq!(*quality.borrow_and_update(), ListenerQuality::default());

        ann.source
            .update_listener_quality(10, &leg(1, 20, 100, Some(150)));
        ann.source
            .update_listener_quality(11, &leg(2, 60, 50, Some(200)));
        let aggregate = *quality.borrow_and_update();
        assert_eq!(aggregate.listeners, 2);
        assert_eq!(aggregate.reports, 3);
        assert_eq!(aggregate.fraction_lost, 60);
        assert_eq!(aggregate.jitter, 100);
        assert_eq!(aggregate.rtt_ms, Some(200));

        // A newer report replaces that listener instead of accumulating its loss.
        ann.source
            .update_listener_quality(10, &leg(3, 10, 10, Some(120)));
        let aggregate = *quality.borrow_and_update();
        assert_eq!(aggregate.listeners, 2);
        assert_eq!(aggregate.reports, 5);
        assert_eq!(aggregate.fraction_lost, 60);

        ann.source.remove_listener_quality(11);
        let aggregate = *quality.borrow_and_update();
        assert_eq!(aggregate.listeners, 1);
        assert_eq!(aggregate.reports, 3);
        assert_eq!(aggregate.fraction_lost, 10);
        assert_eq!(aggregate.rtt_ms, Some(120));

        ann.source.remove_listener_quality(10);
        assert_eq!(*quality.borrow_and_update(), ListenerQuality::default());
    }

    #[test]
    fn presence_shows_only_connected_members_with_mute_state() {
        let (presence_tx, mut presence_rx) = broadcast::channel(8);
        let rooms = Rooms::new(presence_tx);
        let room = (Uuid::new_v4(), 1);
        let ann_id = Uuid::new_v4();
        let bob_id = Uuid::new_v4();
        let ann = rooms.join(ann_id, "Ann".to_owned(), room);
        let bob = rooms.join(bob_id, "Bob".to_owned(), room);

        // Connecting members are not present yet.
        assert!(rooms.presence_snapshot().is_empty());

        ann.activate();
        assert_eq!(names(&rooms.presence_snapshot()), vec![vec![("Ann", true)]]);

        // Joining starts muted; an explicit unmute before connecting is kept.
        bob.set_muted(false);
        bob.set_speaking(true);
        bob.activate();
        let snapshot = rooms.presence_snapshot();
        let bob_now = snapshot[0]
            .participants
            .iter()
            .find(|p| p.display_name == "Bob")
            .unwrap();
        assert!(bob_now.speaking);
        // Muted members are never shown as speaking, whatever they report.
        ann.set_speaking(true);
        let snapshot = rooms.presence_snapshot();
        let ann_now = snapshot[0]
            .participants
            .iter()
            .find(|p| p.display_name == "Ann")
            .unwrap();
        assert!(!ann_now.speaking);
        assert_eq!(
            names(&rooms.presence_snapshot()),
            vec![vec![("Ann", true), ("Bob", false)]]
        );

        ann.set_muted(false);
        assert_eq!(
            names(&rooms.presence_snapshot()),
            vec![vec![("Ann", false), ("Bob", false)]]
        );
        // The clamped report from while muted does not resurface on unmute.
        let snapshot = rooms.presence_snapshot();
        let ann_now = snapshot[0]
            .participants
            .iter()
            .find(|p| p.display_name == "Ann")
            .unwrap();
        assert!(!ann_now.speaking);

        drop(bob);
        assert_eq!(
            names(&rooms.presence_snapshot()),
            vec![vec![("Ann", false)]]
        );

        // Archiving cancels the room token (stopping everyone in it) before drop;
        // present members still publish instead of leaving a stale roster.
        while presence_rx.try_recv().is_ok() {}
        let carol = rooms.join(Uuid::new_v4(), "Carol".to_owned(), room);
        carol.activate();
        while presence_rx.try_recv().is_ok() {}
        carol.archived.cancel();
        drop(carol);
        assert_eq!(presence_rx.try_recv(), Ok(()));
        assert!(rooms.presence_snapshot().is_empty());

        // Moving rooms supersedes the old participation instead of duplicating it,
        // and the new participation starts muted again.
        let ann_new = rooms.join(ann_id, "Ann".to_owned(), (Uuid::new_v4(), 1));
        assert!(rooms.presence_snapshot().is_empty());
        ann_new.activate();
        assert_eq!(names(&rooms.presence_snapshot()), vec![vec![("Ann", true)]]);
        assert_ne!(rooms.presence_snapshot()[0].channel_id, room.0.to_string());
    }

    #[test]
    fn archive_channel_stops_only_sessions_in_that_channel() {
        let (presence_tx, mut presence_rx) = broadcast::channel(8);
        let rooms = Rooms::new(presence_tx);
        let archived_room = (Uuid::new_v4(), 1);
        let other_room = (Uuid::new_v4(), 1);
        let ann = rooms.join(Uuid::new_v4(), "Ann".to_owned(), archived_room);
        let bob = rooms.join(Uuid::new_v4(), "Bob".to_owned(), archived_room);
        let carol = rooms.join(Uuid::new_v4(), "Carol".to_owned(), other_room);
        ann.activate();
        bob.activate();
        carol.activate();
        while presence_rx.try_recv().is_ok() {}

        rooms.archive_channel(archived_room.0);
        assert!(ann.archived.is_cancelled());
        assert!(bob.archived.is_cancelled());
        assert!(ann.source.stopped.is_cancelled());
        assert!(!carol.archived.is_cancelled());
        assert!(presence_rx.try_recv().is_ok());
        assert_eq!(
            names(&rooms.presence_snapshot()),
            vec![vec![("Carol", true)]]
        );

        // A repeated archive call is a no-op.
        rooms.archive_channel(archived_room.0);
        assert!(presence_rx.try_recv().is_err());
    }

    #[test]
    fn presence_marks_the_screen_sharing_member_and_clears_on_stop() {
        let (presence_tx, mut presence_rx) = broadcast::channel(8);
        let rooms = Rooms::new(presence_tx);
        let room = (Uuid::new_v4(), 1);
        let ann = rooms.join(Uuid::new_v4(), "Ann".to_owned(), room);
        let bob = rooms.join(Uuid::new_v4(), "Bob".to_owned(), room);
        ann.activate();
        bob.activate();
        while presence_rx.try_recv().is_ok() {}

        bob.start_share().unwrap();
        assert_eq!(presence_rx.try_recv(), Ok(()));
        let sharing_state = |rooms: &Rooms| {
            rooms.presence_snapshot()[0]
                .participants
                .iter()
                .map(|p| (p.display_name.clone(), p.sharing_screen))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            sharing_state(&rooms),
            vec![("Ann".to_owned(), false), ("Bob".to_owned(), true)]
        );

        let share = bob.source.screen.borrow().clone().unwrap();
        bob.stop_share(share.id).unwrap();
        assert_eq!(presence_rx.try_recv(), Ok(()));
        assert!(
            sharing_state(&rooms)
                .iter()
                .all(|(_, sharing_screen)| !sharing_screen)
        );

        bob.start_share().unwrap();
        while presence_rx.try_recv().is_ok() {}
        let share = bob.source.screen.borrow().clone().unwrap();
        share.stop();
        assert_eq!(presence_rx.try_recv(), Ok(()));
        assert!(
            sharing_state(&rooms)
                .iter()
                .all(|(_, sharing_screen)| !sharing_screen)
        );
    }

    #[test]
    fn rename_updates_active_presence_and_notifies() {
        let (presence_tx, mut presence_rx) = broadcast::channel(8);
        let rooms = Rooms::new(presence_tx);
        let room = (Uuid::new_v4(), 1);
        let ann_id = Uuid::new_v4();
        let bob_id = Uuid::new_v4();
        let ann = rooms.join(ann_id, "Ann".to_owned(), room);
        ann.activate();
        let bob = rooms.join(bob_id, "Bob".to_owned(), room);
        bob.activate();
        while presence_rx.try_recv().is_ok() {}

        rooms.rename(ann_id, "Ann New");
        assert_eq!(presence_rx.try_recv(), Ok(()));
        assert_eq!(
            names(&rooms.presence_snapshot()),
            vec![vec![("Ann New", true), ("Bob", true)]]
        );

        rooms.rename(bob_id, "Bob");
        assert!(presence_rx.try_recv().is_err());
        rooms.rename(Uuid::new_v4(), "Ghost");
        assert!(presence_rx.try_recv().is_err());
        assert_eq!(
            names(&rooms.presence_snapshot()),
            vec![vec![("Ann New", true), ("Bob", true)]]
        );
    }
}
