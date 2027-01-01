use std::sync::atomic::Ordering;

use tokio::sync::broadcast;
use uuid::Uuid;
use voice_protocol::E2eeMember;

use super::*;

/// Key packages and welcomes are relayed opaquely; the host cannot derive the
/// media keys and never interacts with MLS group state.
#[derive(Clone, Debug)]
pub(in crate::http::voice) enum E2eeRelay {
    KeyPackage {
        version: u64,
        member_id: Uuid,
        package: Vec<u8>,
    },
    Welcome {
        version: u64,
        from: Uuid,
        members: Vec<String>,
        welcome: Vec<u8>,
    },
}

impl Participation<'_> {
    /// Enforce that every member of an encrypted call supports E2EE so a legacy
    /// client cannot force a plaintext downgrade.
    pub(in crate::http::voice) fn enable_e2ee(&self, requested: bool) -> Result<(), &'static str> {
        let mut registry = self.rooms.registry.lock().unwrap();
        let room = registry
            .rooms
            .get_mut(&self.room)
            .ok_or("This voice channel is not active.")?;
        let conflicting = room.sources.values().any(|source| {
            source.member_id != self.member_id
                && !source.stopped.is_cancelled()
                && source.e2ee_decided.load(Ordering::Acquire)
                && source.e2ee.load(Ordering::Acquire) != requested
        });
        if conflicting {
            return Err(if requested {
                "This call is using an older client that does not support end-to-end encryption."
            } else {
                "This call requires end-to-end encryption. Update Voice to join."
            });
        }
        self.source.e2ee_decided.store(true, Ordering::Release);
        if requested && !self.source.e2ee.swap(true, Ordering::AcqRel) {
            room.e2ee_version.fetch_add(1, Ordering::AcqRel);
            room.changes.send_replace(());
        }
        Ok(())
    }

    pub(in crate::http::voice) fn e2ee_active(&self) -> bool {
        self.source.e2ee.load(Ordering::Acquire)
    }

    /// Current connected E2EE roster: `(version, members, leader, sorted member ids)`.
    pub(in crate::http::voice) fn e2ee_roster(
        &self,
    ) -> Option<(u64, Vec<E2eeMember>, Option<Uuid>, Vec<String>)> {
        let registry = self.rooms.registry.lock().unwrap();
        if !self.source.e2ee.load(Ordering::Acquire) || self.source.stopped.is_cancelled() {
            return None;
        }
        let room = registry.rooms.get(&self.room)?;
        let mut entries: Vec<(Uuid, String)> = room
            .sources
            .values()
            .filter(|source| {
                source.ready.is_cancelled()
                    && !source.stopped.is_cancelled()
                    && source.e2ee.load(Ordering::Acquire)
            })
            .filter_map(|source| {
                let (_, session) = registry.members.get(&source.member_id)?;
                let name = registry.names.get(session)?.clone();
                Some((source.member_id, name))
            })
            .collect();
        entries.sort_by(|a, b| a.0.to_string().cmp(&b.0.to_string()));
        let members: Vec<E2eeMember> = entries
            .iter()
            .map(|(member_id, display_name)| E2eeMember {
                member_id: member_id.to_string(),
                display_name: display_name.clone(),
            })
            .collect();
        let ids: Vec<String> = entries.iter().map(|(id, _)| id.to_string()).collect();
        let leader = entries.first().map(|(id, _)| *id);
        let version = room.e2ee_version.load(Ordering::Acquire);
        Some((version, members, leader, ids))
    }

    pub(in crate::http::voice) fn e2ee_events(&self) -> broadcast::Receiver<E2eeRelay> {
        self.e2ee_events.resubscribe()
    }

    pub(in crate::http::voice) fn relay_key_package(
        &self,
        version: u64,
        package: Vec<u8>,
    ) -> Result<(), &'static str> {
        let registry = self.rooms.registry.lock().unwrap();
        let room = registry
            .rooms
            .get(&self.room)
            .ok_or("Join voice before using encrypted media.")?;
        if !self.e2ee_active() || self.source.stopped.is_cancelled() {
            return Err("End-to-end encryption is not active for this session.");
        }
        if room.e2ee_version.load(Ordering::Acquire) != version {
            return Err("The encryption roster changed. Try again.");
        }
        if package.is_empty() || package.len() > 64 * 1024 {
            return Err("That encryption key package is invalid.");
        }
        let _ = room.e2ee.send(E2eeRelay::KeyPackage {
            version,
            member_id: self.member_id,
            package,
        });
        Ok(())
    }

    pub(in crate::http::voice) fn relay_welcome(
        &self,
        version: u64,
        members: Vec<String>,
        welcome: Vec<u8>,
    ) -> Result<(), &'static str> {
        let Some((current, _, leader, ids)) = self.e2ee_roster() else {
            return Err("End-to-end encryption is not active for this session.");
        };
        if version != current {
            return Err("The encryption roster changed. Try again.");
        }
        if leader != Some(self.member_id) {
            return Err("Only the call's encryption leader can issue a new group.");
        }
        let mut supplied = members.clone();
        supplied.sort();
        let mut expected = ids.clone();
        expected.sort();
        if supplied != expected {
            return Err("That encryption group does not match the call roster.");
        }
        if welcome.is_empty() || welcome.len() > 1024 * 1024 {
            return Err("That encryption welcome is invalid.");
        }
        let registry = self.rooms.registry.lock().unwrap();
        let room = registry
            .rooms
            .get(&self.room)
            .ok_or("Join voice before using encrypted media.")?;
        let _ = room.e2ee.send(E2eeRelay::Welcome {
            version,
            from: self.member_id,
            members,
            welcome,
        });
        Ok(())
    }
}
