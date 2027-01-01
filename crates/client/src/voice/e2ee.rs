//! End-to-end media encryption: one MLS group per call roster and SFrame
//! per-sender frame encryption (RFC 9420 + RFC 9605).
//!
//! The call roster is small and changes rarely, so every roster change creates
//! a fresh MLS group: the deterministic leader adds all other members with
//! their fresh KeyPackages and broadcasts one Welcome. The host only relays
//! opaque KeyPackages and Welcomes.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use openmls::prelude::{
    Capabilities, Ciphersuite, CredentialType, CredentialWithKey, Extensions, GroupId, KeyPackage,
    KeyPackageIn, MlsGroup, MlsGroupCreateConfig, MlsGroupJoinConfig, MlsMessageBodyIn,
    MlsMessageIn, OpenMlsProvider, PURE_PLAINTEXT_WIRE_FORMAT_POLICY, ProtocolVersion,
    StagedWelcome,
    tls_codec::{Deserialize, Serialize},
};
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use sframe::{
    CipherSuite,
    frame::{EncryptedFrame, MediaFrame, MonotonicCounter},
    key::{DecryptionKey, EncryptionKey},
    mls::{MlsExporter, MlsKeyId, MlsKeyIdBitRange},
};
use tokio::sync::watch;
use uuid::Uuid;
use voice_protocol::{E2eeMember, VoiceRequest};

const ML_CIPHERSUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMP256_AES128GCM_SHA256_P256;
const SFRAME_CIPHERSUITE: CipherSuite = CipherSuite::AesGcm128Sha256;
fn key_id_bits() -> MlsKeyIdBitRange {
    MlsKeyIdBitRange::new(8, 8)
}
/// Keep old epoch decryption keys long enough for in-flight media and NACKs.
const OLD_KEY_GRACE: Duration = Duration::from_secs(10);

pub(crate) trait FrameCipher: Send + Sync {
    fn decrypt_frame(&self, payload: &[u8]) -> Option<Vec<u8>>;
}

#[derive(Clone, Default)]
pub(crate) struct E2eeView {
    pub(crate) encrypted: bool,
    pub(crate) error: Option<String>,
    /// Shared across all members of the current MLS epoch; compare
    /// out-of-band to detect a host injecting/replacing a member.
    pub(crate) verification: Option<String>,
}

type KeyStore = HashMap<u64, DecryptionKey>;

struct GroupKeys {
    encrypt: EncryptionKey,
    counter: MonotonicCounter,
    decrypt: KeyStore,
    verification: String,
}

#[derive(Clone)]
struct Roster {
    version: u64,
    members: Vec<E2eeMember>,
    member_ids: Vec<String>,
    leader: Option<Uuid>,
}

struct Inner {
    member_id: Uuid,
    provider: OpenMlsRustCrypto,
    signer: SignatureKeyPair,
    credential: CredentialWithKey,
    roster: Option<Roster>,
    group: Option<GroupKeys>,
    old_keys: Vec<(Instant, KeyStore)>,
    packages: HashMap<Uuid, Vec<u8>>,
    outbound: VecDeque<VoiceRequest>,
    key_sent_version: Option<u64>,
    server_supported: Option<bool>,
    legacy_server: bool,
    error: Option<String>,
}

pub(crate) struct E2ee {
    inner: Mutex<Inner>,
    view: watch::Sender<E2eeView>,
}

impl FrameCipher for E2ee {
    fn decrypt_frame(&self, payload: &[u8]) -> Option<Vec<u8>> {
        self.decrypt_audio(payload)
    }
}

impl E2ee {
    pub(crate) fn new(member_id: Option<Uuid>) -> Option<Arc<Self>> {
        let member_id = member_id?;
        let provider = OpenMlsRustCrypto::default();
        let signer = SignatureKeyPair::new(ML_CIPHERSUITE.signature_algorithm()).ok()?;
        let credential = CredentialWithKey {
            credential: openmls::prelude::BasicCredential::new(member_id.as_bytes().to_vec())
                .into(),
            signature_key: signer.to_public_vec().into(),
        };
        let (view, _) = watch::channel(E2eeView::default());
        Some(Arc::new(Self {
            inner: Mutex::new(Inner {
                member_id,
                provider,
                signer,
                credential,
                roster: None,
                group: None,
                old_keys: Vec::new(),
                packages: HashMap::new(),
                outbound: VecDeque::new(),
                key_sent_version: None,
                server_supported: None,
                legacy_server: false,
                error: None,
            }),
            view,
        }))
    }

    pub(crate) fn view(&self) -> watch::Receiver<E2eeView> {
        self.view.subscribe()
    }

    pub(crate) fn on_capabilities(&self, supported: bool) {
        let mut inner = self.inner.lock().unwrap();
        inner.server_supported = Some(supported);
        if !supported {
            inner.legacy_server = true;
            inner.error = Some("This server does not support end-to-end encryption.".into());
        }
        drop(inner);
        self.publish_view();
    }

    /// New servers send `E2eeCapabilities` before the SDP offer. If none has
    /// arrived when the offer does, the server predates encryption support.
    pub(crate) fn on_offer_received(&self) {
        let mut inner = self.inner.lock().unwrap();
        if inner.server_supported.is_none() {
            inner.server_supported = Some(false);
            inner.legacy_server = true;
            inner.error = Some("This server does not support end-to-end encryption.".into());
        }
        drop(inner);
        self.publish_view();
    }

    pub(crate) fn on_roster(&self, version: u64, members: Vec<E2eeMember>, leader: Option<String>) {
        let mut inner = self.inner.lock().unwrap();
        let own = inner.member_id.to_string();
        let mut member_ids: Vec<String> = members.iter().map(|m| m.member_id.clone()).collect();
        member_ids.sort();
        if !member_ids.contains(&own) {
            inner.error =
                Some("The host reported an encryption roster without this member.".into());
            drop(inner);
            self.publish_view();
            return;
        }
        let leader = leader.and_then(|id| Uuid::parse_str(&id).ok());
        let same_roster = inner
            .roster
            .as_ref()
            .is_some_and(|old| old.version == version && old.member_ids == member_ids);
        let changed = !same_roster;
        // Stop encrypting with the previous group as soon as membership may
        // have changed; retain its decryption keys for in-flight frames.
        if changed || inner.roster.is_none() {
            if let Some(group) = inner.group.take() {
                inner.old_keys.push((Instant::now(), group.decrypt));
            }
        }
        if changed || inner.roster.is_none() {
            inner.packages.clear();
            inner.key_sent_version = None;
        }
        inner.roster = Some(Roster {
            version,
            members: members.clone(),
            member_ids,
            leader,
        });
        inner.error = None;
        let is_leader = leader == Some(inner.member_id);
        if is_leader && same_roster && inner.group.is_some() {
            // Duplicate roster delivery must not rebuild an established group
            // and reset send keys or emit a second Welcome.
            drop(inner);
            self.publish_view();
            return;
        }
        if is_leader {
            if members.len() == 1 {
                if let Err(error) = Self::install_leader_group(&mut inner) {
                    inner.error = Some(error);
                }
            } else {
                let needed: Vec<Uuid> = members
                    .iter()
                    .filter(|member| member.member_id != own)
                    .filter_map(|member| Uuid::parse_str(&member.member_id).ok())
                    .collect();
                if needed.iter().all(|id| inner.packages.contains_key(id)) {
                    if let Err(error) = Self::install_leader_group(&mut inner) {
                        inner.error = Some(error);
                    }
                }
            }
        } else if inner.key_sent_version != Some(version) {
            match Self::make_key_package(&mut inner) {
                Ok(package) => {
                    inner.key_sent_version = Some(version);
                    inner
                        .outbound
                        .push_back(VoiceRequest::E2eeKeyPackage { version, package });
                }
                Err(error) => inner.error = Some(error),
            }
        }
        drop(inner);
        self.publish_view();
    }

    pub(crate) fn on_key_package(&self, version: u64, member_id: &str, package: Vec<u8>) {
        let mut inner = self.inner.lock().unwrap();
        let Some(roster) = inner.roster.clone() else {
            return;
        };
        if version != roster.version || roster.leader != Some(inner.member_id) {
            return;
        }
        let Some(member) = Uuid::parse_str(member_id).ok() else {
            return;
        };
        if member == inner.member_id
            || !roster.member_ids.contains(&member_id.to_owned())
            || inner.group.is_some()
        {
            return;
        }
        inner.packages.insert(member, package);
        let needed: Vec<Uuid> = roster
            .members
            .iter()
            .filter(|member| member.member_id != inner.member_id.to_string())
            .filter_map(|member| Uuid::parse_str(&member.member_id).ok())
            .collect();
        if needed.is_empty() || !needed.iter().all(|id| inner.packages.contains_key(id)) {
            return;
        }
        if let Err(error) = Self::install_leader_group(&mut inner) {
            inner.error = Some(error);
        }
        drop(inner);
        self.publish_view();
    }

    pub(crate) fn on_welcome(
        &self,
        version: u64,
        from: &str,
        members: Vec<String>,
        welcome: Vec<u8>,
    ) {
        let mut inner = self.inner.lock().unwrap();
        let Some(roster) = inner.roster.clone() else {
            return;
        };
        if version != roster.version
            || roster.leader.map(|id| id.to_string()).as_deref() != Some(from)
            || inner.group.is_some()
        {
            return;
        }
        let mut supplied = members.clone();
        supplied.sort();
        if supplied != roster.member_ids {
            inner.error = Some("Encrypted group membership did not match the call roster.".into());
            drop(inner);
            self.publish_view();
            return;
        }
        match Self::join_group(&inner, &welcome, &roster) {
            Ok(group) => {
                if let Some(old) = inner.group.replace(group) {
                    inner.old_keys.push((Instant::now(), old.decrypt));
                }
                inner.error = None;
            }
            Err(error) => inner.error = Some(error),
        }
        drop(inner);
        self.publish_view();
    }

    pub(crate) fn on_error(&self, message: String) {
        let mut inner = self.inner.lock().unwrap();
        inner.error = Some(message);
        drop(inner);
        self.publish_view();
    }

    pub(crate) fn next_request(&self) -> Option<VoiceRequest> {
        self.inner.lock().unwrap().outbound.pop_front()
    }

    pub(crate) fn encrypt_frame(&self, payload: &[u8]) -> Option<Vec<u8>> {
        self.encrypt_audio(payload)
    }

    /// Encrypt one encoded audio frame. `None` means encryption is required but
    /// not ready, so the frame must not be sent as plaintext.
    pub(crate) fn encrypt_audio(&self, payload: &[u8]) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock().unwrap();
        if inner.legacy_server {
            return Some(payload.to_vec());
        }
        if inner.server_supported != Some(true) {
            return None;
        }
        let Some(group) = inner.group.as_mut() else {
            return None;
        };
        let frame = MediaFrame::try_new(&mut group.counter, payload).ok()?;
        let encrypted = frame.encrypt(&group.encrypt).ok()?;
        Some(encrypted.as_ref().to_vec())
    }

    /// Decrypt one encoded audio frame. `None` means the frame cannot be
    /// authenticated with the current or recently retired group keys.
    pub(crate) fn decrypt_audio(&self, payload: &[u8]) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock().unwrap();
        if inner.legacy_server {
            return Some(payload.to_vec());
        }
        if inner.server_supported != Some(true) {
            return None;
        }
        let frame = EncryptedFrame::try_new(&payload).ok()?;
        let now = Instant::now();
        inner
            .old_keys
            .retain(|(at, _)| now.saturating_duration_since(*at) <= OLD_KEY_GRACE);
        let attempt = |keys: &KeyStore| {
            frame
                .decrypt(keys)
                .ok()
                .map(|plain| plain.payload().to_vec())
        };
        if let Some(group) = inner.group.as_ref()
            && let Some(plain) = attempt(&group.decrypt)
        {
            return Some(plain);
        }
        inner.old_keys.iter().find_map(|(_, keys)| attempt(keys))
    }

    #[cfg(test)]
    pub(crate) fn is_encrypted(&self) -> bool {
        let inner = self.inner.lock().unwrap();
        !inner.legacy_server && inner.server_supported == Some(true) && inner.group.is_some()
    }

    fn publish_view(&self) {
        let inner = self.inner.lock().unwrap();
        let encrypted =
            !inner.legacy_server && inner.server_supported == Some(true) && inner.group.is_some();
        let verification = if encrypted {
            inner.group.as_ref().map(|group| group.verification.clone())
        } else {
            None
        };
        let view = E2eeView {
            encrypted,
            error: inner.error.clone(),
            verification,
        };
        self.view.send_replace(view);
    }

    fn make_key_package(inner: &mut Inner) -> Result<Vec<u8>, String> {
        let bundle = KeyPackage::builder()
            .key_package_extensions(Extensions::empty())
            .leaf_node_capabilities(capabilities())
            .build(
                ML_CIPHERSUITE,
                &inner.provider,
                &inner.signer,
                inner.credential.clone(),
            )
            .map_err(|error| format!("Could not create an encryption key package: {error}"))?;
        bundle
            .key_package()
            .tls_serialize_detached()
            .map_err(|error| format!("Could not serialize an encryption key package: {error}"))
    }

    fn install_leader_group(inner: &mut Inner) -> Result<(), String> {
        let roster = inner
            .roster
            .as_ref()
            .ok_or("No encryption roster.")?
            .clone();
        let own = inner.member_id.to_string();
        let mut packages = Vec::new();
        for member in &roster.member_ids {
            if member == &own {
                continue;
            }
            let Some(bytes) = inner
                .packages
                .get(&Uuid::parse_str(member).map_err(|_| "Invalid roster member.")?)
            else {
                return Err("Waiting for encryption key packages.".into());
            };
            let parsed = KeyPackageIn::tls_deserialize(&mut bytes.as_slice())
                .map_err(|error| format!("Invalid encryption key package: {error}"))?;
            packages.push(
                parsed
                    .validate(inner.provider.crypto(), ProtocolVersion::Mls10)
                    .map_err(|error| format!("Invalid encryption key package: {error}"))?,
            );
        }
        let config = MlsGroupCreateConfig::builder()
            .ciphersuite(ML_CIPHERSUITE)
            .capabilities(capabilities())
            .use_ratchet_tree_extension(true)
            .wire_format_policy(PURE_PLAINTEXT_WIRE_FORMAT_POLICY)
            .build();
        let group_id = GroupId::from_slice(Uuid::new_v4().as_bytes());
        let mut group = MlsGroup::new_with_group_id(
            &inner.provider,
            &inner.signer,
            &config,
            group_id,
            inner.credential.clone(),
        )
        .map_err(|error| format!("Could not create the encryption group: {error}"))?;
        let welcome = if packages.is_empty() {
            None
        } else {
            let (_, welcome, _) = group
                .add_members(&inner.provider, &inner.signer, &packages)
                .map_err(|error| {
                    format!("Could not add members to the encryption group: {error}")
                })?;
            group
                .merge_pending_commit(&inner.provider)
                .map_err(|error| format!("Could not commit the encryption group: {error}"))?;
            Some(
                welcome
                    .tls_serialize_detached()
                    .map_err(|error| format!("Could not serialize encryption welcome: {error}"))?,
            )
        };
        check_members(&group, &roster.member_ids)?;
        let (encrypt, decrypt, verification) = derive_keys(&group, &inner.provider)?;
        let version = roster.version;
        if let Some(old) = inner.group.replace(GroupKeys {
            encrypt,
            counter: MonotonicCounter::default(),
            decrypt,
            verification,
        }) {
            inner.old_keys.push((Instant::now(), old.decrypt));
        }
        if let Some(welcome) = welcome {
            inner.outbound.push_back(VoiceRequest::E2eeWelcome {
                version,
                members: roster.member_ids.clone(),
                welcome,
            });
        }
        Ok(())
    }

    fn join_group(inner: &Inner, bytes: &[u8], roster: &Roster) -> Result<GroupKeys, String> {
        let mut input = bytes;
        let message = MlsMessageIn::tls_deserialize(&mut input)
            .map_err(|error| format!("Invalid encryption welcome: {error}"))?;
        let MlsMessageBodyIn::Welcome(welcome) = message.extract() else {
            return Err("The encrypted welcome had the wrong message type.".into());
        };
        let config = MlsGroupJoinConfig::builder()
            .use_ratchet_tree_extension(true)
            .wire_format_policy(PURE_PLAINTEXT_WIRE_FORMAT_POLICY)
            .build();
        let staged = StagedWelcome::build_from_welcome(&inner.provider, &config, welcome)
            .map_err(|error| format!("Could not process the encryption welcome: {error}"))?
            .replace_old_group()
            .build()
            .map_err(|error| format!("Could not build the encryption group: {error}"))?;
        let group = staged
            .into_group(&inner.provider)
            .map_err(|error| format!("Could not join the encryption group: {error}"))?;
        check_members(&group, &roster.member_ids)?;
        let (encrypt, decrypt, verification) = derive_keys(&group, &inner.provider)?;
        Ok(GroupKeys {
            encrypt,
            counter: MonotonicCounter::default(),
            decrypt,
            verification,
        })
    }
}

fn capabilities() -> Capabilities {
    Capabilities::builder()
        .versions(vec![ProtocolVersion::Mls10])
        .ciphersuites(vec![ML_CIPHERSUITE])
        .extensions(vec![])
        .proposals(vec![])
        .credentials(vec![CredentialType::Basic])
        .build()
}

fn credential_member(credential: &openmls::prelude::Credential) -> Option<String> {
    let bytes: [u8; 16] = credential.serialized_content().try_into().ok()?;
    Some(Uuid::from_bytes(bytes).to_string())
}

fn check_members(group: &MlsGroup, expected: &[String]) -> Result<(), String> {
    let mut actual: Vec<String> = Vec::new();
    for member in group.members() {
        actual.push(
            credential_member(&member.credential)
                .ok_or("An encryption group member had an invalid identity.")?,
        );
    }
    actual.sort();
    let mut expected = expected.to_vec();
    expected.sort();
    if actual != expected {
        return Err("The encrypted group membership did not match the call roster.".into());
    }
    Ok(())
}

struct GroupExporter<'a> {
    group: &'a MlsGroup,
    provider: &'a OpenMlsRustCrypto,
}

impl MlsExporter for GroupExporter<'_> {
    type BaseKey = Vec<u8>;
    type Error = openmls::prelude::ExportSecretError;

    fn export_secret(
        &self,
        label: &str,
        context: &[u8],
        key_length: usize,
    ) -> Result<Self::BaseKey, Self::Error> {
        self.group
            .export_secret(self.provider.crypto(), label, context, key_length)
            .map(|secret| secret.as_ref().to_vec())
    }
}

fn derive_keys(
    group: &MlsGroup,
    provider: &OpenMlsRustCrypto,
) -> Result<(EncryptionKey, KeyStore, String), String> {
    let exporter = GroupExporter { group, provider };
    let epoch = group.epoch().as_u64();
    let own_leaf = group.own_leaf_index();
    let mut decrypt = HashMap::new();
    let mut encrypt = None;
    for member in group.members() {
        let key_id = MlsKeyId::try_new(0_u64, epoch, u64::from(member.index.u32()), key_id_bits())
            .map_err(|error| format!("Could not derive an encryption key id: {error}"))?;
        let key = DecryptionKey::derive_from_mls(SFRAME_CIPHERSUITE, &exporter, key_id)
            .map_err(|error| format!("Could not derive an encryption key: {error}"))?;
        decrypt.insert(key_id.into(), key);
        if member.index == own_leaf {
            encrypt = Some(
                EncryptionKey::derive_from_mls(SFRAME_CIPHERSUITE, &exporter, key_id)
                    .map_err(|error| format!("Could not derive the sender key: {error}"))?,
            );
        }
    }
    let encrypt = encrypt.ok_or("The encryption group did not contain this member.")?;
    let code = exporter
        .export_secret("voice e2ee verification code", &[], 6)
        .map_err(|error| format!("Could not derive the encryption verification code: {error}"))?;
    let verification = format!(
        "{:02X}{:02X}-{:02X}{:02X}-{:02X}{:02X}",
        code[0], code[1], code[2], code[3], code[4], code[5]
    );
    Ok((encrypt, decrypt, verification))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> [Uuid; 3] {
        [
            Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap(),
            Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap(),
            Uuid::parse_str("00000000-0000-0000-0000-000000000003").unwrap(),
        ]
    }

    fn members(ids: &[Uuid]) -> Vec<E2eeMember> {
        ids.iter()
            .map(|id| E2eeMember {
                member_id: id.to_string(),
                display_name: id.to_string(),
            })
            .collect()
    }

    fn clients(ids: &[Uuid]) -> Vec<Arc<E2ee>> {
        ids.iter()
            .map(|id| E2ee::new(Some(*id)).expect("client"))
            .collect()
    }

    fn deliver(clients: &[Arc<E2ee>], leader: Uuid) {
        let leader_index = clients
            .iter()
            .position(|client| client.inner.lock().unwrap().member_id == leader)
            .unwrap();
        for _ in 0..16 {
            let mut progressed = false;
            for (index, client) in clients.iter().enumerate() {
                while let Some(request) = client.next_request() {
                    progressed = true;
                    match request {
                        VoiceRequest::E2eeKeyPackage { version, package } => {
                            clients[leader_index].on_key_package(
                                version,
                                &clients[index].inner.lock().unwrap().member_id.to_string(),
                                package,
                            );
                        }
                        VoiceRequest::E2eeWelcome {
                            version,
                            members,
                            welcome,
                        } => {
                            for (other, peer) in clients.iter().enumerate() {
                                if other != leader_index {
                                    peer.on_welcome(
                                        version,
                                        &leader.to_string(),
                                        members.clone(),
                                        welcome.clone(),
                                    );
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            if !progressed {
                break;
            }
        }
    }

    fn setup(ids: &[Uuid], version: u64) -> Vec<Arc<E2ee>> {
        let clients = clients(ids);
        let roster = members(ids);
        let leader = *ids.iter().min().unwrap();
        for client in &clients {
            client.on_capabilities(true);
            client.on_roster(version, roster.clone(), Some(leader.to_string()));
        }
        deliver(&clients, leader);
        clients
    }

    #[test]
    fn roster_handshake_yields_shared_sframe_keys_without_plaintext() {
        let ids = ids();
        let clients = setup(&ids, 2);
        for client in &clients {
            assert!(
                client.is_encrypted(),
                "client stayed unencrypted: {:?}",
                client.view().borrow().error
            );
        }
        let codes: Vec<String> = clients
            .iter()
            .map(|client| {
                client
                    .view()
                    .borrow()
                    .verification
                    .clone()
                    .expect("verification code")
            })
            .collect();
        assert!(
            codes
                .iter()
                .all(|code| code.len() == 14 && code == &codes[0]),
            "verification codes differ: {codes:?}"
        );
        let payload = b"opus frame payload";
        let encrypted = clients[0].encrypt_audio(payload).expect("encrypt");
        assert_ne!(encrypted.as_slice(), payload.as_slice());
        for recipient in &clients[1..] {
            assert_eq!(
                recipient.decrypt_audio(&encrypted).as_deref(),
                Some(payload.as_slice())
            );
        }
        // A sender's own frame decrypts as well (loopback meetings).
        assert_eq!(
            clients[0].decrypt_audio(&encrypted).as_deref(),
            Some(payload.as_slice())
        );
    }

    #[test]
    fn removing_a_member_rekeys_and_retires_old_send_keys_immediately() {
        let ids = ids();
        let clients = setup(&ids, 2);
        let old = clients[0].encrypt_audio(b"before").expect("old encrypt");
        assert!(clients[2].decrypt_audio(&old).is_some());

        let remaining = [ids[0], ids[1]];
        let leader = remaining.iter().min().copied().unwrap();
        let roster = members(&remaining);
        let old_codes: Vec<Option<String>> = clients
            .iter()
            .map(|client| client.view().borrow().verification.clone())
            .collect();
        for index in 0..2 {
            clients[index].on_roster(3, roster.clone(), Some(leader.to_string()));
        }
        // Old key must not keep sending after a roster change.
        assert!(clients[0].encrypt_audio(b"gap").is_none());
        deliver(&clients[..2], leader);
        assert!(clients[0].is_encrypted() && clients[1].is_encrypted());
        let new_codes: Vec<Option<String>> = clients[..2]
            .iter()
            .map(|client| client.view().borrow().verification.clone())
            .collect();
        assert!(new_codes[0].is_some());
        assert_eq!(new_codes[0], new_codes[1]);
        assert_ne!(new_codes[0], old_codes[0], "rekey must change the code");
        let fresh = clients[0].encrypt_audio(b"after").expect("fresh encrypt");
        assert_eq!(
            clients[1].decrypt_audio(&fresh).as_deref(),
            Some(b"after".as_slice())
        );
        // In-flight frames from the previous epoch still decode briefly,
        // but a removed member cannot read the new epoch.
        assert_eq!(
            clients[1].decrypt_audio(&old).as_deref(),
            Some(b"before".as_slice())
        );
        assert!(clients[2].decrypt_audio(&fresh).is_none());
    }

    #[test]
    fn a_single_member_is_encrypted_without_a_welcome() {
        let id = ids()[0];
        let client = E2ee::new(Some(id)).unwrap();
        client.on_capabilities(true);
        client.on_roster(1, members(&[id]), Some(id.to_string()));
        assert!(client.is_encrypted());
        let encrypted = client.encrypt_audio(b"solo").expect("encrypt");
        assert_eq!(
            client.decrypt_audio(&encrypted).as_deref(),
            Some(b"solo".as_slice())
        );
    }

    #[test]
    fn duplicate_roster_and_key_package_do_not_rebuild_an_established_group() {
        let ids = ids();
        let clients = setup(&ids, 2);
        let leader = ids[0];
        let roster = members(&ids);
        let old = clients[0].encrypt_audio(b"before").expect("encrypt");
        // A repeated roster delivery for the same version must not create a
        // new group or emit another Welcome.
        clients[0].on_roster(2, roster.clone(), Some(leader.to_string()));
        clients[1].on_roster(2, roster, Some(leader.to_string()));
        assert!(clients[0].next_request().is_none());
        assert!(clients[1].next_request().is_none());
        // A late duplicate KeyPackage must not disturb the installed group.
        clients[0].on_key_package(2, &ids[1].to_string(), vec![0xff, 0x00]);
        assert!(clients[0].next_request().is_none());
        for client in &clients {
            assert!(client.is_encrypted(), "{:?}", client.view().borrow().error);
        }
        assert_eq!(
            clients[1].decrypt_audio(&old).as_deref(),
            Some(b"before".as_slice())
        );
        let fresh = clients[0].encrypt_audio(b"after").expect("fresh encrypt");
        assert_eq!(
            clients[1].decrypt_audio(&fresh).as_deref(),
            Some(b"after".as_slice())
        );
    }

    #[test]
    fn sframe_overhead_is_constant_for_audio_and_video_payloads() {
        let id = ids()[0];
        let client = E2ee::new(Some(id)).unwrap();
        client.on_capabilities(true);
        client.on_roster(1, members(&[id]), Some(id.to_string()));
        let mut overhead = None;
        for size in [80usize, 400, 1200] {
            let payload = vec![0x5au8; size];
            let encrypted = client.encrypt_frame(&payload).expect("encrypt");
            let extra = encrypted.len() - size;
            assert_eq!(
                *overhead.get_or_insert(extra),
                extra,
                "SFrame overhead depends on payload size"
            );
            assert_eq!(
                client.decrypt_frame(&encrypted).as_deref(),
                Some(payload.as_slice())
            );
            let percent = 100.0 * extra as f64 / size as f64;
            eprintln!("sframe payload={size} overhead={extra} ({percent:.1}%)");
        }
        let extra = overhead.unwrap();
        assert!(extra <= 24, "SFrame overhead {extra} bytes exceeds budget");
        let pct_32kbps_20ms = 100.0 * extra as f64 / 80.0;
        assert!(
            pct_32kbps_20ms <= 30.0,
            "SFrame overhead {pct_32kbps_20ms:.1}% exceeds 30% at 32 kbps/20 ms"
        );
    }

    #[test]
    fn removing_a_member_rekey_time_is_bounded_and_decrypts_inflight_frames() {
        let ids = ids();
        let clients = setup(&ids, 2);
        let old = clients[0].encrypt_audio(b"inflight").expect("old encrypt");
        let remaining = [ids[0], ids[1]];
        let leader = remaining.iter().min().copied().unwrap();
        let roster = members(&remaining);
        let started = Instant::now();
        for index in 0..2 {
            clients[index].on_roster(3, roster.clone(), Some(leader.to_string()));
        }
        deliver(&clients[..2], leader);
        let elapsed = started.elapsed();
        eprintln!("in-process removal rekey: {:?}", elapsed);
        assert!(
            elapsed < Duration::from_secs(2),
            "in-process rekey took {:?}",
            elapsed
        );
        assert!(clients[0].is_encrypted() && clients[1].is_encrypted());
        // A stale in-flight frame still decrypts with the retained old key
        // while new send keys are already active.
        assert_eq!(
            clients[1].decrypt_audio(&old).as_deref(),
            Some(b"inflight".as_slice())
        );
        let fresh = clients[0].encrypt_audio(b"fresh").expect("fresh encrypt");
        assert!(clients[2].decrypt_audio(&fresh).is_none());
        assert_eq!(
            clients[1].decrypt_audio(&fresh).as_deref(),
            Some(b"fresh".as_slice())
        );
    }

    #[test]
    fn a_legacy_server_falls_back_without_claiming_encryption() {
        let client = E2ee::new(Some(ids()[0])).unwrap();
        client.on_offer_received();
        assert_eq!(
            client.encrypt_audio(b"legacy").as_deref(),
            Some(b"legacy".as_slice())
        );
        assert!(!client.is_encrypted());
        assert!(client.view().borrow().error.is_some());
    }
}
