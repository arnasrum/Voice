use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use bytes::Bytes;
use tokio::sync::{broadcast, watch};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// A restored channel is a new room: newly admitted members must never exchange RTP
// with sessions still winding down from before the archive.
type RoomKey = (Uuid, i64);

#[derive(Default)]
pub(super) struct Rooms(Mutex<Registry>);

#[derive(Default)]
struct Registry {
    generation: u64,
    members: HashMap<Uuid, (RoomKey, u64)>,
    rooms: HashMap<RoomKey, Room>,
}

struct Room {
    archived: CancellationToken,
    changes: watch::Sender<()>,
    sources: HashMap<u64, Arc<Source>>,
}

pub(super) struct Source {
    pub(super) packets: broadcast::Sender<Bytes>,
    pub(super) ready: CancellationToken,
    pub(super) stopped: CancellationToken,
}

pub(super) struct Participation<'a> {
    rooms: &'a Rooms,
    member_id: Uuid,
    room: RoomKey,
    id: u64,
    pub(super) source: Arc<Source>,
    pub(super) archived: CancellationToken,
    pub(super) changes: watch::Receiver<()>,
}

impl Rooms {
    pub(super) fn join(&self, member_id: Uuid, room: RoomKey) -> Participation<'_> {
        let mut registry = self.0.lock().unwrap();
        // An explicit join can move a membership without waiting for its old socket to close.
        if let Some((room, id)) = registry.members.remove(&member_id) {
            registry.remove(room, id);
        }
        registry.generation += 1;
        let id = registry.generation;
        registry.members.insert(member_id, (room, id));
        let current = registry.rooms.entry(room).or_insert_with(|| Room {
            archived: CancellationToken::new(),
            changes: watch::channel(()).0,
            sources: HashMap::new(),
        });
        let source = Arc::new(Source {
            // Drop old audio instead of allowing a slow receiver to stall the room.
            packets: broadcast::channel(4).0,
            ready: CancellationToken::new(),
            stopped: current.archived.child_token(),
        });
        current.sources.insert(id, Arc::clone(&source));
        Participation {
            rooms: self,
            member_id,
            room,
            id,
            source,
            archived: current.archived.clone(),
            changes: current.changes.subscribe(),
        }
    }
}

impl Registry {
    fn remove(&mut self, room: RoomKey, id: u64) {
        let current = self.rooms.get_mut(&room).unwrap();
        let source = current.sources.remove(&id).unwrap();
        source.stopped.cancel();
        if current.sources.is_empty() {
            self.rooms.remove(&room);
        } else if source.ready.is_cancelled() {
            current.changes.send_replace(());
        }
    }
}

impl Participation<'_> {
    pub(super) fn activate(&self) {
        let registry = self.rooms.0.lock().unwrap();
        if !self.source.stopped.is_cancelled() {
            self.source.ready.cancel();
            registry.rooms[&self.room].changes.send_replace(());
        }
    }

    pub(super) fn new_sources(&self, known: impl Fn(u64) -> bool) -> Vec<(u64, Arc<Source>)> {
        self.rooms
            .0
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
        let mut registry = self.rooms.0.lock().unwrap();
        if registry.members.get(&self.member_id) == Some(&(self.room, self.id)) {
            registry.members.remove(&self.member_id);
            registry.remove(self.room, self.id);
        }
    }
}
