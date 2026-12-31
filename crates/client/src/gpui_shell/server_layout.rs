use std::{collections::HashSet, io, path::Path};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{api::Origin, private_fs};

const LAYOUT_FILE: &str = "server-layout.json";
const MAX_FOLDER_NAME: usize = 40;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ServerLayout {
    #[serde(default)]
    pub(super) order: Vec<Origin>,
    #[serde(default)]
    pub(super) folders: Vec<ServerFolder>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct ServerFolder {
    pub(super) name: String,
    #[serde(default)]
    pub(super) origins: Vec<Origin>,
    #[serde(default)]
    pub(super) collapsed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ServerRailGroup {
    pub(super) folder: Option<String>,
    pub(super) origins: Vec<Origin>,
}

pub(super) fn validate_folder_name(raw: &str) -> Result<String, &'static str> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Folder name cannot be empty.");
    }
    if name.chars().count() > MAX_FOLDER_NAME {
        return Err("Folder name is too long.");
    }
    if name.chars().any(char::is_control) {
        return Err("Folder name contains invalid characters.");
    }
    Ok(name.to_owned())
}

impl ServerLayout {
    pub(super) fn load(directory: &Path) -> Self {
        if directory.as_os_str().is_empty() {
            return Self::default();
        }
        std::fs::read(directory.join(LAYOUT_FILE))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub(super) fn save(&self, directory: &Path) -> io::Result<()> {
        if directory.as_os_str().is_empty() {
            return Ok(());
        }
        let mut file = NamedTempFile::new_in(directory)?;
        private_fs::set_file_permissions(file.as_file(), 0o600)?;
        serde_json::to_writer(file.as_file_mut(), self)?;
        file.as_file().sync_all()?;
        file.persist(directory.join(LAYOUT_FILE))?;
        Ok(())
    }

    /// Drops stale origins, removes duplicate membership, and appends newly
    /// joined servers to the saved order.
    pub(super) fn reconcile(&mut self, origins: &[Origin]) {
        let known: HashSet<&Origin> = origins.iter().collect();
        let mut seen = HashSet::new();
        self.order
            .retain(|origin| known.contains(origin) && seen.insert(origin.clone()));
        for origin in origins {
            if seen.insert(origin.clone()) {
                self.order.push(origin.clone());
            }
        }

        let mut folder_by_origin: HashSet<Origin> = HashSet::new();
        for folder in &mut self.folders {
            folder
                .origins
                .retain(|origin| known.contains(origin) && folder_by_origin.insert(origin.clone()));
        }
        self.folders.retain(|folder| !folder.origins.is_empty());
    }

    fn folder_for(&self, origin: &Origin) -> Option<&str> {
        self.folders
            .iter()
            .find(|folder| folder.origins.contains(origin))
            .map(|folder| folder.name.as_str())
    }

    pub(super) fn groups(&self, origins: &[Origin]) -> Vec<ServerRailGroup> {
        let mut layout = self.clone();
        layout.reconcile(origins);
        let mut groups = Vec::new();
        let mut rendered_folders = HashSet::new();
        for origin in &layout.order {
            if let Some(folder) = layout.folder_for(origin) {
                if rendered_folders.insert(folder.to_owned()) {
                    let members = layout
                        .order
                        .iter()
                        .filter(|candidate| layout.folder_for(candidate) == Some(folder))
                        .cloned()
                        .collect();
                    groups.push(ServerRailGroup {
                        folder: Some(folder.to_owned()),
                        origins: members,
                    });
                }
            } else {
                groups.push(ServerRailGroup {
                    folder: None,
                    origins: vec![origin.clone()],
                });
            }
        }
        groups
    }

    pub(super) fn move_origin(
        &mut self,
        origins: &[Origin],
        origin: &Origin,
        delta: isize,
    ) -> bool {
        self.reconcile(origins);
        let Some(index) = self.order.iter().position(|candidate| candidate == origin) else {
            return false;
        };
        if let Some(folder) = self.folder_for(origin).map(str::to_owned) {
            let members: Vec<Origin> = self
                .order
                .iter()
                .filter(|candidate| self.folder_for(candidate) == Some(folder.as_str()))
                .cloned()
                .collect();
            let Some(member_index) = members.iter().position(|candidate| candidate == origin)
            else {
                return false;
            };
            let Some(target_member) = member_index.checked_add_signed(delta) else {
                return false;
            };
            let Some(target) = members.get(target_member) else {
                return false;
            };
            let Some(target_index) = self.order.iter().position(|candidate| candidate == target)
            else {
                return false;
            };
            self.order.swap(index, target_index);
            return true;
        }

        let groups = self.groups(origins);
        let Some(group_index) = groups
            .iter()
            .position(|group| group.folder.is_none() && group.origins.first() == Some(origin))
        else {
            return false;
        };
        let Some(target_group) = group_index.checked_add_signed(delta) else {
            return false;
        };
        let Some(target_group) = groups.get(target_group) else {
            return false;
        };
        if target_group.folder.is_none() {
            let Some(target_index) = target_group
                .origins
                .first()
                .and_then(|target| self.order.iter().position(|candidate| candidate == target))
            else {
                return false;
            };
            self.order.swap(index, target_index);
            return true;
        }
        let anchor = if delta < 0 {
            target_group.origins.first()
        } else {
            target_group.origins.last()
        };
        let Some(anchor_index) =
            anchor.and_then(|anchor| self.order.iter().position(|candidate| candidate == anchor))
        else {
            return false;
        };
        let origin = self.order.remove(index);
        let insert_at = if delta < 0 {
            anchor_index
        } else {
            anchor_index + 1
        };
        self.order.insert(insert_at, origin);
        true
    }

    pub(super) fn create_folder(
        &mut self,
        origins: &[Origin],
        name: &str,
        origin: &Origin,
    ) -> Result<(), &'static str> {
        let name = validate_folder_name(name)?;
        if self.folders.iter().any(|folder| folder.name == name) {
            return Err("A folder with that name already exists.");
        }
        self.reconcile(origins);
        self.detach_origin(origin);
        self.folders.push(ServerFolder {
            name,
            origins: vec![origin.clone()],
            collapsed: false,
        });
        Ok(())
    }

    pub(super) fn rename_origin(&mut self, old: &Origin, new: &Origin) {
        if old == new {
            return;
        }
        for origin in &mut self.order {
            if origin == old {
                *origin = new.clone();
            }
        }
        for folder in &mut self.folders {
            for origin in &mut folder.origins {
                if origin == old {
                    *origin = new.clone();
                }
            }
        }
    }

    pub(super) fn move_to_folder(
        &mut self,
        origins: &[Origin],
        origin: &Origin,
        folder_name: &str,
    ) -> bool {
        if !self.folders.iter().any(|folder| folder.name == folder_name) {
            return false;
        }
        self.reconcile(origins);
        if self.folder_for(origin) == Some(folder_name) {
            return true;
        }
        self.detach_origin(origin);
        if let Some(folder) = self
            .folders
            .iter_mut()
            .find(|folder| folder.name == folder_name)
        {
            folder.origins.push(origin.clone());
            folder.collapsed = false;
            true
        } else {
            false
        }
    }

    fn detach_origin(&mut self, origin: &Origin) {
        for folder in &mut self.folders {
            folder.origins.retain(|candidate| candidate != origin);
        }
        self.folders.retain(|folder| !folder.origins.is_empty());
    }

    pub(super) fn remove_from_folder(&mut self, origins: &[Origin], origin: &Origin) -> bool {
        self.reconcile(origins);
        let before = self.folder_for(origin).is_some();
        self.detach_origin(origin);
        before
    }

    pub(super) fn rename_folder(
        &mut self,
        old_name: &str,
        new_name: &str,
    ) -> Result<(), &'static str> {
        let new_name = validate_folder_name(new_name)?;
        if new_name != old_name && self.folders.iter().any(|folder| folder.name == new_name) {
            return Err("A folder with that name already exists.");
        }
        let Some(folder) = self
            .folders
            .iter_mut()
            .find(|folder| folder.name == old_name)
        else {
            return Err("Folder no longer exists.");
        };
        folder.name = new_name;
        Ok(())
    }

    pub(super) fn delete_folder(&mut self, name: &str) -> bool {
        let before = self.folders.len();
        self.folders.retain(|folder| folder.name != name);
        self.folders.len() != before
    }

    pub(super) fn toggle_folder(&mut self, name: &str) -> bool {
        let Some(folder) = self.folders.iter_mut().find(|folder| folder.name == name) else {
            return false;
        };
        folder.collapsed = !folder.collapsed;
        true
    }

    pub(super) fn is_collapsed(&self, name: &str) -> bool {
        self.folders
            .iter()
            .find(|folder| folder.name == name)
            .is_some_and(|folder| folder.collapsed)
    }

    pub(super) fn folder_for_origin(&self, origin: &Origin) -> Option<&str> {
        self.folder_for(origin)
    }

    pub(super) fn can_move(&self, origins: &[Origin], origin: &Origin, delta: isize) -> bool {
        let mut layout = self.clone();
        layout.move_origin(origins, origin, delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn origin(value: &str) -> Origin {
        Origin::parse(value).unwrap()
    }

    #[test]
    fn reconcile_preserves_order_and_drops_removed_servers() {
        let a = origin("https://a.example");
        let b = origin("https://b.example");
        let c = origin("https://c.example");
        let d = origin("https://d.example");
        let mut layout = ServerLayout {
            order: vec![b.clone(), a.clone(), b.clone(), c.clone()],
            folders: vec![ServerFolder {
                name: "Favorites".into(),
                origins: vec![a.clone(), c.clone()],
                collapsed: false,
            }],
        };
        layout.reconcile(&[a.clone(), b.clone(), d.clone()]);
        assert_eq!(layout.order, vec![b, a.clone(), d]);
        assert_eq!(layout.folders[0].origins, vec![a]);
    }

    #[test]
    fn groups_render_ungrouped_servers_and_folders_in_first_member_order() {
        let a = origin("https://a.example");
        let b = origin("https://b.example");
        let c = origin("https://c.example");
        let layout = ServerLayout {
            order: vec![a.clone(), b.clone(), c.clone()],
            folders: vec![ServerFolder {
                name: "Games".into(),
                origins: vec![c.clone(), a.clone()],
                collapsed: false,
            }],
        };
        let groups = layout.groups(&[a.clone(), b.clone(), c.clone()]);
        assert_eq!(
            groups,
            vec![
                ServerRailGroup {
                    folder: Some("Games".into()),
                    origins: vec![a, c],
                },
                ServerRailGroup {
                    folder: None,
                    origins: vec![b],
                },
            ]
        );
    }

    #[test]
    fn reorder_move_and_folder_operations() {
        let a = origin("https://a.example");
        let b = origin("https://b.example");
        let c = origin("https://c.example");
        let origins = vec![a.clone(), b.clone(), c.clone()];
        let mut layout = ServerLayout::default();
        layout.reconcile(&origins);
        assert!(layout.move_origin(&origins, &c, -1));
        assert_eq!(layout.order, vec![a.clone(), c.clone(), b.clone()]);
        assert!(!layout.move_origin(&origins, &a, -1));
        assert!(!layout.can_move(&origins, &b, 1));

        assert_eq!(layout.create_folder(&origins, "Game night", &c), Ok(()));
        assert_eq!(layout.folder_for_origin(&c), Some("Game night"));
        assert!(layout.can_move(&origins, &b, -1));
        assert!(layout.move_origin(&origins, &b, -1));
        assert_eq!(layout.order, vec![a.clone(), b.clone(), c.clone()]);
        assert_eq!(layout.create_folder(&origins, "game night", &a), Ok(()));
        assert!(layout.rename_folder("game night", "Game night").is_err());
        assert!(layout.move_to_folder(&origins, &a, "Game night"));
        assert!(layout.move_to_folder(&origins, &a, "Game night"));
        assert_eq!(layout.folder_for_origin(&a), Some("Game night"));
        assert_eq!(layout.folder_for_origin(&c), Some("Game night"));
        assert!(layout.delete_folder("Game night"));
        assert_eq!(layout.folder_for_origin(&c), None);
        assert!(layout.create_folder(&origins, "Game night", &c) == Ok(()));
        assert!(layout.remove_from_folder(&origins, &c));
        assert_eq!(layout.folder_for_origin(&c), None);
        assert!(
            layout
                .folders
                .iter()
                .all(|folder| folder.name != "Game night")
        );
    }

    #[test]
    fn folder_names_are_validated_and_unique() {
        let a = origin("https://a.example");
        let origins = vec![a.clone()];
        let mut layout = ServerLayout::default();
        assert_eq!(
            layout.create_folder(&origins, "  ", &a),
            Err("Folder name cannot be empty.")
        );
        assert_eq!(
            layout.create_folder(&origins, &"x".repeat(41), &a),
            Err("Folder name is too long.")
        );
        assert_eq!(layout.create_folder(&origins, " Friends ", &a), Ok(()));
        assert_eq!(
            layout.create_folder(&origins, "Friends", &a),
            Err("A folder with that name already exists.")
        );
    }

    #[test]
    fn layout_roundtrips_through_profile_file() {
        let directory = tempfile::tempdir().unwrap();
        let a = origin("https://a.example");
        let mut layout = ServerLayout::default();
        layout.reconcile(&[a.clone()]);
        layout.create_folder(&[a.clone()], "Favorites", &a).unwrap();
        layout.save(directory.path()).unwrap();
        let loaded = ServerLayout::load(directory.path());
        assert_eq!(loaded, layout);
    }
}
