use std::{
    collections::HashSet,
    fs::{DirBuilder, File, OpenOptions, Permissions, TryLockError},
    io::{self, BufReader},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{api::Origin, audio::AudioSettings};

#[derive(Clone, Deserialize, Serialize)]
pub struct SavedMembership {
    pub origin: Origin,
    pub token: String,
    pub joined: bool,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum StoredProfile {
    Current { memberships: Vec<SavedMembership> },
    Legacy { origin: Origin, token: String },
}

#[derive(Serialize)]
struct ProfileContents<'a> {
    memberships: &'a [SavedMembership],
}

fn has_duplicate_origins(memberships: &[SavedMembership]) -> bool {
    let mut origins = HashSet::with_capacity(memberships.len());
    memberships
        .iter()
        .any(|membership| !origins.insert(&membership.origin))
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
    loaded: bool,
}

impl Profile {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            lock: None,
            loaded: false,
        }
    }

    pub fn load(&mut self) -> Result<Vec<SavedMembership>, ProfileError> {
        self.loaded = false;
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
        let memberships = match File::open(self.directory.join("membership.json")) {
            Ok(file) => {
                let stored = serde_json::from_reader(BufReader::new(file)).map_err(|error| {
                    if error.is_io() {
                        ProfileError::Read
                    } else {
                        ProfileError::Invalid
                    }
                })?;
                match stored {
                    StoredProfile::Current { memberships } => memberships,
                    StoredProfile::Legacy { origin, token } => vec![SavedMembership {
                        origin,
                        token,
                        joined: true,
                    }],
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(_) => return Err(ProfileError::Read),
        };
        if has_duplicate_origins(&memberships) {
            return Err(ProfileError::Invalid);
        }
        self.loaded = true;
        Ok(memberships)
    }

    pub fn save(&self, memberships: &[SavedMembership]) -> io::Result<()> {
        if !self.loaded {
            return Err(io::Error::other("Profile must be loaded before saving"));
        }
        if has_duplicate_origins(memberships) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Profile contains duplicate server origins",
            ));
        }

        let mut file = NamedTempFile::new_in(&self.directory)?;
        file.as_file()
            .set_permissions(Permissions::from_mode(0o600))?;
        serde_json::to_writer(file.as_file_mut(), &ProfileContents { memberships })?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("membership.json"))?;
        Ok(())
    }

    pub fn load_audio_settings(&self) -> Result<AudioSettings, ProfileError> {
        let file = match File::open(self.directory.join("settings.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(AudioSettings::default());
            }
            Err(_) => return Err(ProfileError::Read),
        };
        serde_json::from_reader(BufReader::new(file)).map_err(|_| ProfileError::Invalid)
    }

    pub fn save_audio_settings(&self, settings: &AudioSettings) -> io::Result<()> {
        if !self.loaded {
            return Err(io::Error::other("Profile must be loaded before saving"));
        }
        let mut file = NamedTempFile::new_in(&self.directory)?;
        file.as_file()
            .set_permissions(Permissions::from_mode(0o600))?;
        serde_json::to_writer(file.as_file_mut(), settings)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("settings.json"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn reads_legacy_membership_as_joined() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("membership.json"),
            r#"{"origin":"https://legacy.example","token":"legacy-token"}"#,
        )
        .unwrap();

        let mut profile = Profile::new(directory.path().to_owned());
        let memberships = profile
            .load()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        let [membership] = memberships.as_slice() else {
            panic!("expected one legacy membership");
        };
        assert_eq!(membership.origin.as_str(), "https://legacy.example/");
        assert_eq!(membership.token, "legacy-token");
        assert!(membership.joined);
    }

    #[test]
    fn preserves_membership_order_and_join_state_after_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(directory.path().to_owned());
        let mut memberships = profile
            .load()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        memberships.extend([
            SavedMembership {
                origin: Origin::parse("https://second.example").unwrap(),
                token: "second-token".to_owned(),
                joined: true,
            },
            SavedMembership {
                origin: Origin::parse("https://first.example").unwrap(),
                token: "first-token".to_owned(),
                joined: false,
            },
        ]);
        profile.save(&memberships).unwrap();
        drop(profile);

        let mut reopened = Profile::new(directory.path().to_owned());
        let memberships = reopened
            .load()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        let records: Vec<_> = memberships
            .iter()
            .map(|membership| {
                (
                    membership.origin.as_str(),
                    membership.token.as_str(),
                    membership.joined,
                )
            })
            .collect();
        assert_eq!(
            records,
            [
                ("https://second.example/", "second-token", true),
                ("https://first.example/", "first-token", false),
            ],
        );
    }

    #[test]
    fn rejects_duplicate_canonical_origins_without_overwriting() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("membership.json");
        let contents = r#"{"memberships":[
            {"origin":"https://VOICE.example:443","token":"token-a","joined":true},
            {"origin":"https://voice.example/","token":"token-b","joined":false}
        ]}"#;
        fs::write(&path, contents).unwrap();

        let mut profile = Profile::new(directory.path().to_owned());
        assert!(matches!(profile.load(), Err(ProfileError::Invalid)));
        assert!(profile.save(&[]).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), contents);
    }

    #[test]
    fn legacy_audio_settings_leave_noise_suppression_off() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("settings.json"),
            r#"{"input":{"Named":"USB Mic"},"output":"SystemDefault"}"#,
        )
        .unwrap();
        let profile = Profile::new(directory.path().to_owned());
        let settings = profile
            .load_audio_settings()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        assert!(!settings.noise_suppression);
    }

    #[test]
    fn audio_settings_survive_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(directory.path().to_owned());
        assert!(profile.load().is_ok());
        let settings = AudioSettings {
            input: crate::audio::DeviceChoice::Named("USB Mic".to_owned()),
            output: crate::audio::DeviceChoice::SystemDefault,
            noise_suppression: true,
        };
        profile.save_audio_settings(&settings).unwrap();
        drop(profile);
        let reopened = Profile::new(directory.path().to_owned());
        assert_eq!(
            reopened
                .load_audio_settings()
                .unwrap_or_else(|error| panic!("{}", error.message())),
            settings
        );
        assert_eq!(
            Profile::new(directory.path().join("missing"))
                .load_audio_settings()
                .unwrap_or_default(),
            AudioSettings::default()
        );
    }
}
