//! Signed release feed, download and self-replacement for the desktop client.
//!
//! The feed is a stable HTTPS URL containing a base64 payload and an Ed25519
//! signature over the payload bytes. The payload lists per-platform assets
//! (HTTPS URL, SHA-256, binary or app-bundle tar.gz). Release builds set
//! VOICE_UPDATE_URL and VOICE_UPDATE_PUBLIC_KEY at compile time; debug builds
//! may override them at runtime for local testing.

use std::{
    collections::HashMap,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use ring::{
    digest,
    signature::{ED25519, UnparsedPublicKey},
};
use serde::{Deserialize, Serialize};
use url::Url;

pub const MAX_UPDATE_BYTES: usize = 256 * 1024 * 1024;
const MAX_MANIFEST_BYTES: usize = 1024 * 1024;
const MAX_RELEASE_MANIFEST_BYTES: usize = 512 * 1024;
pub const RELEASE_MANIFEST_TIMEOUT: Duration = Duration::from_secs(5);
const UPDATE_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
const RELEASE_MANIFEST_FILE: &str = "release-manifest.json";
const SERVER_UPDATE_DOC: &str = "self-hosting.md#update-the-server";
const CLIENT_UPDATE_DOC: &str = "release-updates.md#enabling-client-updates";

#[derive(Clone, Debug)]
pub struct UpdateConfig {
    pub url: String,
    pub public_key: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseConfig {
    pub url: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleaseRelation {
    Newer,
    Same,
    Older,
}

impl ReleaseConfig {
    pub fn docs_url(&self, doc: &str) -> Option<String> {
        docs_url_from_release_url(&self.url, doc)
    }
}

/// Resolve the public `releases.json` URL from `VOICE_RELEASES_URL` or as the
/// sibling of the update feed URL. The manifest is unsigned informational
/// data; update feeds keep their own Ed25519 verification.
pub fn release_config() -> Result<Option<ReleaseConfig>, String> {
    let explicit = setting("VOICE_RELEASES_URL", option_env!("VOICE_RELEASES_URL"));
    let raw = match explicit {
        Some(url) => url,
        None => {
            let Some(feed) = setting("VOICE_UPDATE_URL", option_env!("VOICE_UPDATE_URL")) else {
                return Ok(None);
            };
            release_manifest_sibling(&feed)?
        }
    };
    let parsed = Url::parse(&raw).map_err(|_| "The release manifest URL is invalid.".to_owned())?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(
            "The release manifest URL must be an HTTPS URL without credentials.".to_owned(),
        );
    }
    Ok(Some(ReleaseConfig { url: raw }))
}

fn release_manifest_sibling(feed_url: &str) -> Result<String, String> {
    let mut url = Url::parse(feed_url).map_err(|_| "The update feed URL is invalid.".to_owned())?;
    if url.scheme() != "https" || url.host_str().is_none() {
        return Err("The update feed URL must be an HTTPS URL without credentials.".to_owned());
    }
    let sibling = {
        let mut segments = url.path_segments_mut().map_err(|_| {
            "The update feed URL cannot be used to locate releases.json.".to_owned()
        })?;
        segments.pop();
        segments.push("releases.json");
        segments
    };
    drop(sibling);
    Ok(url.to_string())
}

fn docs_url_from_release_url(raw: &str, doc: &str) -> Option<String> {
    let parsed = Url::parse(raw).ok()?;
    if parsed.scheme() != "https"
        || parsed.host_str() != Some("github.com")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    let segments: Vec<_> = parsed.path_segments()?.collect();
    let releases = segments.iter().position(|segment| *segment == "releases")?;
    if releases < 2 {
        return None;
    }
    let repo = segments[..releases].join("/");
    Some(format!("https://github.com/{repo}/blob/main/docs/{doc}"))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ReleaseManifest {
    pub version: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub released_at: Option<String>,
    #[serde(default)]
    pub release_url: Option<String>,
    #[serde(default)]
    pub update: ReleaseLinks,
    #[serde(default)]
    pub server: ReleaseServer,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ReleaseLinks {
    #[serde(default)]
    pub feed_url: Option<String>,
    #[serde(default)]
    pub appcast_url: Option<String>,
    #[serde(default)]
    pub manifest_url: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct ReleaseServer {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub image: Option<String>,
    #[serde(default)]
    pub minimum_client_protocol: Option<u32>,
    #[serde(default)]
    pub minimum_client_version: Option<String>,
}

impl ReleaseManifest {
    pub fn server_version(&self) -> &str {
        let version = self.server.version.trim();
        if version.is_empty() {
            self.version.trim()
        } else {
            version
        }
    }

    fn validate(&self) -> Result<(), String> {
        if parse_version(&self.version).is_none() {
            return Err("The release manifest contains an invalid release version.".to_owned());
        }
        if parse_version(self.server_version()).is_none() {
            return Err("The release manifest contains an invalid server version.".to_owned());
        }
        Ok(())
    }

    pub fn docs_url(&self, doc: &str) -> Option<String> {
        self.release_url
            .as_deref()
            .and_then(|url| docs_url_from_release_url(url, doc))
            .or_else(|| {
                self.update
                    .manifest_url
                    .as_deref()
                    .and_then(|url| docs_url_from_release_url(url, doc))
            })
            .or_else(|| {
                self.update
                    .feed_url
                    .as_deref()
                    .and_then(|url| docs_url_from_release_url(url, doc))
            })
    }
}

pub fn compare_release(latest: &str, current: &str) -> Result<ReleaseRelation, String> {
    let latest =
        parse_version(latest).ok_or("The latest release version is invalid.".to_owned())?;
    let current =
        parse_version(current).ok_or("The server version is unavailable or invalid.".to_owned())?;
    Ok(if latest > current {
        ReleaseRelation::Newer
    } else if latest == current {
        ReleaseRelation::Same
    } else {
        ReleaseRelation::Older
    })
}

pub fn parse_release_manifest(document: &str) -> Result<ReleaseManifest, String> {
    if document.len() > MAX_RELEASE_MANIFEST_BYTES {
        return Err("The release manifest is too large.".to_owned());
    }
    let manifest: ReleaseManifest = serde_json::from_str(document)
        .map_err(|_| "The release manifest is not valid.".to_owned())?;
    manifest.validate()?;
    Ok(manifest)
}

pub fn fetch_release_manifest(
    config: &ReleaseConfig,
    timeout: Duration,
) -> Result<ReleaseManifest, String> {
    let parsed =
        Url::parse(&config.url).map_err(|_| "The release manifest URL is invalid.".to_owned())?;
    if parsed.scheme() != "https"
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err(
            "The release manifest URL must be an HTTPS URL without credentials.".to_owned(),
        );
    }
    let runtime = runtime()?;
    runtime.block_on(async move {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|_| "Could not create the release check client.".to_owned())?;
        let response = client
            .get(&config.url)
            .header(
                reqwest::header::USER_AGENT,
                format!("voice-client/{}", current_version()),
            )
            .send()
            .await
            .map_err(|_| "Could not reach the release manifest.".to_owned())?;
        if !response.status().is_success() {
            return Err("The release manifest returned an error.".to_owned());
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_RELEASE_MANIFEST_BYTES as u64)
        {
            return Err("The release manifest is too large.".to_owned());
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| "Could not read the release manifest.".to_owned())?;
        if bytes.len() > MAX_RELEASE_MANIFEST_BYTES {
            return Err("The release manifest is too large.".to_owned());
        }
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| "The release manifest is not valid UTF-8.".to_owned())?;
        parse_release_manifest(text)
    })
}

pub fn load_cached_release_manifest(profile_dir: &Path) -> Option<ReleaseManifest> {
    if profile_dir.as_os_str().is_empty() {
        return None;
    }
    let path = profile_dir.join(RELEASE_MANIFEST_FILE);
    let metadata = fs::metadata(&path).ok()?;
    if metadata.len() > MAX_RELEASE_MANIFEST_BYTES as u64 {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    parse_release_manifest(&text).ok()
}

pub fn save_cached_release_manifest(
    profile_dir: &Path,
    manifest: &ReleaseManifest,
) -> Result<(), String> {
    if profile_dir.as_os_str().is_empty() {
        return Ok(());
    }
    manifest.validate()?;
    fs::create_dir_all(profile_dir)
        .map_err(|_| "Could not create the profile directory for the release cache.".to_owned())?;
    let path = profile_dir.join(RELEASE_MANIFEST_FILE);
    let temp = profile_dir.join(format!(
        "{RELEASE_MANIFEST_FILE}.tmp-{}",
        std::process::id()
    ));
    let text = serde_json::to_vec(manifest)
        .map_err(|_| "Could not encode the release manifest.".to_owned())?;
    fs::write(&temp, text).map_err(|_| "Could not cache the release manifest.".to_owned())?;
    if fs::rename(&temp, &path).is_err() {
        let _ = fs::remove_file(&temp);
        return Err("Could not cache the release manifest.".to_owned());
    }
    Ok(())
}

pub fn server_update_docs_url(
    config: Option<&ReleaseConfig>,
    manifest: Option<&ReleaseManifest>,
) -> Option<String> {
    config
        .and_then(|config| config.docs_url(SERVER_UPDATE_DOC))
        .or_else(|| manifest.and_then(|manifest| manifest.docs_url(SERVER_UPDATE_DOC)))
}

pub fn client_update_docs_url(
    config: Option<&ReleaseConfig>,
    manifest: Option<&ReleaseManifest>,
) -> Option<String> {
    config
        .and_then(|config| config.docs_url(CLIENT_UPDATE_DOC))
        .or_else(|| manifest.and_then(|manifest| manifest.docs_url(CLIENT_UPDATE_DOC)))
}

pub fn current_version() -> &'static str {
    voice_protocol::APP_VERSION
}

pub fn platform_key() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        _ => "unknown",
    }
}

fn setting(name: &str, compiled: Option<&'static str>) -> Option<String> {
    if cfg!(debug_assertions)
        && let Ok(value) = std::env::var(name)
        && !value.is_empty()
    {
        return Some(value);
    }
    compiled
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Build/runtime update configuration. `Ok(None)` means updates are not
/// configured for this build.
pub fn config() -> Result<Option<UpdateConfig>, String> {
    let url = setting("VOICE_UPDATE_URL", option_env!("VOICE_UPDATE_URL"));
    let key = setting(
        "VOICE_UPDATE_PUBLIC_KEY",
        option_env!("VOICE_UPDATE_PUBLIC_KEY"),
    );
    let (url, key) = match (url, key) {
        (None, None) => return Ok(None),
        (Some(url), Some(key)) => (url, key),
        _ => {
            return Err(
                "Both VOICE_UPDATE_URL and VOICE_UPDATE_PUBLIC_KEY are required to enable updates."
                    .to_owned(),
            );
        }
    };
    let parsed = Url::parse(&url).map_err(|_| "The update feed URL is invalid.".to_owned())?;
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("The update feed URL must be an HTTPS URL without credentials.".to_owned());
    }
    let public_key = parse_hex(&key)?;
    if public_key.len() != 32 {
        return Err("The update public key must be 32 bytes of hex.".to_owned());
    }
    Ok(Some(UpdateConfig { url, public_key }))
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UpdateManifest {
    pub client: ClientRelease,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ClientRelease {
    pub version: String,
    #[serde(default)]
    pub notes: String,
    pub assets: HashMap<String, UpdateAsset>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct UpdateAsset {
    pub url: String,
    pub sha256: String,
    pub format: AssetFormat,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AssetFormat {
    Binary,
    AppTarGz,
}

#[derive(Clone, Debug)]
pub struct AvailableUpdate {
    pub version: String,
    pub notes: String,
    pub asset: UpdateAsset,
}

#[derive(Deserialize)]
struct SignedDocument {
    payload: String,
    signature: String,
}

pub fn parse_signed_manifest(document: &str, public_key: &[u8]) -> Result<UpdateManifest, String> {
    let envelope: SignedDocument =
        serde_json::from_str(document).map_err(|_| "The update feed is not valid.".to_owned())?;
    let payload = STANDARD
        .decode(envelope.payload.as_bytes())
        .map_err(|_| "The update feed payload is invalid.".to_owned())?;
    let signature = STANDARD
        .decode(envelope.signature.as_bytes())
        .map_err(|_| "The update feed signature is invalid.".to_owned())?;
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(&payload, &signature)
        .map_err(|_| "The update feed signature is invalid.".to_owned())?;
    if payload.len() > MAX_MANIFEST_BYTES {
        return Err("The update feed is too large.".to_owned());
    }
    serde_json::from_slice(&payload).map_err(|_| "The update feed payload is invalid.".to_owned())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

pub fn parse_version(raw: &str) -> Option<Version> {
    let raw = raw.trim();
    let raw = raw.strip_prefix('v').unwrap_or(raw);
    let mut parts = raw.split('.');
    let major = number(parts.next()?)?;
    let minor = number(parts.next()?)?;
    let patch = number(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(Version {
        major,
        minor,
        patch,
    })
}

fn number(raw: &str) -> Option<u64> {
    if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

pub fn select_update(
    manifest: &UpdateManifest,
    current: &str,
    platform: &str,
) -> Result<Option<AvailableUpdate>, String> {
    let current = parse_version(current).ok_or("The current client version is invalid.")?;
    let next = parse_version(&manifest.client.version)
        .ok_or("The update feed contains an invalid client version.")?;
    if next <= current {
        return Ok(None);
    }
    let asset = manifest
        .client
        .assets
        .get(platform)
        .cloned()
        .ok_or_else(|| {
            format!(
                "Version {} has no build for this platform.",
                manifest.client.version
            )
        })?;
    let url =
        Url::parse(&asset.url).map_err(|_| "The update download URL is invalid.".to_owned())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err("The update download URL must be HTTPS without credentials.".to_owned());
    }
    if parse_hex(&asset.sha256)
        .map(|bytes| bytes.len() != 32)
        .unwrap_or(true)
    {
        return Err("The update feed has an invalid checksum.".to_owned());
    }
    Ok(Some(AvailableUpdate {
        version: manifest.client.version.trim_start_matches('v').to_owned(),
        notes: manifest.client.notes.clone(),
        asset,
    }))
}

pub fn parse_hex(value: &str) -> Result<Vec<u8>, String> {
    let value = value.trim();
    if value.is_empty() || value.len() % 2 != 0 {
        return Err("Expected an even-length hexadecimal value.".to_owned());
    }
    value
        .as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair =
                std::str::from_utf8(pair).map_err(|_| "Invalid hexadecimal value.".to_owned())?;
            u8::from_str_radix(pair, 16).map_err(|_| "Invalid hexadecimal value.".to_owned())
        })
        .collect()
}

pub fn sha256_matches(bytes: &[u8], expected_hex: &str) -> bool {
    let Ok(expected) = parse_hex(expected_hex) else {
        return false;
    };
    let actual = digest::digest(&digest::SHA256, bytes);
    actual.as_ref() == expected.as_slice()
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| "Could not start the update task.".to_owned())
}

fn http_client(timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|_| "Could not create the update client.".to_owned())
}

pub fn check_for_update(
    config: &UpdateConfig,
    current: &str,
) -> Result<Option<AvailableUpdate>, String> {
    let runtime = runtime()?;
    runtime.block_on(async move {
        let client = http_client(UPDATE_TIMEOUT)?;
        let response = client
            .get(&config.url)
            .header(
                reqwest::header::USER_AGENT,
                format!("voice-client/{}", current_version()),
            )
            .send()
            .await
            .map_err(|_| "Could not reach the update feed.".to_owned())?;
        if !response.status().is_success() {
            return Err("The update feed returned an error.".to_owned());
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_MANIFEST_BYTES as u64)
        {
            return Err("The update feed is too large.".to_owned());
        }
        let bytes = response
            .bytes()
            .await
            .map_err(|_| "Could not read the update feed.".to_owned())?;
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err("The update feed is too large.".to_owned());
        }
        let document = std::str::from_utf8(&bytes)
            .map_err(|_| "The update feed is not valid UTF-8.".to_owned())?;
        let manifest = parse_signed_manifest(document, &config.public_key)?;
        select_update(&manifest, current, platform_key())
    })
}

pub fn download_update(update: &AvailableUpdate, staging_dir: &Path) -> Result<PathBuf, String> {
    let runtime = runtime()?;
    let bytes = runtime.block_on(async move {
        let client = http_client(DOWNLOAD_TIMEOUT)?;
        let response = client
            .get(&update.asset.url)
            .header(
                reqwest::header::USER_AGENT,
                format!("voice-client/{}", current_version()),
            )
            .send()
            .await
            .map_err(|_| "Could not reach the update download.".to_owned())?;
        if !response.status().is_success() {
            return Err("The update download returned an error.".to_owned());
        }
        if response
            .content_length()
            .is_some_and(|length| length > MAX_UPDATE_BYTES as u64)
        {
            return Err("The update is too large.".to_owned());
        }
        let mut response = response;
        let mut bytes = Vec::new();
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| "Could not read the update download.".to_owned())?
        {
            if bytes.len().saturating_add(chunk.len()) > MAX_UPDATE_BYTES {
                return Err("The update is too large.".to_owned());
            }
            bytes.extend_from_slice(&chunk);
        }
        Ok(bytes)
    })?;
    if !sha256_matches(&bytes, &update.asset.sha256) {
        return Err("The downloaded update failed its checksum.".to_owned());
    }
    fs::create_dir_all(staging_dir)
        .map_err(|_| "Could not create the update staging directory.".to_owned())?;
    if let Ok(entries) = fs::read_dir(staging_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("client-") {
                let path = entry.path();
                if path.is_dir() {
                    let _ = fs::remove_dir_all(path);
                } else {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
    let path = staging_dir.join(format!("client-{}.download", update.version));
    let part = staging_dir.join(format!("client-{}.part", update.version));
    write_file(&part, &bytes, 0o600)?;
    if fs::rename(&part, &path).is_err() {
        let _ = fs::remove_file(&part);
        return Err("Could not save the downloaded update.".to_owned());
    }
    Ok(path)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallTarget {
    Binary {
        executable: PathBuf,
    },
    AppBundle {
        bundle: PathBuf,
        executable_name: String,
    },
}

pub fn detect_target(executable: &Path) -> InstallTarget {
    if let Some(name) = executable.file_name().map(|name| name.to_os_string())
        && let Some(macos) = executable.parent()
        && macos.file_name() == Some(OsStr::new("MacOS"))
        && let Some(contents) = macos.parent()
        && contents.file_name() == Some(OsStr::new("Contents"))
        && let Some(bundle) = contents.parent()
        && bundle.extension() == Some(OsStr::new("app"))
    {
        return InstallTarget::AppBundle {
            bundle: bundle.to_path_buf(),
            executable_name: name.to_string_lossy().into_owned(),
        };
    }
    InstallTarget::Binary {
        executable: executable.to_path_buf(),
    }
}

pub fn install_staged(
    target: &InstallTarget,
    asset: &UpdateAsset,
    staged: &Path,
) -> Result<PathBuf, String> {
    let bytes = fs::read(staged).map_err(|_| "Could not read the downloaded update.".to_owned())?;
    if !sha256_matches(&bytes, &asset.sha256) {
        return Err("The downloaded update is damaged; check for updates again.".to_owned());
    }
    let executable = match (target, asset.format) {
        (InstallTarget::Binary { executable }, AssetFormat::Binary) => {
            install_binary(executable, &bytes)?;
            executable.clone()
        }
        (
            InstallTarget::AppBundle {
                bundle,
                executable_name,
            },
            AssetFormat::AppTarGz,
        ) => {
            install_bundle(bundle, executable_name, staged)?;
            bundle.join("Contents/MacOS").join(executable_name)
        }
        _ => {
            return Err("The downloaded update does not match this installation.".to_owned());
        }
    };
    let _ = fs::remove_file(staged);
    Ok(executable)
}

fn write_file(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    fs::write(path, bytes).map_err(|_| "Could not write the update file.".to_owned())?;
    crate::private_fs::set_path_permissions(path, mode)
        .map_err(|_| "Could not set update file permissions.".to_owned())
}

fn install_binary(executable: &Path, bytes: &[u8]) -> Result<(), String> {
    let dir = executable
        .parent()
        .ok_or("The client executable has no parent directory.")?;
    let name = executable
        .file_name()
        .ok_or("The client executable has no file name.")?
        .to_string_lossy();
    let pid = std::process::id();
    let temp = dir.join(format!(".{name}.voice-new-{pid}"));
    let backup = dir.join(format!(".{name}.voice-old-{pid}"));
    write_file(&temp, bytes, 0o755)?;
    if fs::rename(executable, &backup).is_err() {
        let _ = fs::remove_file(&temp);
        return Err(
            "Could not replace the running client. Check permissions and try again.".to_owned(),
        );
    }
    if fs::rename(&temp, executable).is_err() {
        let _ = fs::rename(&backup, executable);
        let _ = fs::remove_file(&temp);
        return Err("Could not install the update. The previous client was kept.".to_owned());
    }
    Ok(())
}

fn install_bundle(bundle: &Path, executable_name: &str, staged: &Path) -> Result<(), String> {
    let parent = bundle
        .parent()
        .ok_or("The application bundle has no parent directory.")?;
    let pid = std::process::id();
    let staging = parent.join(format!(".voice-update-{pid}"));
    let backup = parent.join(format!(".voice-bundle-old-{pid}"));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging)
        .map_err(|_| "Could not create the update directory. Check permissions.".to_owned())?;
    let extracted = Command::new("tar")
        .arg("-xzf")
        .arg(staged)
        .arg("-C")
        .arg(&staging)
        .status();
    if !extracted.is_ok_and(|status| status.success()) {
        let _ = fs::remove_dir_all(&staging);
        return Err("Could not unpack the update.".to_owned());
    }
    let bundles: Vec<PathBuf> = fs::read_dir(&staging)
        .map_err(|_| "Could not inspect the unpacked update.".to_owned())?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && path.extension() == Some(OsStr::new("app")))
        .collect();
    let new_bundle = match bundles.as_slice() {
        [bundle] => bundle.clone(),
        _ => {
            let _ = fs::remove_dir_all(&staging);
            return Err("The update does not contain exactly one application bundle.".to_owned());
        }
    };
    let new_executable = new_bundle.join("Contents/MacOS").join(executable_name);
    if !new_executable.is_file() {
        let _ = fs::remove_dir_all(&staging);
        return Err("The update application is incomplete.".to_owned());
    }
    if fs::rename(bundle, &backup).is_err() {
        let _ = fs::remove_dir_all(&staging);
        return Err(
            "Could not replace the running app. Check permissions and try again.".to_owned(),
        );
    }
    if fs::rename(&new_bundle, bundle).is_err() {
        let _ = fs::rename(&backup, bundle);
        let _ = fs::remove_dir_all(&staging);
        return Err("Could not install the update. The previous app was kept.".to_owned());
    }
    let _ = fs::remove_dir_all(&staging);
    Ok(())
}

pub fn cleanup_stale_artifacts(executable: &Path) {
    let mut dirs = Vec::new();
    if let Some(parent) = executable.parent() {
        dirs.push(parent.to_path_buf());
    }
    if let InstallTarget::AppBundle { bundle, .. } = detect_target(executable)
        && let Some(parent) = bundle.parent()
    {
        dirs.push(parent.to_path_buf());
    }
    for dir in dirs {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(".voice-update-") {
                let _ = fs::remove_dir_all(entry.path());
            } else if name.starts_with(".voice-bundle-old-")
                || (name.starts_with('.')
                    && (name.contains(".voice-old-") || name.contains(".voice-new-")))
            {
                let path = entry.path();
                if path.is_dir() {
                    let _ = fs::remove_dir_all(path);
                } else {
                    let _ = fs::remove_file(path);
                }
            }
        }
    }
}

/// Starts a detached helper that waits for this process to exit, then launches
/// the updated executable with the same arguments.
#[cfg(not(target_os = "windows"))]
pub fn schedule_relaunch(executable: &Path) -> Result<(), String> {
    let script = r#"pid=$1; shift; i=0; while kill -0 "$pid" 2>/dev/null && [ "$i" -lt 300 ]; do sleep 0.1; i=$((i+1)); done; exec "$@""#;
    let mut command = Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(script)
        .arg("sh")
        .arg(std::process::id().to_string())
        .arg(executable);
    for arg in std::env::args_os().skip(1) {
        if !arg.to_string_lossy().starts_with("-psn_") {
            command.arg(arg);
        }
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Could not restart the updated client.".to_owned())?;
    Ok(())
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn quote_windows_argument(argument: &str) -> String {
    let mut quoted = String::from("\"");
    let mut backslashes = 0;
    for character in argument.chars() {
        match character {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            _ => {
                quoted.push_str(&"\\".repeat(backslashes));
                backslashes = 0;
                quoted.push(character);
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

#[cfg(target_os = "windows")]
pub fn schedule_relaunch(executable: &Path) -> Result<(), String> {
    let ps_quote = |value: &str| format!("'{}'", value.replace('\'', "''"));
    let executable_text = executable.to_string_lossy();
    let executable = ps_quote(executable_text.as_ref());
    let argument_line = std::env::args_os()
        .skip(1)
        .filter(|arg| !arg.to_string_lossy().starts_with("-psn_"))
        .map(|arg| quote_windows_argument(&arg.to_string_lossy()))
        .collect::<Vec<_>>()
        .join(" ");
    let argument_list = if argument_line.is_empty() {
        String::new()
    } else {
        format!(" -ArgumentList {}", ps_quote(&argument_line))
    };
    let script = format!(
        "Wait-Process -Id {} -ErrorAction SilentlyContinue; Start-Process -FilePath {executable}{argument_list}",
        std::process::id()
    );
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
        ])
        .arg(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| "Could not restart the updated client.".to_owned())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::rand::SystemRandom;
    use ring::signature::{Ed25519KeyPair, KeyPair};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT_ID: AtomicU64 = AtomicU64::new(1);

    fn temp_dir() -> PathBuf {
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("voice-update-test-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn signed_fixture() -> (Vec<u8>, String) {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let keypair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let public_key = keypair.public_key().as_ref().to_vec();
        let payload = serde_json::json!({
            "client": {
                "version": "0.8.0",
                "notes": "A test release",
                "assets": {
                    "aarch64-apple-darwin": {
                        "url": "https://example.com/voice-client",
                        "sha256": hex_of(&digest::digest(&digest::SHA256, b"payload").as_ref()),
                        "format": "binary"
                    }
                }
            }
        });
        let payload = serde_json::to_vec(&payload).unwrap();
        let signature = keypair.sign(&payload);
        let envelope = serde_json::json!({
            "payload": STANDARD.encode(&payload),
            "signature": STANDARD.encode(signature.as_ref()),
        });
        (public_key, serde_json::to_string(&envelope).unwrap())
    }

    fn hex_of(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[test]
    fn verifies_signed_manifests_and_rejects_tampering() {
        let (public_key, document) = signed_fixture();
        let manifest = parse_signed_manifest(&document, &public_key).unwrap();
        assert_eq!(manifest.client.version, "0.8.0");
        let envelope: serde_json::Value = serde_json::from_str(&document).unwrap();
        let payload = STANDARD
            .decode(envelope["payload"].as_str().unwrap())
            .unwrap();
        let tampered_payload = String::from_utf8(payload)
            .unwrap()
            .replace("0.8.0", "0.9.0");
        let tampered = serde_json::json!({
            "payload": STANDARD.encode(tampered_payload),
            "signature": envelope["signature"],
        })
        .to_string();
        assert!(parse_signed_manifest(&tampered, &public_key).is_err());
        let (_, other_document) = signed_fixture();
        assert!(parse_signed_manifest(&document, &[0u8; 32]).is_err());
        assert!(parse_signed_manifest(&other_document, &public_key).is_err());
    }

    #[test]
    fn selects_only_newer_versions_with_valid_assets() {
        let (public_key, document) = signed_fixture();
        let manifest = parse_signed_manifest(&document, &public_key).unwrap();
        assert!(
            select_update(&manifest, "0.8.0", "aarch64-apple-darwin")
                .unwrap()
                .is_none()
        );
        assert!(
            select_update(&manifest, "0.9.0", "aarch64-apple-darwin")
                .unwrap()
                .is_none()
        );
        let update = select_update(&manifest, "0.7.9", "aarch64-apple-darwin")
            .unwrap()
            .unwrap();
        assert_eq!(update.version, "0.8.0");
        assert!(select_update(&manifest, "0.7.9", "x86_64-unknown-linux-gnu").is_err());
    }

    #[test]
    fn release_manifest_compares_newer_current_and_older_versions() {
        assert_eq!(
            compare_release("0.8.0", "0.7.0").unwrap(),
            ReleaseRelation::Newer
        );
        assert_eq!(
            compare_release("0.7.0", "0.7.0").unwrap(),
            ReleaseRelation::Same
        );
        assert_eq!(
            compare_release("0.6.9", "0.7.0").unwrap(),
            ReleaseRelation::Older
        );
        assert!(compare_release("0.8", "0.7.0").is_err());
        assert!(compare_release("0.8.0", "invalid").is_err());
    }

    #[test]
    fn parses_caches_and_validates_release_manifest() {
        let document = r#"{
            "version": "0.8.0",
            "release_url": "https://github.com/owner/voice/releases/tag/v0.8.0",
            "update": {
                "manifest_url": "https://github.com/owner/voice/releases/latest/download/releases.json"
            },
            "server": {
                "version": "0.8.0",
                "minimum_client_protocol": 1,
                "minimum_client_version": "0.7.0"
            },
            "client": { "version": "0.8.0" }
        }"#;
        let manifest = parse_release_manifest(document).unwrap();
        assert_eq!(manifest.server_version(), "0.8.0");
        assert_eq!(
            manifest.docs_url(SERVER_UPDATE_DOC).as_deref(),
            Some("https://github.com/owner/voice/blob/main/docs/self-hosting.md#update-the-server")
        );

        let dir = temp_dir();
        save_cached_release_manifest(&dir, &manifest).unwrap();
        let cached = load_cached_release_manifest(&dir).unwrap();
        assert_eq!(cached.server_version(), "0.8.0");
        fs::write(dir.join(RELEASE_MANIFEST_FILE), b"not json").unwrap();
        assert!(load_cached_release_manifest(&dir).is_none());
        fs::remove_dir_all(dir).unwrap();

        assert!(parse_release_manifest(r#"{"version":"bad"}"#).is_err());
        assert_eq!(
            release_manifest_sibling(
                "https://github.com/owner/voice/releases/latest/download/voice-update.json"
            )
            .unwrap(),
            "https://github.com/owner/voice/releases/latest/download/releases.json"
        );
        assert!(release_manifest_sibling("http://example.com/feed.json").is_err());
    }

    #[test]
    fn release_manifest_fetch_times_out_without_blocking() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            if let Ok((_stream, _)) = listener.accept() {
                std::thread::sleep(Duration::from_millis(800));
            }
        });
        let config = ReleaseConfig {
            url: format!("https://127.0.0.1:{port}/releases.json"),
        };
        let start = std::time::Instant::now();
        let error = fetch_release_manifest(&config, Duration::from_millis(150)).unwrap_err();
        assert!(error.contains("Could not reach"), "{error}");
        assert!(start.elapsed() < Duration::from_millis(700));
        let _ = handle.join();

        let insecure = ReleaseConfig {
            url: "http://example.com/releases.json".to_owned(),
        };
        assert!(fetch_release_manifest(&insecure, Duration::from_millis(50)).is_err());
    }

    #[test]
    fn windows_command_line_quotes_spaces_quotes_and_backslashes() {
        assert_eq!(quote_windows_argument("--profile"), "\"--profile\"");
        assert_eq!(
            quote_windows_argument(r"C:\Users\A B\voice"),
            "\"C:\\Users\\A B\\voice\""
        );
        assert_eq!(quote_windows_argument(r#"say "hi""#), "\"say \\\"hi\\\"\"");
        assert_eq!(quote_windows_argument(r"C:\dir\"), "\"C:\\dir\\\\\"");
    }

    #[test]
    fn parses_semver_and_compares_numerically() {
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("v1.2.3"), parse_version("1.2.3"));
        assert!(parse_version("1.2").is_none());
        assert!(parse_version("1.2.3-beta").is_none());
        assert!(parse_version("1.2.x").is_none());
    }

    #[test]
    fn rejects_insecure_or_checksummed_without_hex_assets() {
        let (public_key, document) = signed_fixture();
        let mut manifest = parse_signed_manifest(&document, &public_key).unwrap();
        manifest
            .client
            .assets
            .get_mut("aarch64-apple-darwin")
            .unwrap()
            .url = "http://example.com/voice-client".to_owned();
        assert!(select_update(&manifest, "0.7.0", "aarch64-apple-darwin").is_err());
        let mut manifest = parse_signed_manifest(&document, &public_key).unwrap();
        manifest
            .client
            .assets
            .get_mut("aarch64-apple-darwin")
            .unwrap()
            .sha256 = "xyz".to_owned();
        assert!(select_update(&manifest, "0.7.0", "aarch64-apple-darwin").is_err());
    }

    #[test]
    fn installs_a_staged_binary_and_cleans_up_old_files() {
        let dir = temp_dir();
        let executable = dir.join("voice-client");
        fs::write(&executable, b"old").unwrap();
        let staged = dir.join("client-0.8.0.download");
        fs::write(&staged, b"new").unwrap();
        let asset = UpdateAsset {
            url: "https://example.com/voice-client".to_owned(),
            sha256: hex_of(digest::digest(&digest::SHA256, b"new").as_ref()),
            format: AssetFormat::Binary,
        };
        let target = InstallTarget::Binary {
            executable: executable.clone(),
        };
        let installed = install_staged(&target, &asset, &staged).unwrap();
        assert_eq!(installed, executable);
        assert_eq!(fs::read(&executable).unwrap(), b"new");
        assert!(!staged.exists());
        let backup = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .find(|entry| entry.file_name().to_string_lossy().contains(".voice-old-"))
            .unwrap();
        let incomplete = dir.join(".voice-client.voice-new-interrupted");
        fs::write(&incomplete, b"partial").unwrap();
        cleanup_stale_artifacts(&executable);
        assert!(!backup.path().exists());
        assert!(!incomplete.exists());

        let damaged = dir.join("client-0.8.0.download");
        fs::write(&damaged, b"bad").unwrap();
        let wrong = UpdateAsset {
            sha256: hex_of(&[0u8; 32]),
            ..asset.clone()
        };
        assert!(install_staged(&target, &wrong, &damaged).is_err());
        assert_eq!(fs::read(&executable).unwrap(), b"new");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn installs_a_staged_app_bundle_and_restores_on_bad_archive() {
        let dir = temp_dir();
        let bundle = dir.join("Voice.app");
        let old_exe = bundle.join("Contents/MacOS/voice-client");
        fs::create_dir_all(old_exe.parent().unwrap()).unwrap();
        fs::write(&old_exe, b"old").unwrap();

        let source = temp_dir();
        let new_bundle = source.join("Voice.app");
        let new_exe = new_bundle.join("Contents/MacOS/voice-client");
        fs::create_dir_all(new_exe.parent().unwrap()).unwrap();
        fs::write(&new_exe, b"new").unwrap();
        let archive = dir.join("client-0.8.0.download");
        assert!(
            Command::new("tar")
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(&source)
                .arg("Voice.app")
                .status()
                .unwrap()
                .success()
        );

        let asset = UpdateAsset {
            url: "https://example.com/Voice.app.tar.gz".to_owned(),
            sha256: hex_of(&digest::digest(&digest::SHA256, &fs::read(&archive).unwrap()).as_ref()),
            format: AssetFormat::AppTarGz,
        };
        let target = InstallTarget::AppBundle {
            bundle: bundle.clone(),
            executable_name: "voice-client".to_owned(),
        };
        assert_eq!(detect_target(&old_exe), target);
        let installed = install_staged(&target, &asset, &archive).unwrap();
        assert_eq!(installed, old_exe);
        assert_eq!(fs::read(&old_exe).unwrap(), b"new");

        let bad_archive = dir.join("client-0.8.1.download");
        fs::write(&bad_archive, b"not an archive").unwrap();
        let bad_asset = UpdateAsset {
            sha256: hex_of(&digest::digest(&digest::SHA256, b"not an archive").as_ref()),
            format: AssetFormat::AppTarGz,
            ..asset
        };
        assert!(install_staged(&target, &bad_asset, &bad_archive).is_err());
        assert_eq!(fs::read(&old_exe).unwrap(), b"new");
        cleanup_stale_artifacts(&old_exe);
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(source).unwrap();
    }
}
