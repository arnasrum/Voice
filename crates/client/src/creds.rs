use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

use crate::{api::Origin, profile::SavedMembership};

const SERVICE: &str = "voice-client";
const PROBE_ACCOUNT: &str = "__probe__";

pub trait CredentialStore: Send + Sync {
    fn available(&self) -> bool;
    fn get(&self, account: &str) -> Option<String>;
    fn set(&self, account: &str, token: &str) -> bool;
    fn delete(&self, account: &str);
}

#[derive(Clone, Copy)]
enum Backend {
    /// macOS data-protection keychain items with a user-presence access control.
    #[cfg(target_os = "macos")]
    Biometric,
    /// The file-based keychain (macOS) or platform credential store.
    Legacy,
}

pub struct KeyringStore {
    /// Set once a backend has answered a probe successfully; failures are
    /// retried on the next call (e.g. a keychain unlocked after startup).
    backend: Mutex<Option<Backend>>,
}

impl KeyringStore {
    pub fn new() -> Self {
        Self {
            backend: Mutex::new(None),
        }
    }

    fn backend(&self) -> Option<Backend> {
        if let Ok(cached) = self.backend.lock()
            && let Some(backend) = *cached
        {
            return Some(backend);
        }
        #[cfg(target_os = "macos")]
        let preferred = macos::probe().then_some(Backend::Biometric);
        #[cfg(not(target_os = "macos"))]
        let preferred = None;
        let backend = preferred.or_else(|| legacy_probe().then_some(Backend::Legacy))?;
        if let Ok(mut cached) = self.backend.lock() {
            *cached = Some(backend);
        }
        Some(backend)
    }

    /// Moves an existing file-based keychain token into the protected store.
    #[cfg(target_os = "macos")]
    fn migrate_legacy(account: &str) -> Option<String> {
        let token = legacy_get(account)?;
        store_protected(account, &token);
        Some(token)
    }
}

/// Stores a token in the protected keychain and removes any legacy item once
/// the protected write succeeds.
#[cfg(target_os = "macos")]
fn store_protected(account: &str, token: &str) -> bool {
    let stored = macos::set(account, token);
    if stored {
        legacy_delete(account);
    }
    stored
}

fn entry(account: &str) -> Option<keyring::Entry> {
    keyring::Entry::new(SERVICE, account).ok()
}

fn legacy_probe() -> bool {
    let Some(entry) = entry(PROBE_ACCOUNT) else {
        return false;
    };
    let set_ok = entry.set_password("probe").is_ok();
    let get_ok = entry.get_password().is_ok_and(|value| value == "probe");
    let _ = entry.delete_credential();
    set_ok && get_ok
}

fn legacy_get(account: &str) -> Option<String> {
    entry(account)?.get_password().ok()
}

fn legacy_set(account: &str, token: &str) -> bool {
    entry(account).is_some_and(|entry| entry.set_password(token).is_ok())
}

fn legacy_delete(account: &str) {
    if let Some(entry) = entry(account) {
        let _ = entry.delete_credential();
    }
}

/// macOS data-protection keychain items protected by user presence (Touch ID,
/// Apple Watch, or the login password on Macs without Touch ID). Requires the
/// keychain-access-groups entitlement from an embedded provisioning profile;
/// `probe` fails without it and the store falls back to the legacy keychain.
#[cfg(target_os = "macos")]
mod macos {
    use super::{PROBE_ACCOUNT, SERVICE};
    use security_framework::passwords::{
        AccessControlOptions, PasswordOptions, delete_generic_password_options, generic_password,
        set_generic_password_options,
    };
    use security_framework_sys::base::errSecItemNotFound;

    pub enum Read {
        Found(String),
        Missing,
        Unavailable,
    }

    fn options(account: &str) -> PasswordOptions {
        let mut options = PasswordOptions::new_generic_password(SERVICE, account);
        options.use_protected_keychain();
        options
    }

    /// Adds, reads, and removes a plain item: no access control, so probing
    /// never prompts for authentication.
    pub fn probe() -> bool {
        let ok = set_generic_password_options(b"probe", options(PROBE_ACCOUNT)).is_ok()
            && generic_password(options(PROBE_ACCOUNT)).is_ok_and(|value| value == b"probe");
        let _ = delete_generic_password_options(options(PROBE_ACCOUNT));
        ok
    }

    pub fn get(account: &str) -> Read {
        match generic_password(options(account)) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(token) => Read::Found(token),
                Err(_) => Read::Unavailable,
            },
            Err(error) if error.code() == errSecItemNotFound => Read::Missing,
            Err(_) => Read::Unavailable,
        }
    }

    pub fn set(account: &str, token: &str) -> bool {
        // Recreate so an existing item always carries the access control.
        let _ = delete_generic_password_options(options(account));
        let mut options = options(account);
        options.set_access_control_options(AccessControlOptions::USER_PRESENCE);
        set_generic_password_options(token.as_bytes(), options).is_ok()
    }

    pub fn delete(account: &str) {
        let _ = delete_generic_password_options(options(account));
    }
}

impl CredentialStore for KeyringStore {
    fn available(&self) -> bool {
        self.backend().is_some()
    }

    fn get(&self, account: &str) -> Option<String> {
        match self.backend() {
            #[cfg(target_os = "macos")]
            Some(Backend::Biometric) => match macos::get(account) {
                macos::Read::Found(token) => Some(token),
                // A cancelled or failed prompt must not fall back to the
                // legacy keychain and bypass the access control.
                macos::Read::Unavailable => None,
                macos::Read::Missing => Self::migrate_legacy(account),
            },
            // Reads keep working directly when the probe cannot write, as before.
            _ => legacy_get(account),
        }
    }

    fn set(&self, account: &str, token: &str) -> bool {
        match self.backend() {
            #[cfg(target_os = "macos")]
            Some(Backend::Biometric) => store_protected(account, token),
            Some(Backend::Legacy) => legacy_set(account, token),
            None => false,
        }
    }

    fn delete(&self, account: &str) {
        #[cfg(target_os = "macos")]
        if matches!(self.backend(), Some(Backend::Biometric)) {
            macos::delete(account);
        }
        legacy_delete(account);
    }
}

pub fn account(profile_dir: &Path, origin: &Origin) -> String {
    format!("{}|{}", profile_dir.display(), origin.as_str())
}

/// In-memory memberships from membership-file rows: a plain-text token in the
/// file wins, otherwise the token comes from the credential store. With
/// remember-me off, no stored token is loaded.
pub fn resolve(
    file: &[SavedMembership],
    remember_me: bool,
    store: &dyn CredentialStore,
    profile_dir: &Path,
) -> Vec<SavedMembership> {
    file.iter()
        .map(|membership| SavedMembership {
            origin: membership.origin.clone(),
            joined: membership.joined,
            token: if !remember_me {
                None
            } else if membership.token.is_some() {
                membership.token.clone()
            } else {
                let account = account(profile_dir, &membership.origin);
                store.get(&account)
            },
        })
        .collect()
}

/// Membership-file rows from in-memory memberships. When remembering and the
/// credential store works, tokens go to the store and rows carry none;
/// otherwise (store unavailable or a write failed) the row keeps the plain
/// token and its origin is reported as stored in plain text. Origins in
/// `stored_credentials` already have their current token in the store, so
/// they are not rewritten (a deleted store entry stays deleted until the
/// token changes or remember-me is toggled). Returns the rows and the
/// plain-text origins.
pub fn to_file(
    memberships: &[SavedMembership],
    remember_me: bool,
    stored_credentials: &HashSet<Origin>,
    store: &dyn CredentialStore,
    profile_dir: &Path,
) -> (Vec<SavedMembership>, Vec<Origin>) {
    let available = remember_me && store.available();
    let mut plaintext = Vec::new();
    let rows = memberships
        .iter()
        .map(|membership| {
            let token = match (&membership.token, available) {
                (Some(_), true) if stored_credentials.contains(&membership.origin) => None,
                (Some(token), true) => {
                    let account = account(profile_dir, &membership.origin);
                    if store.set(&account, token) {
                        None
                    } else {
                        plaintext.push(membership.origin.clone());
                        Some(token.clone())
                    }
                }
                (Some(token), false) if remember_me => {
                    plaintext.push(membership.origin.clone());
                    Some(token.clone())
                }
                _ => None,
            };
            SavedMembership {
                origin: membership.origin.clone(),
                token,
                joined: membership.joined,
            }
        })
        .collect();
    (rows, plaintext)
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, path::PathBuf, sync::Mutex};

    use super::*;

    struct MemoryStore {
        available: bool,
        values: Mutex<HashMap<String, String>>,
    }

    impl MemoryStore {
        fn new(available: bool) -> Self {
            Self {
                available,
                values: Mutex::new(HashMap::new()),
            }
        }
    }

    impl CredentialStore for MemoryStore {
        fn available(&self) -> bool {
            self.available
        }

        fn get(&self, account: &str) -> Option<String> {
            self.values.lock().unwrap().get(account).cloned()
        }

        fn set(&self, account: &str, token: &str) -> bool {
            if !self.available {
                return false;
            }
            self.values
                .lock()
                .unwrap()
                .insert(account.to_owned(), token.to_owned());
            true
        }

        fn delete(&self, account: &str) {
            self.values.lock().unwrap().remove(account);
        }
    }

    fn membership(token: Option<&str>) -> SavedMembership {
        SavedMembership {
            origin: Origin::parse("https://voice.example").unwrap(),
            token: token.map(str::to_owned),
            joined: true,
        }
    }

    #[test]
    fn file_rows_store_tokens_in_keychain_when_available() {
        let store = MemoryStore::new(true);
        let dir = PathBuf::from("/tmp/profile");
        let (rows, plaintext) = to_file(
            &[membership(Some("tok"))],
            true,
            &HashSet::new(),
            &store,
            &dir,
        );
        assert!(plaintext.is_empty());
        assert_eq!(rows[0].token, None);
        let account = account(&dir, &rows[0].origin);
        assert_eq!(store.get(&account).as_deref(), Some("tok"));
        // And resolution restores the runtime token from the store.
        let resolved = resolve(&rows, true, &store, &dir);
        assert_eq!(resolved[0].token.as_deref(), Some("tok"));
    }

    #[test]
    fn file_rows_keep_plain_token_with_warning_when_store_unavailable() {
        let store = MemoryStore::new(false);
        let dir = PathBuf::from("/tmp/profile");
        let (rows, plaintext) = to_file(
            &[membership(Some("tok"))],
            true,
            &HashSet::new(),
            &store,
            &dir,
        );
        assert_eq!(rows[0].token.as_deref(), Some("tok"));
        assert_eq!(plaintext.len(), 1);
        assert!(plaintext[0] == rows[0].origin);
    }

    #[test]
    fn remember_off_stores_nothing_and_loads_nothing() {
        let store = MemoryStore::new(true);
        let dir = PathBuf::from("/tmp/profile");
        let (rows, plaintext) = to_file(
            &[membership(Some("tok"))],
            false,
            &HashSet::new(),
            &store,
            &dir,
        );
        assert_eq!(rows[0].token, None);
        assert!(plaintext.is_empty());
        assert!(store.values.lock().unwrap().is_empty());

        let stored = [membership(Some("tok"))];
        let resolved = resolve(&stored, false, &store, &dir);
        assert_eq!(resolved[0].token, None);
    }

    #[test]
    fn resolve_prefers_file_token_then_store() {
        let store = MemoryStore::new(true);
        let dir = PathBuf::from("/tmp/profile");
        let origin = Origin::parse("https://voice.example").unwrap();
        store.set(&account(&dir, &origin), "keychain-tok");
        let resolved = resolve(&[membership(None)], true, &store, &dir);
        assert_eq!(resolved[0].token.as_deref(), Some("keychain-tok"));
        let resolved = resolve(&[membership(Some("file-tok"))], true, &store, &dir);
        assert_eq!(resolved[0].token.as_deref(), Some("file-tok"));
    }

    #[test]
    fn already_stored_tokens_are_not_rewritten() {
        let store = MemoryStore::new(true);
        let dir = PathBuf::from("/tmp/profile");
        let origin = Origin::parse("https://voice.example").unwrap();
        let account = account(&dir, &origin);
        store.set(&account, "store-tok");
        store.delete(&account);
        // The origin is marked stored, so to_file leaves the (deleted) store
        // entry alone and writes no plain token.
        let stored: HashSet<Origin> = [origin].into_iter().collect();
        let (rows, plaintext) = to_file(&[membership(Some("tok"))], true, &stored, &store, &dir);
        assert_eq!(rows[0].token, None);
        assert!(plaintext.is_empty());
        assert_eq!(store.get(&account), None);
    }
}
