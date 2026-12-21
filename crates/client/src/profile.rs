use std::{
    fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError},
    io::{self, BufReader},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::api::Origin;

#[derive(Deserialize, Serialize)]
pub struct SavedMembership {
    pub origin: Origin,
    pub token: String,
}

pub enum ProfileError {
    Read,
    Invalid,
    InUse,
}

impl ProfileError {
    pub fn message(&self) -> &'static str {
        match self {
            Self::Read => "Could not open this profile. Check its directory and permissions.",
            Self::Invalid => {
                "This profile’s membership file is invalid. Restore a valid copy before retrying."
            }
            Self::InUse => "This profile is already open. Close the other window before retrying.",
        }
    }
}

pub struct Profile {
    directory: PathBuf,
    lock: Option<File>,
}

impl Profile {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            lock: None,
        }
    }

    pub fn load(&mut self) -> Result<Option<SavedMembership>, ProfileError> {
        if self.lock.is_none() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.directory)
                .map_err(|_| ProfileError::Read)?;
            let lock = OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(self.directory.join("profile.lock"))
                .map_err(|_| ProfileError::Read)?;
            lock.try_lock().map_err(|error| match error {
                TryLockError::WouldBlock => ProfileError::InUse,
                TryLockError::Error(_) => ProfileError::Read,
            })?;
            self.lock = Some(lock);
        }
        match File::open(self.directory.join("membership.json")) {
            Ok(file) => serde_json::from_reader(BufReader::new(file))
                .map(Some)
                .map_err(|error| {
                    if error.is_io() {
                        ProfileError::Read
                    } else {
                        ProfileError::Invalid
                    }
                }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(ProfileError::Read),
        }
    }

    pub fn save(&self, membership: &SavedMembership) -> io::Result<()> {
        let mut file = NamedTempFile::new_in(&self.directory)?;
        file.as_file()
            .set_permissions(Permissions::from_mode(0o600))?;
        serde_json::to_writer(file.as_file_mut(), membership)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("membership.json"))?;
        Ok(())
    }

    pub fn clear(&self) -> io::Result<()> {
        match fs::remove_file(self.directory.join("membership.json")) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}
