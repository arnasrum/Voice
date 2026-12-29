use std::{
    collections::{HashMap, HashSet},
    fs::{File, TryLockError},
    io::{self, BufReader},
    path::PathBuf,
};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use crate::{
    api::Origin,
    audio::{AudioSettings, clamp_gain},
    gpui_shell::DefaultTheme,
    notifications::NotificationPreferences,
};

#[derive(Clone, Deserialize, Serialize)]
pub struct SavedMembership {
    pub origin: Origin,
    /// Plain-text token when the membership file itself carries it (legacy
    /// profiles and the no-secure-store fallback); `None` when the token
    /// lives in the OS credential store or is not remembered. In memory this
    /// is the resolved runtime token.
    #[serde(default)]
    pub token: Option<String>,
    pub joined: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum StoredProfile {
    Current {
        memberships: Vec<SavedMembership>,
        #[serde(default = "default_true")]
        remember_me: bool,
    },
    Legacy {
        origin: Origin,
        token: String,
    },
}

#[derive(Serialize)]
struct ProfileContents<'a> {
    memberships: &'a [SavedMembership],
    remember_me: bool,
}

pub struct LoadedProfile {
    pub memberships: Vec<SavedMembership>,
    pub remember_me: bool,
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

    pub fn directory(&self) -> &std::path::Path {
        &self.directory
    }

    pub fn load(&mut self) -> Result<LoadedProfile, ProfileError> {
        self.loaded = false;
        if self.lock.is_none() {
            crate::private_fs::create_private_dir(&self.directory)
                .map_err(|_| ProfileError::Read)?;
            let lock = crate::private_fs::open_private_file(&self.directory.join("profile.lock"))
                .map_err(|_| ProfileError::Read)?;
            lock.try_lock().map_err(|error| match error {
                TryLockError::WouldBlock => ProfileError::InUse,
                TryLockError::Error(_) => ProfileError::Read,
            })?;
            self.lock = Some(lock);
        }
        let loaded = match File::open(self.directory.join("membership.json")) {
            Ok(file) => {
                let stored = serde_json::from_reader(BufReader::new(file)).map_err(|error| {
                    if error.is_io() {
                        ProfileError::Read
                    } else {
                        ProfileError::Invalid
                    }
                })?;
                match stored {
                    StoredProfile::Current {
                        memberships,
                        remember_me,
                    } => LoadedProfile {
                        memberships,
                        remember_me,
                    },
                    StoredProfile::Legacy { origin, token } => LoadedProfile {
                        memberships: vec![SavedMembership {
                            origin,
                            token: Some(token),
                            joined: true,
                        }],
                        remember_me: true,
                    },
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => LoadedProfile {
                memberships: Vec::new(),
                remember_me: true,
            },
            Err(_) => return Err(ProfileError::Read),
        };
        if has_duplicate_origins(&loaded.memberships) {
            return Err(ProfileError::Invalid);
        }
        self.loaded = true;
        Ok(loaded)
    }

    pub fn save(&self, memberships: &[SavedMembership], remember_me: bool) -> io::Result<()> {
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
        crate::private_fs::set_file_permissions(file.as_file(), 0o600)?;
        serde_json::to_writer(
            file.as_file_mut(),
            &ProfileContents {
                memberships,
                remember_me,
            },
        )?;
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
        crate::private_fs::set_file_permissions(file.as_file(), 0o600)?;
        serde_json::to_writer(file.as_file_mut(), settings)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("settings.json"))?;
        Ok(())
    }

    pub fn load_notification_preferences(&self) -> Result<NotificationPreferences, ProfileError> {
        let file = match File::open(self.directory.join("notifications.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(NotificationPreferences::default());
            }
            Err(_) => return Err(ProfileError::Read),
        };
        serde_json::from_reader(BufReader::new(file)).map_err(|_| ProfileError::Invalid)
    }

    #[cfg(test)]
    pub fn save_notification_preferences(
        &self,
        preferences: &NotificationPreferences,
    ) -> io::Result<()> {
        if !self.loaded {
            return Err(io::Error::other("Profile must be loaded before saving"));
        }
        save_notification_preferences_in(&self.directory, preferences)
    }

    pub fn load_default_theme(&self) -> Result<DefaultTheme, ProfileError> {
        let file = match File::open(self.directory.join("theme.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(DefaultTheme::default());
            }
            Err(_) => return Err(ProfileError::Read),
        };
        serde_json::from_reader(BufReader::new(file)).map_err(|_| ProfileError::Invalid)
    }

    pub fn load_member_gains(&self) -> Result<HashMap<String, f32>, ProfileError> {
        let file = match File::open(self.directory.join("member-gains.json")) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
            Err(_) => return Err(ProfileError::Read),
        };
        let mut gains: HashMap<String, f32> =
            serde_json::from_reader(BufReader::new(file)).map_err(|_| ProfileError::Invalid)?;
        for gain in gains.values_mut() {
            *gain = clamp_gain(*gain);
        }
        Ok(gains)
    }

    pub fn save_member_gains(&self, gains: &HashMap<String, f32>) -> io::Result<()> {
        if !self.loaded {
            return Err(io::Error::other("Profile must be loaded before saving"));
        }
        let clamped: HashMap<&str, f32> = gains
            .iter()
            .map(|(key, gain)| (key.as_str(), clamp_gain(*gain)))
            .collect();
        let mut file = NamedTempFile::new_in(&self.directory)?;
        crate::private_fs::set_file_permissions(file.as_file(), 0o600)?;
        serde_json::to_writer(file.as_file_mut(), &clamped)?;
        file.as_file().sync_all()?;
        file.persist(self.directory.join("member-gains.json"))?;
        Ok(())
    }
}

pub fn save_default_theme_in(directory: &std::path::Path, theme: DefaultTheme) -> io::Result<()> {
    let mut file = NamedTempFile::new_in(directory)?;
    crate::private_fs::set_file_permissions(file.as_file(), 0o600)?;
    serde_json::to_writer(file.as_file_mut(), &theme)?;
    file.as_file().sync_all()?;
    file.persist(directory.join("theme.json"))?;
    Ok(())
}

pub fn save_notification_preferences_in(
    directory: &std::path::Path,
    preferences: &NotificationPreferences,
) -> io::Result<()> {
    let mut file = NamedTempFile::new_in(directory)?;
    crate::private_fs::set_file_permissions(file.as_file(), 0o600)?;
    serde_json::to_writer(file.as_file_mut(), preferences)?;
    file.as_file().sync_all()?;
    file.persist(directory.join("notifications.json"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use crate::notifications::{ConversationTarget, NotificationLevel};

    #[test]
    fn reads_legacy_membership_as_joined() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("membership.json"),
            r#"{"origin":"https://legacy.example","token":"legacy-token"}"#,
        )
        .unwrap();

        let mut profile = Profile::new(directory.path().to_owned());
        let loaded = profile
            .load()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        assert!(loaded.remember_me);
        let [membership] = loaded.memberships.as_slice() else {
            panic!("expected one legacy membership");
        };
        assert_eq!(membership.origin.as_str(), "https://legacy.example/");
        assert_eq!(membership.token.as_deref(), Some("legacy-token"));
        assert!(membership.joined);
    }

    #[test]
    fn remembers_remember_me_and_tolerates_missing_token() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("membership.json"),
            r#"{"memberships":[{"origin":"https://voice.example","joined":true}],"remember_me":false}"#,
        )
        .unwrap();

        let mut profile = Profile::new(directory.path().to_owned());
        let loaded = profile
            .load()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        assert!(!loaded.remember_me);
        assert_eq!(loaded.memberships[0].token, None);
    }

    #[test]
    fn preserves_membership_order_and_join_state_after_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(directory.path().to_owned());
        let mut memberships = profile
            .load()
            .unwrap_or_else(|error| panic!("{}", error.message()))
            .memberships;
        memberships.extend([
            SavedMembership {
                origin: Origin::parse("https://second.example").unwrap(),
                token: Some("second-token".to_owned()),
                joined: true,
            },
            SavedMembership {
                origin: Origin::parse("https://first.example").unwrap(),
                token: Some("first-token".to_owned()),
                joined: false,
            },
        ]);
        profile.save(&memberships, true).unwrap();
        drop(profile);

        let mut reopened = Profile::new(directory.path().to_owned());
        let loaded = reopened
            .load()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        assert!(loaded.remember_me);
        let records: Vec<_> = loaded
            .memberships
            .iter()
            .map(|membership| {
                (
                    membership.origin.as_str(),
                    membership.token.as_deref(),
                    membership.joined,
                )
            })
            .collect();
        assert_eq!(
            records,
            [
                ("https://second.example/", Some("second-token"), true),
                ("https://first.example/", Some("first-token"), false),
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
        assert!(profile.save(&[], true).is_err());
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
        assert_eq!(
            settings.noise_suppression_model,
            crate::audio::NoiseSuppressionModel::Standard
        );
        assert!(settings.agc);
        assert!(!settings.push_to_talk);
        assert_eq!(
            settings.push_to_talk_shortcut,
            crate::audio::Shortcut::key("v")
        );
        assert_eq!(
            settings.toggle_mute_shortcut,
            crate::audio::default_toggle_mute_shortcut()
        );
    }

    #[test]
    fn legacy_enabled_suppression_uses_the_existing_standard_model() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("settings.json"),
            r#"{"input":"SystemDefault","output":"SystemDefault","noise_suppression":true}"#,
        )
        .unwrap();
        let settings = Profile::new(directory.path().to_owned())
            .load_audio_settings()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        assert!(settings.noise_suppression);
        assert_eq!(
            settings.noise_suppression_model,
            crate::audio::NoiseSuppressionModel::Standard
        );
    }

    #[test]
    fn legacy_push_to_talk_key_is_migrated_to_a_shortcut() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("settings.json"),
            r#"{"input":"SystemDefault","output":"SystemDefault","push_to_talk":true,"push_to_talk_key":"Space"}"#,
        )
        .unwrap();
        let settings = Profile::new(directory.path().to_owned())
            .load_audio_settings()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        assert!(settings.push_to_talk);
        assert_eq!(
            settings.push_to_talk_shortcut,
            crate::audio::Shortcut::key("space")
        );
    }

    #[test]
    fn default_theme_round_trips_and_defaults_to_system() {
        let directory = tempfile::tempdir().unwrap();
        let profile = Profile::new(directory.path().to_owned());
        assert_eq!(
            profile
                .load_default_theme()
                .unwrap_or_else(|_| panic!("missing theme file should default")),
            DefaultTheme::System
        );
        save_default_theme_in(directory.path(), DefaultTheme::Light).unwrap();
        let reopened = Profile::new(directory.path().to_owned());
        assert_eq!(
            reopened
                .load_default_theme()
                .unwrap_or_else(|_| panic!("saved theme should load")),
            DefaultTheme::Light
        );
        fs::write(directory.path().join("theme.json"), "not-json").unwrap();
        assert!(matches!(
            reopened.load_default_theme(),
            Err(ProfileError::Invalid)
        ));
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
            noise_suppression_model: crate::audio::NoiseSuppressionModel::Enhanced,
            agc: false,
            push_to_talk: true,
            push_to_talk_shortcut: crate::audio::Shortcut::from_parts(
                "space", false, false, false, true,
            ),
            toggle_mute_shortcut: crate::audio::Shortcut::from_parts("m", true, false, false, true),
            toggle_deafen_shortcut: crate::audio::Shortcut::from_parts(
                "d", false, true, false, false,
            ),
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

    #[test]
    fn member_gains_round_trip_and_clamp() {
        let directory = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(directory.path().to_owned());
        assert!(profile.load().is_ok());
        let gains = HashMap::from([
            ("https://a.example|me".to_owned(), 0.0_f32),
            ("https://a.example|bob".to_owned(), 2.0),
            ("https://b.example|carol".to_owned(), 1.4),
        ]);
        profile.save_member_gains(&gains).unwrap();
        let reopened = Profile::new(directory.path().to_owned());
        let loaded = reopened
            .load_member_gains()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        for (key, value) in &gains {
            assert!((loaded[key] - value).abs() < 1e-6);
        }
        fs::write(
            directory.path().join("member-gains.json"),
            r#"{"https://a.example|low": -3.0, "https://a.example|high": 9.0}"#,
        )
        .unwrap();
        let clamped = reopened
            .load_member_gains()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        assert_eq!(clamped["https://a.example|low"], 0.0);
        assert_eq!(clamped["https://a.example|high"], 2.0);
    }

    #[test]
    fn notification_preferences_default_when_missing() {
        let directory = tempfile::tempdir().unwrap();
        let profile = Profile::new(directory.path().to_owned());
        assert_eq!(
            profile.load_notification_preferences().unwrap_or_default(),
            NotificationPreferences::default()
        );
    }

    #[test]
    fn notification_preferences_survive_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(directory.path().to_owned());
        assert!(profile.load().is_ok());
        let origin = Origin::parse("https://voice.example").unwrap();
        let channel = ConversationTarget::Channel("general".to_owned());
        let direct = ConversationTarget::Direct("dm-1".to_owned());
        let mut preferences = NotificationPreferences::default();
        preferences.set_server_level(&origin, NotificationLevel::All);
        preferences.set_conversation_level(&origin, &channel, NotificationLevel::Muted);
        preferences.set_conversation_level(&origin, &direct, NotificationLevel::MentionsAndDms);
        profile.save_notification_preferences(&preferences).unwrap();
        drop(profile);

        let reopened = Profile::new(directory.path().to_owned());
        let loaded = reopened
            .load_notification_preferences()
            .unwrap_or_else(|error| panic!("{}", error.message()));
        assert_eq!(loaded, preferences);
        assert_eq!(loaded.server_level(&origin), NotificationLevel::All);
        assert_eq!(
            loaded.conversation_override(&origin, &channel),
            Some(NotificationLevel::Muted)
        );
        assert_eq!(
            loaded.effective_level(&origin, &direct),
            NotificationLevel::MentionsAndDms
        );
    }

    #[test]
    fn invalid_notification_preferences_are_rejected() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(
            directory.path().join("notifications.json"),
            r#"{"servers":{"https://voice.example/":{"level":"loud"}}}"#,
        )
        .unwrap();
        let profile = Profile::new(directory.path().to_owned());
        assert!(matches!(
            profile.load_notification_preferences(),
            Err(ProfileError::Invalid)
        ));
    }

    #[test]
    fn notification_preferences_require_loaded_profile_to_save() {
        let directory = tempfile::tempdir().unwrap();
        let profile = Profile::new(directory.path().to_owned());
        assert!(
            profile
                .save_notification_preferences(&NotificationPreferences::default())
                .is_err()
        );
    }
}
