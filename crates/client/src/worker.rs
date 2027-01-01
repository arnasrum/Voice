use std::{
    collections::{HashMap, HashSet},
    future::pending,
    io,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use tokio::{
    runtime,
    sync::{
        mpsc::{UnboundedSender, unbounded_channel},
        oneshot,
    },
    task::{AbortHandle, JoinSet},
};
use uuid::Uuid;
use voice_protocol::{
    AdminGrantRequest, AdminResetTokenRequest, AttachmentDraft, AttachmentKind, AttachmentSettings,
    ChangeDisplayNameRequest, Channel, ChannelKind, CreateChannelRequest, CreatedInvite, Emote,
    Home, JoinRequest, Membership, RenameChannelRequest, ResetPasswordRequest, ServerTheme,
    ServerVersion, SignInRequest, UpgradeRequest,
};

use crate::{
    api::{
        Api, ApiError, AppearanceError, AttachmentError, ChannelError, EmoteError, Origin,
        UploadTarget,
    },
    audio::{self, AudioSettings},
    creds::{CredentialStore, KeyringStore},
    profile::{Profile, ProfileError, SavedMembership},
    text, voice,
};

pub enum AdminAction {
    Members,
    ResetToken(String),
    SetAdmin(String, bool),
    Remove(String),
    CreateInvite { expires_in_hours: i32 },
    AttachmentLimits,
    SetAttachmentLimits(AttachmentSettings),
    Channels,
    CreateChannel { name: String, kind: ChannelKind },
    RenameChannel { id: String, name: String },
    ArchiveChannel(String),
    RestoreChannel(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppearanceKind {
    Avatar,
    ServerIcon,
    Theme,
}

pub enum AppearanceAction {
    UploadAvatar(Vec<u8>),
    RemoveAvatar,
    UploadServerIcon(Vec<u8>),
    RemoveServerIcon,
    SetTheme(ServerTheme),
    ClearTheme,
}

pub enum AppearanceResult {
    Done,
    ThemeSet(ServerTheme),
    ThemeCleared,
}

impl AppearanceAction {
    fn kind(&self) -> AppearanceKind {
        match self {
            Self::UploadAvatar(_) | Self::RemoveAvatar => AppearanceKind::Avatar,
            Self::UploadServerIcon(_) | Self::RemoveServerIcon => AppearanceKind::ServerIcon,
            Self::SetTheme(_) | Self::ClearTheme => AppearanceKind::Theme,
        }
    }
}

pub enum AdminData {
    Members(Vec<Membership>),
    ResetToken(String),
    Changed(String, bool),
    Removed(String),
    Invite(CreatedInvite),
    AttachmentLimits(AttachmentSettings),
    Channels(Vec<Channel>),
    Channel(Channel),
}

pub enum Command {
    OpenProfile,
    Join(Origin, JoinRequest),
    SignIn(Origin, SignInRequest),
    Unlock(Origin),
    ResetPassword(Origin, ResetPasswordRequest),
    Admin(Origin, AdminAction),
    UpgradeAccount(Origin, UpgradeRequest),
    ChangeDisplayName(Origin, String),
    SetMemberGain(Origin, String, f32),
    FetchHome(Origin),
    SignOut(Origin),
    ChangeServerAddress {
        origin: Origin,
        new_origin: Origin,
    },
    Leave(Origin),
    Appearance(Origin, AppearanceAction),
    SetRememberMe(bool),
    SetAudioDevices(AudioSettings),
    Text(Origin, u64, text::Command),
    Voice(Origin, u64, voice::Command),
    FetchThumbnail(Origin, String),
    ListScreenSources {
        id: Uuid,
    },
    UploadAttachment {
        origin: Origin,
        client_id: String,
        target: UploadTarget,
        name: String,
        content_type: String,
        bytes: Vec<u8>,
    },
    FetchAttachment {
        origin: Origin,
        attachment_id: String,
        kind: AttachmentKind,
        url: String,
    },
    DownloadAttachment {
        origin: Origin,
        attachment_id: String,
        url: String,
    },
    UploadEmote {
        origin: Origin,
        name: String,
        bytes: Vec<u8>,
    },
    DeleteEmote {
        origin: Origin,
        id: String,
    },
}

pub enum Reply {
    ProfileOpened {
        origins: Vec<Origin>,
        /// Joined origins with no stored credential (remember-me off or the
        /// credential-store entry is gone); shown signed out.
        signed_out: Vec<Origin>,
    },
    ProfileReadFailed(ProfileError),
    Joined {
        origin: Origin,
        server: ReadyServer,
    },
    JoinFailed {
        request: JoinRequest,
        error: JoinFailure,
    },
    SignInFailed {
        username: String,
        password: String,
        error: SignInFailure,
    },
    UnlockFailed {
        origin: Origin,
    },
    ResetPasswordFailed {
        username: String,
        reset_token: String,
        password: String,
        error: ResetPasswordFailure,
    },
    AdminUpdated {
        origin: Origin,
        data: AdminData,
    },
    AdminFailed {
        origin: Origin,
        error: ApiError,
    },
    AdminInviteFailed {
        origin: Origin,
        error: ApiError,
    },
    AttachmentLimitsFailed {
        origin: Origin,
        error: ApiError,
    },
    AdminChannelFailed {
        origin: Origin,
        error: ChannelError,
    },
    AccountUpgraded {
        origin: Origin,
        server: ReadyServer,
    },
    AccountUpgradeFailed {
        origin: Origin,
        username: String,
        password: String,
        error: ApiError,
    },
    DisplayNameChanged {
        origin: Origin,
        server: ReadyServer,
    },
    DisplayNameChangeFailed {
        origin: Origin,
        error: ApiError,
    },
    MemberGainSaveFailed {
        origin: Origin,
    },
    HomeLoaded {
        origin: Origin,
        result: Result<ReadyServer, ApiError>,
    },
    Text {
        origin: Origin,
        update: text::Update,
    },
    Voice {
        id: Uuid,
        update: voice::Update,
    },
    MembershipLost {
        origin: Origin,
        cleared: bool,
    },
    SignedOut {
        origin: Origin,
        cleared: bool,
    },
    ServerAddressChanged {
        origin: Origin,
        new_origin: Origin,
    },
    ServerAddressChangeFailed {
        origin: Origin,
        error: String,
    },
    Left {
        origin: Origin,
        cleared: bool,
    },
    LeaveFailed {
        origin: Origin,
        error: ApiError,
    },
    CredentialStorage {
        remember_me: bool,
        plaintext: Vec<Origin>,
    },
    AudioSettingsSaveFailed,
    Thumbnail {
        url: String,
        result: Result<Vec<u8>, ApiError>,
    },
    ScreenSources {
        id: Uuid,
        result: Result<Vec<crate::screen_capture::ScreenSource>, String>,
    },
    Appearance {
        origin: Origin,
        action: AppearanceKind,
        result: Result<AppearanceResult, AppearanceError>,
    },
    AttachmentUploaded {
        origin: Origin,
        client_id: String,
        result: Result<AttachmentDraft, AttachmentError>,
    },
    AttachmentFetched {
        origin: Origin,
        attachment_id: String,
        kind: AttachmentKind,
        result: Result<Vec<u8>, AttachmentError>,
    },
    AttachmentDownloaded {
        origin: Origin,
        attachment_id: String,
        result: Result<Vec<u8>, AttachmentError>,
    },
    EmoteUploaded {
        origin: Origin,
        name: String,
        result: Result<Emote, EmoteError>,
    },
    EmoteDeleted {
        origin: Origin,
        id: String,
        result: Result<(), EmoteError>,
    },
}

pub enum ResetPasswordFailure {
    InvalidToken,
    Api(ApiError),
    Generate,
    Save,
}

impl ResetPasswordFailure {
    pub fn message(&self) -> &str {
        match self {
            Self::InvalidToken => {
                "That reset token is invalid, expired, already used, or for a different account. Ask an administrator for a new token."
            }
            Self::Api(error) => error.message(),
            Self::Generate => "Could not generate an installation credential. Try again.",
            Self::Save => {
                "Could not save this profile. Check its directory and permissions before joining."
            }
        }
    }
}

impl From<ApiError> for ResetPasswordFailure {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::InvalidPasswordReset => Self::InvalidToken,
            other => Self::Api(other),
        }
    }
}

impl From<JoinFailure> for ResetPasswordFailure {
    fn from(error: JoinFailure) -> Self {
        match error {
            JoinFailure::Api(api_error) => api_error.into(),
            JoinFailure::Generate => Self::Generate,
            JoinFailure::Save => Self::Save,
        }
    }
}

pub enum SignInFailure {
    InvalidCredentials,
    Api(ApiError),
    Generate,
    Save,
}

impl SignInFailure {
    pub fn message(&self) -> &str {
        match self {
            Self::InvalidCredentials => "Invalid username or password. Check both and try again.",
            Self::Api(error) => error.message(),
            Self::Generate => "Could not generate an installation credential. Try again.",
            Self::Save => {
                "Could not save this profile. Check its directory and permissions before joining."
            }
        }
    }
}

impl From<JoinFailure> for SignInFailure {
    fn from(error: JoinFailure) -> Self {
        match error {
            JoinFailure::Api(api_error) => api_error.into(),
            JoinFailure::Generate => Self::Generate,
            JoinFailure::Save => Self::Save,
        }
    }
}

impl From<ApiError> for SignInFailure {
    fn from(error: ApiError) -> Self {
        match error {
            ApiError::MembershipUnknown => Self::InvalidCredentials,
            other => Self::Api(other),
        }
    }
}

pub struct ReadyServer {
    pub home: Home,
    pub version: Option<ServerVersion>,
    pub generation: u64,
}

pub enum JoinFailure {
    Api(ApiError),
    Generate,
    Save,
}

impl From<ApiError> for JoinFailure {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl JoinFailure {
    pub fn message(&self) -> &str {
        match self {
            Self::Api(error) => error.message(),
            Self::Generate => "Could not generate an installation credential. Try again.",
            Self::Save => {
                "Could not save this profile. Check its directory and permissions before joining."
            }
        }
    }
}

pub struct Worker {
    pub commands: UnboundedSender<Command>,
    pub replies: Receiver<Reply>,
}

impl Worker {
    pub fn start(profile: Profile, audio: AudioSettings) -> io::Result<Self> {
        let runtime = runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (commands, mut requests) = unbounded_channel();
        let (responses, replies) = mpsc::channel();
        thread::Builder::new()
            .name("voice-membership".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let (text_events, mut text_updates) = unbounded_channel();
                    let store: Box<dyn CredentialStore> = Box::new(KeyringStore::new());
                    let member_gains = Arc::new(Mutex::new(
                        profile.load_member_gains().unwrap_or_default(),
                    ));
                    let mut state = State {
                        profile,
                        store,
                        remember_me: true,
                        plaintext_credentials: Vec::new(),
                        stored_credentials: HashSet::new(),
                        minted_credentials: HashSet::new(),
                        noise_suppression: Arc::new(AtomicU8::new(
                            audio::SuppressionMode::from_settings(
                                audio.noise_suppression,
                                audio.noise_suppression_model,
                            ) as u8,
                        )),
                        agc: Arc::new(AtomicBool::new(audio.agc)),
                        audio,
                        member_gains,
                        api: None,
                        memberships: Vec::new(),
                        network: JoinSet::new(),
                        homes: HashMap::new(),
                        join: None,
                        text: HashMap::new(),
                        text_events,
                        text_generation: 0,
                        voice: None,
                        responses,
                    };
                    loop {
                        tokio::select! {
                            request = requests.recv() => {
                                let Some(request) = request else { break };
                                state.handle(request);
                            }
                            result = state.network.join_next_with_id(), if !state.network.is_empty() => {
                                let Some(Ok((id, result))) = result else { continue };
                                match result {
                                    NetworkReply::Home { origin, delay, result } => {
                                        // Aborting an already completed request does not discard its result.
                                        if state.homes.get(&origin).is_some_and(|task| task.abort.id() == id) {
                                            state.homes.remove(&origin);
                                            state.home_result(origin, delay, result);
                                        }
                                    }
                                    NetworkReply::Join { origin, request, result } => {
                                        state.join = None;
                                        state.join_result(origin, request, result);
                                    }
                                    NetworkReply::SignIn { origin, username, password, result } => {
                                        state.join = None;
                                        state.signin_result(origin, username, password, result);
                                    }
                                    NetworkReply::Upgrade { origin, username, password, result } => {
                                        state.upgrade_result(origin, username, password, result);
                                    }
                                    NetworkReply::ChangeDisplayName { origin, result } => {
                                        state.display_name_result(origin, result);
                                    }
                                    NetworkReply::PasswordReset { origin, username, reset_token, password, result } => {
                                        state.join = None;
                                        state.reset_result(origin, username, reset_token, password, result);
                                    }
                                    NetworkReply::Admin {
                                        origin,
                                        members_request,
                                        settings_request,
                                        invite_request,
                                        result,
                                    } => {
                                        state.admin_result(
                                            origin,
                                            members_request,
                                            settings_request,
                                            invite_request,
                                            result,
                                        );
                                    }
                                    NetworkReply::AdminChannel { origin, result } => {
                                        state.admin_channel_result(origin, result);
                                    }
                                    NetworkReply::Thumbnail { url, result } => {
                                        state.reply(Reply::Thumbnail { url, result });
                                    }
                                    NetworkReply::ScreenSources { id, result } => {
                                        state.reply(Reply::ScreenSources { id, result });
                                    }
                                    NetworkReply::Appearance { origin, action, result } => {
                                        let refresh = result.is_ok()
                                            || result
                                                .as_ref()
                                                .is_err_and(|error| error.needs_refresh());
                                        state.reply(Reply::Appearance {
                                            origin: origin.clone(),
                                            action,
                                            result,
                                        });
                                        if refresh {
                                            state.refresh_home_now(origin);
                                        }
                                    }
                                    NetworkReply::AttachmentUploaded {
                                        origin,
                                        client_id,
                                        result,
                                    } => {
                                        let refresh = result
                                            .as_ref()
                                            .is_err_and(|error| error.needs_refresh());
                                        state.reply(Reply::AttachmentUploaded {
                                            origin: origin.clone(),
                                            client_id,
                                            result,
                                        });
                                        if refresh {
                                            state.refresh_home_now(origin);
                                        }
                                    }
                                    NetworkReply::AttachmentFetched {
                                        origin,
                                        attachment_id,
                                        kind,
                                        result,
                                    } => {
                                        let refresh = result
                                            .as_ref()
                                            .is_err_and(|error| error.needs_refresh());
                                        state.reply(Reply::AttachmentFetched {
                                            origin: origin.clone(),
                                            attachment_id,
                                            kind,
                                            result,
                                        });
                                        if refresh {
                                            state.refresh_home_now(origin);
                                        }
                                    }
                                    NetworkReply::AttachmentDownloaded {
                                        origin,
                                        attachment_id,
                                        result,
                                    } => {
                                        let refresh = result
                                            .as_ref()
                                            .is_err_and(|error| error.needs_refresh());
                                        state.reply(Reply::AttachmentDownloaded {
                                            origin: origin.clone(),
                                            attachment_id,
                                            result,
                                        });
                                        if refresh {
                                            state.refresh_home_now(origin);
                                        }
                                    }
                                    NetworkReply::EmoteUploaded { origin, name, result } => {
                                        let refresh = result
                                            .as_ref()
                                            .is_err_and(|error| error.needs_refresh());
                                        state.reply(Reply::EmoteUploaded {
                                            origin: origin.clone(),
                                            name,
                                            result,
                                        });
                                        if refresh {
                                            state.refresh_home_now(origin);
                                        }
                                    }
                                    NetworkReply::EmoteDeleted { origin, id, result } => {
                                        let refresh = result
                                            .as_ref()
                                            .is_err_and(|error| error.needs_refresh());
                                        state.reply(Reply::EmoteDeleted {
                                            origin: origin.clone(),
                                            id,
                                            result,
                                        });
                                        if refresh {
                                            state.refresh_home_now(origin);
                                        }
                                    }
                                    NetworkReply::Leave { origin, result } => {
                                        state.leave_result(origin, result);
                                    }
                                }
                            }
                            Some(event) = text_updates.recv() => state.text_update(event),
                            Some(update) = voice_update(&mut state.voice) => state.voice_update(update),
                        }
                    }
                })
            })?;
        Ok(Self { commands, replies })
    }
}

struct ActiveVoice {
    origin: Origin,
    session: voice::Session,
}

async fn voice_update(voice: &mut Option<ActiveVoice>) -> Option<voice::Update> {
    match voice {
        Some(voice) => voice.session.receive().await,
        None => pending().await,
    }
}

// A join checks for an existing membership before submitting the invite. Only one
// of these phases can own the same origin's HTTP traffic at a time.
enum JoinAttempt {
    Checking {
        origin: Origin,
        request: JoinRequest,
    },
    Posting(Origin),
}

const INITIAL_HOME_RETRY: Duration = Duration::from_secs(1);
const MAX_HOME_RETRY: Duration = Duration::from_secs(15);

struct HomeTask {
    abort: AbortHandle,
    wake: Option<oneshot::Sender<()>>,
}

async fn settle_auth_result(
    api: &Api,
    origin: &Origin,
    token: &str,
    result: Result<Home, ApiError>,
) -> Result<Home, ApiError> {
    let error = match result {
        Ok(home) => return Ok(home),
        Err(error) => error,
    };
    if !matches!(
        error,
        ApiError::MembershipUnknown | ApiError::MembershipLost | ApiError::InvalidPasswordReset
    ) {
        return Err(error);
    }
    settle_probe(error, api.home(origin, token).await)
}

fn settle_probe(original: ApiError, probe: Result<Home, ApiError>) -> Result<Home, ApiError> {
    match probe {
        Ok(home) => Ok(home),
        Err(ApiError::MembershipUnknown | ApiError::MembershipLost) => Err(original),
        Err(_) => Err(ApiError::UnexpectedResponse),
    }
}

enum NetworkReply {
    Home {
        origin: Origin,
        delay: Duration,
        result: Result<Home, ApiError>,
    },
    Join {
        origin: Origin,
        request: JoinRequest,
        result: Result<Home, ApiError>,
    },
    SignIn {
        origin: Origin,
        username: String,
        password: String,
        result: Result<Home, ApiError>,
    },
    Upgrade {
        origin: Origin,
        username: String,
        password: String,
        result: Result<Home, ApiError>,
    },
    ChangeDisplayName {
        origin: Origin,
        result: Result<Home, ApiError>,
    },
    PasswordReset {
        origin: Origin,
        username: String,
        reset_token: String,
        password: String,
        result: Result<Home, ApiError>,
    },
    Admin {
        origin: Origin,
        members_request: bool,
        settings_request: bool,
        invite_request: bool,
        result: Result<AdminData, ApiError>,
    },
    AdminChannel {
        origin: Origin,
        result: Result<AdminData, ChannelError>,
    },
    Thumbnail {
        url: String,
        result: Result<Vec<u8>, ApiError>,
    },
    Appearance {
        origin: Origin,
        action: AppearanceKind,
        result: Result<AppearanceResult, AppearanceError>,
    },
    AttachmentUploaded {
        origin: Origin,
        client_id: String,
        result: Result<AttachmentDraft, AttachmentError>,
    },
    AttachmentFetched {
        origin: Origin,
        attachment_id: String,
        kind: AttachmentKind,
        result: Result<Vec<u8>, AttachmentError>,
    },
    AttachmentDownloaded {
        origin: Origin,
        attachment_id: String,
        result: Result<Vec<u8>, AttachmentError>,
    },
    EmoteUploaded {
        origin: Origin,
        name: String,
        result: Result<Emote, EmoteError>,
    },
    EmoteDeleted {
        origin: Origin,
        id: String,
        result: Result<(), EmoteError>,
    },
    Leave {
        origin: Origin,
        result: Result<(), ApiError>,
    },
    ScreenSources {
        id: Uuid,
        result: Result<Vec<crate::screen_capture::ScreenSource>, String>,
    },
}

#[derive(Clone, Copy)]
enum MembershipFailure {
    Unknown,
    Lost,
}

struct State {
    profile: Profile,
    store: Box<dyn CredentialStore>,
    remember_me: bool,
    plaintext_credentials: Vec<Origin>,
    /// Origins whose current in-memory token is already in the credential store.
    stored_credentials: HashSet<Origin>,
    /// Origins whose token was minted this run for a previously token-less
    /// membership; cleared if the attempt fails so no unverified token persists.
    minted_credentials: HashSet<Origin>,
    audio: AudioSettings,
    noise_suppression: Arc<AtomicU8>,
    agc: Arc<AtomicBool>,
    member_gains: audio::GainTable,
    api: Option<Arc<Api>>,
    memberships: Vec<SavedMembership>,
    network: JoinSet<NetworkReply>,
    homes: HashMap<Origin, HomeTask>,
    join: Option<JoinAttempt>,
    text: HashMap<Arc<Origin>, text::Session>,
    text_events: UnboundedSender<text::Event>,
    text_generation: u64,
    voice: Option<ActiveVoice>,
    responses: mpsc::Sender<Reply>,
}

fn generate_token() -> Result<String, JoinFailure> {
    let mut token = [0; 32];
    getrandom::fill(&mut token).map_err(|_| JoinFailure::Generate)?;
    Ok(URL_SAFE_NO_PAD.encode(token))
}

impl State {
    fn handle(&mut self, command: Command) {
        match command {
            Command::OpenProfile => self.open_profile(),
            Command::Join(origin, request) => self.join(origin, request),
            Command::SignIn(origin, request) => self.signin(origin, request),
            Command::Unlock(origin) => self.unlock(origin),
            Command::ResetPassword(origin, request) => self.reset_password(origin, request),
            Command::Admin(origin, action) => self.admin(origin, action),
            Command::UpgradeAccount(origin, request) => self.upgrade_account(origin, request),
            Command::ChangeDisplayName(origin, display_name) => {
                self.change_display_name(origin, display_name)
            }
            Command::SetMemberGain(origin, member_id, gain) => {
                self.set_member_gain(origin, member_id, gain)
            }
            Command::FetchHome(origin) => self.fetch_home(origin),
            Command::SignOut(origin) => self.sign_out(origin),
            Command::ChangeServerAddress { origin, new_origin } => {
                self.change_server_address(origin, new_origin)
            }
            Command::Leave(origin) => self.leave(origin),
            Command::Appearance(origin, action) => self.appearance(origin, action),
            Command::SetRememberMe(remember) => self.set_remember_me(remember),
            Command::SetAudioDevices(settings) => {
                self.noise_suppression.store(
                    audio::SuppressionMode::from_settings(
                        settings.noise_suppression,
                        settings.noise_suppression_model,
                    ) as u8,
                    Ordering::Relaxed,
                );
                self.agc.store(settings.agc, Ordering::Relaxed);
                self.audio = settings;
                if self.profile.save_audio_settings(&self.audio).is_err() {
                    self.reply(Reply::AudioSettingsSaveFailed);
                }
            }
            Command::Text(origin, generation, request) => {
                if let Some(session) = self
                    .text
                    .get(&origin)
                    .filter(|session| session.generation == generation)
                {
                    session.send(request);
                }
            }
            Command::Voice(origin, generation, command) => {
                self.voice_command(origin, generation, command)
            }
            Command::FetchThumbnail(origin, url) => self.fetch_thumbnail(origin, url),
            Command::ListScreenSources { id } => {
                self.network.spawn(async move {
                    NetworkReply::ScreenSources {
                        id,
                        result: crate::screen_capture::list_sources().await,
                    }
                });
            }
            Command::UploadAttachment {
                origin,
                client_id,
                target,
                name,
                content_type,
                bytes,
            } => self.upload_attachment(origin, client_id, target, name, content_type, bytes),
            Command::FetchAttachment {
                origin,
                attachment_id,
                kind,
                url,
            } => self.fetch_attachment(origin, attachment_id, kind, url),
            Command::DownloadAttachment {
                origin,
                attachment_id,
                url,
            } => self.download_attachment(origin, attachment_id, url),
            Command::UploadEmote {
                origin,
                name,
                bytes,
            } => self.upload_emote(origin, name, bytes),
            Command::DeleteEmote { origin, id } => self.delete_emote(origin, id),
        }
    }

    fn set_member_gain(&mut self, origin: Origin, member_id: String, gain: f32) {
        let gain = audio::clamp_gain(gain);
        let key = audio::gain_key(origin.as_str(), &member_id);
        let snapshot = {
            let mut table = self.member_gains.lock().unwrap();
            table.insert(key, gain);
            table.clone()
        };
        if self.profile.save_member_gains(&snapshot).is_err() {
            self.reply(Reply::MemberGainSaveFailed { origin });
        }
    }

    fn fetch_thumbnail(&mut self, origin: Origin, url: String) {
        let Some(key) = thumbnail_cache_key(&url) else {
            self.reply(Reply::Thumbnail {
                url,
                result: Err(ApiError::UnexpectedResponse),
            });
            return;
        };
        let Some(token) = self
            .membership(&origin)
            .and_then(|saved| saved.token.clone())
        else {
            self.reply(Reply::Thumbnail {
                url,
                result: Err(ApiError::MembershipUnknown),
            });
            return;
        };
        let cache_dir = self.profile.directory().join("thumbnails");
        let cache_path = cache_dir.join(format!("{key}.png"));
        if let Ok(bytes) = std::fs::read(&cache_path) {
            if !bytes.is_empty() && thumbnail_dimensions(&bytes).is_some() {
                self.reply(Reply::Thumbnail {
                    url,
                    result: Ok(bytes),
                });
                return;
            }
            let _ = std::fs::remove_file(&cache_path);
        }
        let api = self.api();
        self.network.spawn(async move {
            let result = match api {
                Ok(api) => api.thumbnail(&origin, &token, &url).await,
                Err(error) => Err(error),
            };
            let result = match result {
                Ok(bytes) if validate_thumbnail(&bytes) => Ok(bytes),
                Ok(_) => Err(ApiError::UnexpectedResponse),
                Err(error) => Err(error),
            };
            if let Ok(bytes) = &result {
                let _ = store_thumbnail(&cache_dir, &cache_path, bytes);
            }
            NetworkReply::Thumbnail { url, result }
        });
    }

    fn reply(&self, reply: Reply) {
        let _ = self.responses.send(reply);
    }

    fn open_profile(&mut self) {
        match self.profile.load() {
            Ok(loaded) => {
                self.remember_me = loaded.remember_me;
                self.memberships = crate::creds::resolve(
                    &loaded.memberships,
                    loaded.remember_me,
                    self.store.as_ref(),
                    self.profile.directory(),
                );
                // Tokens resolved from the store (file row carried none) are
                // already stored; tokens from the file are plain until a
                // successful migration below.
                self.stored_credentials = loaded
                    .memberships
                    .iter()
                    .zip(self.memberships.iter())
                    .filter(|(file, resolved)| file.token.is_none() && resolved.token.is_some())
                    .map(|(_, resolved)| resolved.origin.clone())
                    .collect();
            }
            Err(error) => return self.reply(Reply::ProfileReadFailed(error)),
        }
        // Re-persisting migrates plain-text tokens into the credential store
        // when one is available and scrubs them from the membership file.
        let _ = self.persist();
        let origins = self
            .memberships
            .iter()
            .filter(|saved| saved.joined)
            .map(|saved| saved.origin.clone())
            .collect::<Vec<_>>();
        let signed_out = self
            .memberships
            .iter()
            .filter(|saved| saved.joined && saved.token.is_none())
            .map(|saved| saved.origin.clone())
            .collect();
        self.reply(Reply::ProfileOpened {
            origins,
            signed_out,
        });
        // Probe pending (joined=false) credentials too: a join whose response
        // was lost after the server committed recovers here via home_result.
        let to_fetch: Vec<Origin> = self
            .memberships
            .iter()
            .filter(|saved| saved.token.is_some())
            .map(|saved| saved.origin.clone())
            .collect();
        for origin in to_fetch {
            self.fetch_home(origin);
        }
    }

    fn persist(&mut self) -> io::Result<()> {
        let (rows, plaintext) = crate::creds::to_file(
            &self.memberships,
            self.remember_me,
            &self.stored_credentials,
            self.store.as_ref(),
            self.profile.directory(),
        );
        self.plaintext_credentials = plaintext.clone();
        if self.remember_me {
            self.stored_credentials = self
                .memberships
                .iter()
                .filter(|saved| {
                    saved.token.is_some() && !self.plaintext_credentials.contains(&saved.origin)
                })
                .map(|saved| saved.origin.clone())
                .collect();
        } else {
            self.stored_credentials.clear();
        }
        let result = self.profile.save(&rows, self.remember_me);
        self.reply(Reply::CredentialStorage {
            remember_me: self.remember_me,
            plaintext: self.plaintext_credentials.clone(),
        });
        result
    }

    /// Moves a remembered credential back into a signed-in-again membership.
    /// Reading the store may prompt for biometrics; returns false when
    /// remember-me is off, the membership is not joined, or no token is stored.
    fn restore_credential(&mut self, origin: &Origin) -> bool {
        if !self.remember_me {
            return false;
        }
        let Some(index) = self
            .memberships
            .iter()
            .position(|saved| &saved.origin == origin && saved.joined)
        else {
            return false;
        };
        let account = crate::creds::account(self.profile.directory(), origin);
        let Some(token) = self.store.get(&account) else {
            return false;
        };
        self.memberships[index].token = Some(token);
        self.stored_credentials.insert(origin.clone());
        let _ = self.persist();
        true
    }

    fn unlock(&mut self, origin: Origin) {
        if self.restore_credential(&origin) {
            self.fetch_home(origin);
        } else {
            self.reply(Reply::UnlockFailed { origin });
        }
    }

    fn set_remember_me(&mut self, remember_me: bool) {
        let previous = self.remember_me;
        self.remember_me = remember_me;
        if !remember_me {
            self.stored_credentials.clear();
        }
        if self.persist().is_err() {
            // Stored credentials on disk are unchanged; stay on the old setting.
            self.remember_me = previous;
            let _ = self.persist();
            return;
        }
        if !remember_me {
            for membership in &self.memberships {
                let account = crate::creds::account(self.profile.directory(), &membership.origin);
                self.store.delete(&account);
            }
        }
    }

    fn clear_minted(&mut self, origin: &Origin) {
        let pending = self.minted_credentials.remove(origin)
            || self
                .membership(origin)
                .is_some_and(|saved| !saved.joined && saved.token.is_some());
        if !pending {
            return;
        }
        self.stored_credentials.remove(origin);
        self.store
            .delete(&crate::creds::account(self.profile.directory(), origin));
        if let Some(saved) = self.memberships.iter_mut().find(|s| &s.origin == origin) {
            saved.token = None;
        }
        let _ = self.persist();
    }

    fn membership(&self, origin: &Origin) -> Option<&SavedMembership> {
        self.memberships
            .iter()
            .find(|saved| &saved.origin == origin)
    }

    fn api(&mut self) -> Result<Arc<Api>, ApiError> {
        if self.api.is_none() {
            self.api = Some(Arc::new(Api::new()?));
        }
        Ok(Arc::clone(self.api.as_ref().expect("client initialized")))
    }

    fn refresh_home_now(&mut self, origin: Origin) {
        if let Some(task) = self.homes.remove(&origin) {
            task.abort.abort();
        }
        self.start_home(origin, Duration::ZERO);
    }

    fn sign_out(&mut self, origin: Origin) {
        let Some(index) = self
            .memberships
            .iter()
            .position(|saved| saved.origin == origin)
        else {
            self.reply(Reply::SignedOut {
                origin,
                cleared: true,
            });
            return;
        };
        let previous_token = self.memberships[index].token.take();
        let previous_stored = self.stored_credentials.clone();
        let previous_plaintext = self.plaintext_credentials.clone();
        let previous_minted = self.minted_credentials.contains(&origin);
        self.stored_credentials.remove(&origin);
        self.minted_credentials.remove(&origin);
        if self.persist().is_err() {
            self.memberships[index].token = previous_token;
            self.stored_credentials = previous_stored;
            self.plaintext_credentials = previous_plaintext;
            if previous_minted {
                self.minted_credentials.insert(origin.clone());
            }
            self.reply(Reply::CredentialStorage {
                remember_me: self.remember_me,
                plaintext: self.plaintext_credentials.clone(),
            });
            self.reply(Reply::SignedOut {
                origin,
                cleared: false,
            });
            return;
        }
        if let Some(task) = self.homes.remove(&origin) {
            task.abort.abort();
        }
        self.text.remove(&origin);
        if let Some(voice) = self.voice.as_mut().filter(|voice| voice.origin == origin) {
            voice.session.stop();
        }
        let account = crate::creds::account(self.profile.directory(), &origin);
        self.store.delete(&account);
        self.reply(Reply::SignedOut {
            origin,
            cleared: true,
        });
    }

    fn change_server_address(&mut self, origin: Origin, new_origin: Origin) {
        if origin == new_origin {
            self.reply(Reply::ServerAddressChangeFailed {
                origin,
                error: "That is already this server's address.".into(),
            });
            return;
        }
        if self
            .memberships
            .iter()
            .any(|saved| saved.origin == new_origin)
        {
            self.reply(Reply::ServerAddressChangeFailed {
                origin,
                error: "Another server is already added at that address.".into(),
            });
            return;
        }
        if self
            .voice
            .as_ref()
            .is_some_and(|voice| voice.origin == origin)
        {
            self.reply(Reply::ServerAddressChangeFailed {
                origin,
                error: "Leave the voice call before changing this server's address.".into(),
            });
            return;
        }
        if self.join.as_ref().is_some_and(|join| {
            matches!(
                join,
                JoinAttempt::Posting(posting) if posting == &origin
            ) || matches!(
                join,
                JoinAttempt::Checking { origin: checking, .. } if checking == &origin
            )
        }) {
            self.reply(Reply::ServerAddressChangeFailed {
                origin,
                error:
                    "Wait for the current server request to finish before changing this address."
                        .into(),
            });
            return;
        }
        match self.migrate_server_address(&origin, &new_origin) {
            Ok(()) => self.reply(Reply::ServerAddressChanged { origin, new_origin }),
            Err(error) => self.reply(Reply::ServerAddressChangeFailed { origin, error }),
        }
    }

    fn migrate_server_address(&mut self, old: &Origin, new: &Origin) -> Result<(), String> {
        let index = self
            .memberships
            .iter()
            .position(|saved| &saved.origin == old)
            .ok_or_else(|| "That server is no longer in this profile.".to_owned())?;
        if self.memberships.iter().any(|saved| &saved.origin == new) {
            return Err("Another server is already added at that address.".into());
        }
        if self
            .voice
            .as_ref()
            .is_some_and(|voice| voice.origin == *old)
        {
            return Err("Leave the voice call before changing this server's address.".into());
        }
        let previous_token = self.memberships[index].token.take();
        let previous_stored = self.stored_credentials.clone();
        let previous_plaintext = self.plaintext_credentials.clone();
        let previous_minted = self.minted_credentials.clone();
        self.memberships[index].origin = new.clone();
        self.stored_credentials.remove(old);
        self.minted_credentials.remove(old);
        self.plaintext_credentials.retain(|origin| origin != old);
        if self.persist().is_err() {
            self.memberships[index].origin = old.clone();
            self.memberships[index].token = previous_token;
            self.stored_credentials = previous_stored;
            self.plaintext_credentials = previous_plaintext;
            self.minted_credentials = previous_minted;
            let _ = self.persist();
            return Err(
                "Could not save this profile. Check its directory and permissions before retrying."
                    .into(),
            );
        }
        if let Some(task) = self.homes.remove(old) {
            task.abort.abort();
        }
        self.text.remove(old);
        let old_account = crate::creds::account(self.profile.directory(), old);
        self.store.delete(&old_account);
        self.migrate_member_gains(old, new);
        Ok(())
    }

    fn migrate_member_gains(&mut self, old: &Origin, new: &Origin) {
        let old_prefix = format!("{}|", old.as_str());
        let new_prefix = format!("{}|", new.as_str());
        let Ok(mut gains) = self.member_gains.lock() else {
            return;
        };
        let moved: Vec<(String, f32)> = gains
            .iter()
            .filter_map(|(key, value)| {
                key.strip_prefix(&old_prefix)
                    .map(|rest| (format!("{new_prefix}{rest}"), *value))
            })
            .collect();
        if moved.is_empty() {
            return;
        }
        gains.retain(|key, _| !key.starts_with(&old_prefix));
        for (key, value) in moved {
            gains.insert(key, value);
        }
        let snapshot = gains.clone();
        drop(gains);
        let _ = self.profile.save_member_gains(&snapshot);
    }

    fn leave(&mut self, origin: Origin) {
        let Some(saved) = self.membership(&origin).cloned() else {
            self.finish_leave(origin);
            return;
        };
        let Some(token) = saved.token else {
            self.finish_leave(origin);
            return;
        };
        let api = match self.api() {
            Ok(api) => api,
            Err(error) => {
                self.reply(Reply::LeaveFailed { origin, error });
                return;
            }
        };
        self.network.spawn(async move {
            let result = api.leave_server(&saved.origin, &token).await;
            NetworkReply::Leave {
                origin: saved.origin,
                result,
            }
        });
    }

    fn leave_result(&mut self, origin: Origin, result: Result<(), ApiError>) {
        match result {
            // A lost or unrecognized token cannot remove the server-side row, but
            // the local membership and credential are stale and must not linger.
            Ok(()) | Err(ApiError::MembershipLost) | Err(ApiError::MembershipUnknown) => {
                self.finish_leave(origin)
            }
            Err(error) => self.reply(Reply::LeaveFailed { origin, error }),
        }
    }

    fn finish_leave(&mut self, origin: Origin) {
        if let Some(index) = self
            .memberships
            .iter()
            .position(|saved| saved.origin == origin)
        {
            self.memberships.remove(index);
        }
        self.stored_credentials.remove(&origin);
        self.minted_credentials.remove(&origin);
        let account = crate::creds::account(self.profile.directory(), &origin);
        self.store.delete(&account);
        if let Some(task) = self.homes.remove(&origin) {
            task.abort.abort();
        }
        self.text.remove(&origin);
        if let Some(voice) = self.voice.as_mut().filter(|voice| voice.origin == origin) {
            voice.session.stop();
        }
        let cleared = self.persist().is_ok();
        self.reply(Reply::Left { origin, cleared });
    }

    fn appearance(&mut self, origin: Origin, action: AppearanceAction) {
        let kind = action.kind();
        let fail = |state: &Self, error: AppearanceError| {
            state.reply(Reply::Appearance {
                origin: origin.clone(),
                action: kind,
                result: Err(error),
            });
        };
        let Some(token) = self
            .membership(&origin)
            .and_then(|saved| saved.token.clone())
        else {
            return fail(self, AppearanceError::Api(ApiError::MembershipUnknown));
        };
        let api = match self.api() {
            Ok(api) => api,
            Err(error) => return fail(self, AppearanceError::Api(error)),
        };
        self.network.spawn(async move {
            let result = match action {
                AppearanceAction::UploadAvatar(bytes) => api
                    .upload_avatar(&origin, &token, bytes)
                    .await
                    .map(|()| AppearanceResult::Done),
                AppearanceAction::RemoveAvatar => api
                    .delete_avatar(&origin, &token)
                    .await
                    .map(|()| AppearanceResult::Done),
                AppearanceAction::UploadServerIcon(bytes) => api
                    .upload_server_icon(&origin, &token, bytes)
                    .await
                    .map(|()| AppearanceResult::Done),
                AppearanceAction::RemoveServerIcon => api
                    .delete_server_icon(&origin, &token)
                    .await
                    .map(|()| AppearanceResult::Done),
                AppearanceAction::SetTheme(theme) => api
                    .set_server_theme(&origin, &token, &theme)
                    .await
                    .map(AppearanceResult::ThemeSet),
                AppearanceAction::ClearTheme => api
                    .clear_server_theme(&origin, &token)
                    .await
                    .map(|()| AppearanceResult::ThemeCleared),
            };
            NetworkReply::Appearance {
                origin,
                action: kind,
                result,
            }
        });
    }

    fn attachment_token_and_api(
        &mut self,
        origin: &Origin,
    ) -> Result<(String, Arc<Api>), AttachmentError> {
        let token = self
            .membership(origin)
            .and_then(|saved| saved.token.clone())
            .ok_or(AttachmentError::Api(ApiError::MembershipUnknown))?;
        let api = self.api().map_err(AttachmentError::Api)?;
        Ok((token, api))
    }

    fn upload_attachment(
        &mut self,
        origin: Origin,
        client_id: String,
        target: UploadTarget,
        name: String,
        content_type: String,
        bytes: Vec<u8>,
    ) {
        let (token, api) = match self.attachment_token_and_api(&origin) {
            Ok(prepared) => prepared,
            Err(error) => {
                return self.reply(Reply::AttachmentUploaded {
                    origin,
                    client_id,
                    result: Err(error),
                });
            }
        };
        self.network.spawn(async move {
            let result = api
                .upload_attachment(&origin, &token, &target, &name, &content_type, bytes)
                .await;
            NetworkReply::AttachmentUploaded {
                origin,
                client_id,
                result,
            }
        });
    }

    fn fetch_attachment(
        &mut self,
        origin: Origin,
        attachment_id: String,
        kind: AttachmentKind,
        url: String,
    ) {
        let (token, api) = match self.attachment_token_and_api(&origin) {
            Ok(prepared) => prepared,
            Err(error) => {
                return self.reply(Reply::AttachmentFetched {
                    origin,
                    attachment_id,
                    kind,
                    result: Err(error),
                });
            }
        };
        self.network.spawn(async move {
            let result = api.fetch_attachment(&origin, &token, &url).await;
            NetworkReply::AttachmentFetched {
                origin,
                attachment_id,
                kind,
                result,
            }
        });
    }

    fn download_attachment(&mut self, origin: Origin, attachment_id: String, url: String) {
        let (token, api) = match self.attachment_token_and_api(&origin) {
            Ok(prepared) => prepared,
            Err(error) => {
                return self.reply(Reply::AttachmentDownloaded {
                    origin,
                    attachment_id,
                    result: Err(error),
                });
            }
        };
        self.network.spawn(async move {
            let result = api.fetch_attachment(&origin, &token, &url).await;
            NetworkReply::AttachmentDownloaded {
                origin,
                attachment_id,
                result,
            }
        });
    }

    fn emote_token_and_api(&mut self, origin: &Origin) -> Result<(String, Arc<Api>), EmoteError> {
        let token = self
            .membership(origin)
            .and_then(|saved| saved.token.clone())
            .ok_or(EmoteError::Api(ApiError::MembershipUnknown))?;
        let api = self.api().map_err(EmoteError::Api)?;
        Ok((token, api))
    }

    fn upload_emote(&mut self, origin: Origin, name: String, bytes: Vec<u8>) {
        let (token, api) = match self.emote_token_and_api(&origin) {
            Ok(prepared) => prepared,
            Err(error) => {
                return self.reply(Reply::EmoteUploaded {
                    origin,
                    name,
                    result: Err(error),
                });
            }
        };
        self.network.spawn(async move {
            let result = api.upload_emote(&origin, &token, &name, bytes).await;
            NetworkReply::EmoteUploaded {
                origin,
                name,
                result,
            }
        });
    }

    fn delete_emote(&mut self, origin: Origin, id: String) {
        let (token, api) = match self.emote_token_and_api(&origin) {
            Ok(prepared) => prepared,
            Err(error) => {
                return self.reply(Reply::EmoteDeleted {
                    origin,
                    id,
                    result: Err(error),
                });
            }
        };
        self.network.spawn(async move {
            let result = api.delete_emote(&origin, &token, &id).await;
            NetworkReply::EmoteDeleted { origin, id, result }
        });
    }

    fn fetch_home(&mut self, origin: Origin) {
        if let Some(task) = self.homes.get_mut(&origin) {
            if let Some(wake) = task.wake.take() {
                let _ = wake.send(());
            }
        } else if !matches!(&self.join, Some(JoinAttempt::Posting(posting)) if *posting == origin) {
            self.start_home(origin, Duration::ZERO);
        }
    }

    fn start_home(&mut self, origin: Origin, delay: Duration) {
        let Some(saved) = self.membership(&origin).cloned() else {
            return;
        };
        let Some(token) = saved.token.clone() else {
            return;
        };
        let api = self.api();
        let (wake, waiting) = if delay.is_zero() {
            (None, None)
        } else {
            let (wake, waiting) = oneshot::channel();
            (Some(wake), Some(waiting))
        };
        let abort = self.network.spawn(async move {
            if let Some(waiting) = waiting {
                tokio::select! {
                    () = tokio::time::sleep(delay) => {}
                    _ = waiting => {}
                }
            }
            let result = match api {
                Ok(api) => api.home(&saved.origin, &token).await,
                Err(error) => Err(error),
            };
            NetworkReply::Home {
                origin: saved.origin,
                delay,
                result,
            }
        });
        self.homes.insert(origin, HomeTask { abort, wake });
    }

    fn join(&mut self, origin: Origin, request: JoinRequest) {
        assert!(
            self.join.is_none(),
            "the client submits one invite at a time"
        );
        if self
            .membership(&origin)
            .is_some_and(|saved| saved.token.is_some())
        {
            self.join = Some(JoinAttempt::Checking {
                origin: origin.clone(),
                request,
            });
            self.fetch_home(origin);
        } else {
            self.post_join(origin, request);
        }
    }

    fn checking_join(&self, origin: &Origin) -> bool {
        matches!(&self.join, Some(JoinAttempt::Checking { origin: checking, .. }) if checking == origin)
    }

    fn take_checked_invite(&mut self, origin: &Origin) -> Option<JoinRequest> {
        if self.checking_join(origin)
            && let Some(JoinAttempt::Checking { request, .. }) = self.join.take()
        {
            Some(request)
        } else {
            None
        }
    }

    fn prepare_join(
        &mut self,
        origin: &Origin,
    ) -> Result<(Arc<Api>, SavedMembership), JoinFailure> {
        let api = self.api()?;
        if let Some(saved) = self.membership(origin) {
            if saved.token.is_some() {
                return Ok((api, saved.clone()));
            }
            // A remembered credential is gone (opted out or store entry
            // deleted): mint a fresh one for this attempt.
            let token = generate_token()?;
            let saved = self
                .memberships
                .iter_mut()
                .find(|saved| &saved.origin == origin)
                .expect("membership exists above");
            saved.token = Some(token);
            let prepared = saved.clone();
            self.stored_credentials.remove(origin);
            self.minted_credentials.insert(origin.clone());
            if self.persist().is_err() {
                self.minted_credentials.remove(origin);
                if let Some(saved) = self.memberships.iter_mut().find(|s| &s.origin == origin) {
                    saved.token = None;
                }
                return Err(JoinFailure::Save);
            }
            return Ok((api, prepared));
        }
        let saved = SavedMembership {
            origin: origin.clone(),
            token: Some(generate_token()?),
            joined: false,
        };
        // Keep the credential even if this request is rejected or its response is lost.
        self.memberships.push(saved.clone());
        if self.persist().is_err() {
            self.memberships.pop();
            return Err(JoinFailure::Save);
        }
        Ok((api, saved))
    }

    fn post_join(&mut self, origin: Origin, request: JoinRequest) {
        let (api, saved) = match self.prepare_join(&origin) {
            Ok(prepared) => prepared,
            Err(error) => return self.reply(Reply::JoinFailed { request, error }),
        };
        self.join = Some(JoinAttempt::Posting(origin));
        let token = saved.token.clone().expect("prepared credential");
        self.network.spawn(async move {
            let result = api.signup(&saved.origin, &token, &request).await;
            let result = settle_auth_result(&api, &saved.origin, &token, result).await;
            NetworkReply::Join {
                origin: saved.origin,
                request,
                result,
            }
        });
    }

    fn home_result(&mut self, origin: Origin, delay: Duration, result: Result<Home, ApiError>) {
        let invite = self.take_checked_invite(&origin);
        match result {
            Ok(home) => {
                let server = self.admitted(&origin, home);
                // A prior join can have committed even when its response was lost.
                self.reply(if invite.is_some() {
                    Reply::Joined { origin, server }
                } else {
                    Reply::HomeLoaded {
                        origin,
                        result: Ok(server),
                    }
                });
            }
            Err(ApiError::MembershipUnknown) => {
                self.membership_failed(&origin, MembershipFailure::Unknown);
                if let Some(request) = invite {
                    self.post_join(origin, request);
                }
            }
            Err(ApiError::MembershipLost) => {
                self.membership_failed(&origin, MembershipFailure::Lost);
                if let Some(request) = invite {
                    self.post_join(origin, request);
                }
            }
            Err(error @ ApiError::Compatibility { .. }) => {
                if let Some(request) = invite {
                    self.clear_minted(&origin);
                    self.reply(Reply::JoinFailed {
                        request,
                        error: error.into(),
                    });
                } else {
                    self.reply(Reply::HomeLoaded {
                        origin,
                        result: Err(error),
                    });
                }
            }
            Err(error) => {
                if let Some(request) = invite {
                    self.reply(Reply::JoinFailed {
                        request,
                        error: error.clone().into(),
                    });
                }
                if !self.text.contains_key(&origin) {
                    // A pending credential may already have been admitted. Keep
                    // checking until the host can confirm either way.
                    self.reply(Reply::HomeLoaded {
                        origin: origin.clone(),
                        result: Err(error),
                    });
                    let retry = (delay * 2).clamp(INITIAL_HOME_RETRY, MAX_HOME_RETRY);
                    self.start_home(origin, retry);
                }
            }
        }
    }

    fn signin(&mut self, origin: Origin, request: SignInRequest) {
        assert!(
            self.join.is_none(),
            "the client submits one invite at a time"
        );
        let (api, saved) = match self.prepare_join(&origin) {
            Ok(prepared) => prepared,
            Err(error) => {
                return self.reply(Reply::SignInFailed {
                    username: request.username,
                    password: request.password,
                    error: error.into(),
                });
            }
        };
        self.join = Some(JoinAttempt::Posting(origin));
        let token = saved.token.clone().expect("prepared credential");
        self.network.spawn(async move {
            let result = api.signin(&saved.origin, &token, &request).await;
            let result = settle_auth_result(&api, &saved.origin, &token, result).await;
            NetworkReply::SignIn {
                origin: saved.origin,
                username: request.username,
                password: request.password,
                result,
            }
        });
    }

    fn upgrade_account(&mut self, origin: Origin, request: UpgradeRequest) {
        let Some(saved) = self.membership(&origin).cloned() else {
            return self.reply(Reply::AccountUpgradeFailed {
                origin,
                username: request.username,
                password: request.password,
                error: ApiError::MembershipUnknown,
            });
        };
        let api = match self.api() {
            Ok(api) => api,
            Err(error) => {
                return self.reply(Reply::AccountUpgradeFailed {
                    origin,
                    username: request.username,
                    password: request.password,
                    error,
                });
            }
        };
        let Some(token) = saved.token.clone() else {
            return self.reply(Reply::AccountUpgradeFailed {
                origin,
                username: request.username,
                password: request.password,
                error: ApiError::MembershipUnknown,
            });
        };
        self.network.spawn(async move {
            let result = api.upgrade_account(&saved.origin, &token, &request).await;
            NetworkReply::Upgrade {
                origin: saved.origin,
                username: request.username,
                password: request.password,
                result,
            }
        });
    }

    fn upgrade_result(
        &mut self,
        origin: Origin,
        username: String,
        password: String,
        result: Result<Home, ApiError>,
    ) {
        match result {
            Ok(home) => {
                let server = self.admitted(&origin, home);
                self.reply(Reply::AccountUpgraded { origin, server });
            }
            Err(error) => self.reply(Reply::AccountUpgradeFailed {
                origin,
                username,
                password,
                error,
            }),
        }
    }

    fn change_display_name(&mut self, origin: Origin, display_name: String) {
        let Some(saved) = self.membership(&origin).cloned() else {
            return self.reply(Reply::DisplayNameChangeFailed {
                origin,
                error: ApiError::MembershipUnknown,
            });
        };
        let api = match self.api() {
            Ok(api) => api,
            Err(error) => {
                return self.reply(Reply::DisplayNameChangeFailed { origin, error });
            }
        };
        let Some(token) = saved.token.clone() else {
            return self.reply(Reply::DisplayNameChangeFailed {
                origin,
                error: ApiError::MembershipUnknown,
            });
        };
        self.network.spawn(async move {
            let result = api
                .change_display_name(
                    &saved.origin,
                    &token,
                    &ChangeDisplayNameRequest { display_name },
                )
                .await;
            NetworkReply::ChangeDisplayName {
                origin: saved.origin,
                result,
            }
        });
    }

    fn display_name_result(&mut self, origin: Origin, result: Result<Home, ApiError>) {
        match result {
            Ok(home) => {
                let server = self.admitted(&origin, home);
                self.reply(Reply::DisplayNameChanged { origin, server });
            }
            Err(error) => self.reply(Reply::DisplayNameChangeFailed { origin, error }),
        }
    }

    fn admin(&mut self, origin: Origin, action: AdminAction) {
        let members_request = matches!(action, AdminAction::Members);
        let settings_request = matches!(
            action,
            AdminAction::AttachmentLimits | AdminAction::SetAttachmentLimits(_)
        );
        let invite_request = matches!(action, AdminAction::CreateInvite { .. });
        let channel_request = matches!(
            action,
            AdminAction::Channels
                | AdminAction::CreateChannel { .. }
                | AdminAction::RenameChannel { .. }
                | AdminAction::ArchiveChannel(_)
                | AdminAction::RestoreChannel(_)
        );
        let Some(saved) = self.membership(&origin).cloned() else {
            return self.admin_failure(
                invite_request,
                settings_request,
                channel_request,
                origin,
                ApiError::MembershipUnknown,
            );
        };
        let api = match self.api() {
            Ok(api) => api,
            Err(error) => {
                return self.admin_failure(
                    invite_request,
                    settings_request,
                    channel_request,
                    origin,
                    error,
                );
            }
        };
        let Some(token) = saved.token.clone() else {
            return self.admin_failure(
                invite_request,
                settings_request,
                channel_request,
                origin,
                ApiError::MembershipUnknown,
            );
        };
        if channel_request {
            self.network.spawn(async move {
                let result = match &action {
                    AdminAction::Channels => api
                        .admin_channels(&saved.origin, &token)
                        .await
                        .map(AdminData::Channels),
                    AdminAction::CreateChannel { name, kind } => api
                        .create_channel(
                            &saved.origin,
                            &token,
                            &CreateChannelRequest {
                                name: name.clone(),
                                kind: *kind,
                            },
                        )
                        .await
                        .map(AdminData::Channel),
                    AdminAction::RenameChannel { id, name } => api
                        .rename_channel(
                            &saved.origin,
                            &token,
                            id,
                            &RenameChannelRequest { name: name.clone() },
                        )
                        .await
                        .map(AdminData::Channel),
                    AdminAction::ArchiveChannel(id) => api
                        .archive_channel(&saved.origin, &token, id)
                        .await
                        .map(AdminData::Channel),
                    AdminAction::RestoreChannel(id) => api
                        .restore_channel(&saved.origin, &token, id)
                        .await
                        .map(AdminData::Channel),
                    _ => unreachable!("channel action checked above"),
                };
                NetworkReply::AdminChannel {
                    origin: saved.origin,
                    result,
                }
            });
            return;
        }
        self.network.spawn(async move {
            let result = match &action {
                AdminAction::Members => api
                    .admin_members(&saved.origin, &token)
                    .await
                    .map(AdminData::Members),
                AdminAction::ResetToken(membership_id) => api
                    .admin_reset_token(
                        &saved.origin,
                        &token,
                        &AdminResetTokenRequest {
                            membership_id: membership_id.clone(),
                        },
                    )
                    .await
                    .map(|response| AdminData::ResetToken(response.token)),
                AdminAction::SetAdmin(membership_id, is_admin) => api
                    .admin_set(
                        &saved.origin,
                        &token,
                        membership_id,
                        &AdminGrantRequest {
                            is_admin: *is_admin,
                        },
                    )
                    .await
                    .map(|_| AdminData::Changed(membership_id.clone(), *is_admin)),
                AdminAction::Remove(membership_id) => api
                    .admin_remove(&saved.origin, &token, membership_id)
                    .await
                    .map(|_| AdminData::Removed(membership_id.clone())),
                AdminAction::CreateInvite { expires_in_hours } => api
                    .admin_create_invite(&saved.origin, &token, *expires_in_hours)
                    .await
                    .map(AdminData::Invite),
                AdminAction::AttachmentLimits => api
                    .attachment_limits(&saved.origin, &token)
                    .await
                    .map(AdminData::AttachmentLimits),
                AdminAction::SetAttachmentLimits(settings) => api
                    .set_attachment_limits(&saved.origin, &token, settings)
                    .await
                    .map(AdminData::AttachmentLimits),
                _ => unreachable!("channel action checked above"),
            };
            NetworkReply::Admin {
                origin: saved.origin,
                members_request,
                settings_request,
                invite_request,
                result,
            }
        });
    }

    fn admin_failure(
        &self,
        invite_request: bool,
        settings_request: bool,
        channel_request: bool,
        origin: Origin,
        error: ApiError,
    ) {
        if invite_request {
            self.reply(Reply::AdminInviteFailed { origin, error });
        } else if channel_request {
            self.reply(Reply::AdminChannelFailed {
                origin,
                error: ChannelError::Api(error),
            });
        } else if settings_request {
            self.reply(Reply::AttachmentLimitsFailed { origin, error });
        } else {
            self.reply(Reply::AdminFailed { origin, error });
        }
    }

    fn admin_result(
        &mut self,
        origin: Origin,
        members_request: bool,
        settings_request: bool,
        invite_request: bool,
        result: Result<AdminData, ApiError>,
    ) {
        match result {
            Ok(data) => self.reply(Reply::AdminUpdated { origin, data }),
            Err(error) => {
                self.admin_failure(
                    invite_request,
                    settings_request,
                    false,
                    origin.clone(),
                    error,
                );
                if !members_request && !invite_request {
                    self.admin(origin, AdminAction::Members);
                }
            }
        }
    }

    fn admin_channel_result(&mut self, origin: Origin, result: Result<AdminData, ChannelError>) {
        match result {
            Ok(data) => self.reply(Reply::AdminUpdated { origin, data }),
            Err(error) => {
                if error.needs_refresh() {
                    self.refresh_home_now(origin.clone());
                }
                self.reply(Reply::AdminChannelFailed {
                    origin: origin.clone(),
                    error,
                });
            }
        }
    }

    fn reset_password(&mut self, origin: Origin, request: ResetPasswordRequest) {
        assert!(
            self.join.is_none(),
            "the client submits one invite at a time"
        );
        let (api, saved) = match self.prepare_join(&origin) {
            Ok(prepared) => prepared,
            Err(error) => {
                return self.reply(Reply::ResetPasswordFailed {
                    username: request.username,
                    reset_token: request.reset_token,
                    password: request.password,
                    error: error.into(),
                });
            }
        };
        self.join = Some(JoinAttempt::Posting(origin));
        let token = saved.token.clone().expect("prepared credential");
        self.network.spawn(async move {
            let result = api.reset_password(&saved.origin, &token, &request).await;
            let result = settle_auth_result(&api, &saved.origin, &token, result).await;
            NetworkReply::PasswordReset {
                origin: saved.origin,
                username: request.username,
                reset_token: request.reset_token,
                password: request.password,
                result,
            }
        });
    }

    fn reset_result(
        &mut self,
        origin: Origin,
        username: String,
        reset_token: String,
        password: String,
        result: Result<Home, ApiError>,
    ) {
        match result {
            Ok(home) => {
                let server = self.admitted(&origin, home);
                self.reply(Reply::Joined { origin, server });
            }
            Err(error) => {
                if error.is_definitive_rejection() {
                    self.clear_minted(&origin);
                }
                self.reply(Reply::ResetPasswordFailed {
                    username,
                    reset_token,
                    password,
                    error: error.into(),
                });
            }
        }
    }

    fn signin_result(
        &mut self,
        origin: Origin,
        username: String,
        password: String,
        result: Result<Home, ApiError>,
    ) {
        match result {
            Ok(home) => {
                let server = self.admitted(&origin, home);
                self.reply(Reply::Joined { origin, server });
            }
            Err(error) => {
                if error.is_definitive_rejection() {
                    self.clear_minted(&origin);
                }
                self.reply(Reply::SignInFailed {
                    username,
                    password,
                    error: error.into(),
                });
            }
        }
    }

    fn join_result(
        &mut self,
        origin: Origin,
        request: JoinRequest,
        result: Result<Home, ApiError>,
    ) {
        match result {
            Ok(home) => {
                let server = self.admitted(&origin, home);
                self.reply(Reply::Joined { origin, server });
            }
            Err(error) => {
                if error.is_definitive_rejection() {
                    self.clear_minted(&origin);
                }
                self.reply(Reply::JoinFailed {
                    request,
                    error: error.into(),
                });
            }
        }
    }

    fn admitted(&mut self, origin: &Origin, home: Home) -> ReadyServer {
        self.minted_credentials.remove(origin);
        let saved = self
            .memberships
            .iter_mut()
            .find(|saved| &saved.origin == origin)
            .expect("admitted credential is saved");
        let newly_joined = !saved.joined;
        saved.joined = true;
        let generation = if let Some(session) = self.text.get(origin) {
            session.generation
        } else {
            self.text_generation += 1;
            let origin = Arc::new(origin.clone());
            let token = saved
                .token
                .as_deref()
                .expect("admitted credential is present");
            let session = text::Session::start(
                Arc::clone(&origin),
                token,
                self.text_generation,
                self.text_events.clone(),
            );
            self.text.insert(origin, session);
            self.text_generation
        };
        if newly_joined {
            // If promotion cannot be written, the durable pending credential still
            // recovers this admission on the next startup.
            let _ = self.persist();
        }
        let version = self.api.as_ref().and_then(|api| api.cached_version(origin));
        ReadyServer {
            home,
            version,
            generation,
        }
    }

    fn text_update(&mut self, event: text::Event) {
        if self
            .text
            .get(&event.origin)
            .is_none_or(|session| session.generation != event.generation)
        {
            return;
        }
        let origin = (*event.origin).clone();
        match event.update {
            text::Update::MembershipUnknown => {
                self.live_membership_failed(origin, MembershipFailure::Unknown);
            }
            text::Update::MembershipLost => {
                self.live_membership_failed(origin, MembershipFailure::Lost);
            }
            update => self.reply(Reply::Text { origin, update }),
        }
    }

    fn live_membership_failed(&mut self, origin: Origin, failure: MembershipFailure) {
        if let Some(task) = self.homes.remove(&origin) {
            task.abort.abort();
        }
        self.membership_failed(&origin, failure);
        match failure {
            MembershipFailure::Unknown => {
                if self.checking_join(&origin) {
                    self.fetch_home(origin);
                }
            }
            MembershipFailure::Lost => {
                if let Some(request) = self.take_checked_invite(&origin) {
                    self.post_join(origin, request);
                }
            }
        }
    }

    fn membership_failed(&mut self, origin: &Origin, failure: MembershipFailure) {
        self.text.remove(origin);
        if let Some(voice) = self.voice.as_mut().filter(|voice| &voice.origin == origin) {
            voice.session.stop();
        }
        match failure {
            MembershipFailure::Unknown => {
                if let Some(saved) = self
                    .memberships
                    .iter_mut()
                    .find(|saved| &saved.origin == origin)
                    && std::mem::replace(&mut saved.joined, false)
                {
                    let _ = self.persist();
                }
                self.reply(Reply::HomeLoaded {
                    origin: origin.clone(),
                    result: Err(ApiError::MembershipUnknown),
                });
            }
            MembershipFailure::Lost => {
                let index = self
                    .memberships
                    .iter()
                    .position(|saved| &saved.origin == origin)
                    .expect("rejected credential is saved");
                let saved = self.memberships.remove(index);
                self.stored_credentials.remove(&saved.origin);
                self.minted_credentials.remove(&saved.origin);
                self.store.delete(&crate::creds::account(
                    self.profile.directory(),
                    &saved.origin,
                ));
                let cleared = self.persist().is_ok();
                self.reply(Reply::MembershipLost {
                    origin: saved.origin,
                    cleared,
                });
            }
        }
    }

    fn voice_command(&mut self, origin: Origin, generation: u64, command: voice::Command) {
        match command {
            voice::Command::Join {
                id,
                channel_id,
                member_id,
            } => {
                if self
                    .text
                    .get(&origin)
                    .is_none_or(|session| session.generation != generation)
                {
                    if let Some(voice) = &mut self.voice {
                        voice.session.stop();
                    }
                    self.reply(Reply::Voice {
                        id,
                        update: voice::Update::Ended(voice::End::MembershipUnknown),
                    });
                    return;
                }
                let previous = self.voice.take().map(|voice| voice.session);
                let saved = self
                    .membership(&origin)
                    .expect("authenticated credential is saved");
                let session = voice::Session::start(
                    saved,
                    id,
                    channel_id,
                    member_id,
                    previous,
                    self.audio.clone(),
                    self.noise_suppression.clone(),
                    self.agc.clone(),
                    self.member_gains.clone(),
                );
                self.voice = Some(ActiveVoice { origin, session });
            }
            voice::Command::SetCapture { id, mode } => {
                if let Some(voice) = self
                    .voice
                    .as_ref()
                    .filter(|voice| voice.origin == origin && voice.session.id == id)
                {
                    voice.session.set_capture(mode);
                }
            }
            voice::Command::SetDeafened { id, deafened } => {
                if let Some(voice) = self
                    .voice
                    .as_ref()
                    .filter(|voice| voice.origin == origin && voice.session.id == id)
                {
                    voice.session.set_deafened(deafened);
                }
            }
            voice::Command::WatchScreen { id, share_id } => {
                if let Some(voice) = self.voice.as_ref().filter(|voice| {
                    voice.origin == origin && voice.session.id == id && !voice.session.is_stopping()
                }) && let Ok(share_id) = Uuid::parse_str(&share_id)
                {
                    voice.session.watch_screen(Some(share_id));
                }
            }
            voice::Command::StopWatchingScreen { id } => {
                if let Some(voice) = self.voice.as_ref().filter(|voice| {
                    voice.origin == origin && voice.session.id == id && !voice.session.is_stopping()
                }) {
                    voice.session.watch_screen(None);
                }
            }
            voice::Command::StartScreenShare {
                id,
                source,
                quality,
            } => {
                if let Some(voice) = self.voice.as_ref().filter(|voice| {
                    voice.origin == origin && voice.session.id == id && !voice.session.is_stopping()
                }) {
                    voice.session.start_screen_share(source, quality);
                }
            }
            voice::Command::StopScreenShare { id } => {
                if let Some(voice) = self.voice.as_ref().filter(|voice| {
                    voice.origin == origin && voice.session.id == id && !voice.session.is_stopping()
                }) {
                    voice.session.stop_screen_share();
                }
            }
            voice::Command::StartCamera {
                id,
                device_id,
                quality,
            } => {
                if let Some(voice) = self.voice.as_ref().filter(|voice| {
                    voice.origin == origin && voice.session.id == id && !voice.session.is_stopping()
                }) {
                    voice.session.start_camera(device_id, quality);
                }
            }
            voice::Command::StopCamera { id } => {
                if let Some(voice) = self.voice.as_ref().filter(|voice| {
                    voice.origin == origin && voice.session.id == id && !voice.session.is_stopping()
                }) {
                    voice.session.stop_camera();
                }
            }
            voice::Command::WatchCamera { id, camera_id } => {
                if let Some(voice) = self.voice.as_ref().filter(|voice| {
                    voice.origin == origin && voice.session.id == id && !voice.session.is_stopping()
                }) && let Ok(camera_id) = Uuid::parse_str(&camera_id)
                {
                    voice.session.watch_camera(Some(camera_id));
                }
            }
            voice::Command::StopWatchingCamera { id } => {
                if let Some(voice) = self.voice.as_ref().filter(|voice| {
                    voice.origin == origin && voice.session.id == id && !voice.session.is_stopping()
                }) {
                    voice.session.watch_camera(None);
                }
            }
            voice::Command::Leave { id } => {
                if let Some(voice) = self
                    .voice
                    .as_mut()
                    .filter(|voice| voice.origin == origin && voice.session.id == id)
                {
                    voice.session.stop();
                }
            }
        }
    }

    fn voice_update(&mut self, update: voice::Update) {
        match update {
            voice::Update::Connected
            | voice::Update::MicrophoneError(_)
            | voice::Update::Screen(_)
            | voice::Update::Camera(_)
            | voice::Update::E2ee(_) => {
                let voice = self.voice.as_ref().expect("voice session sent an update");
                if !voice.session.is_stopping() {
                    self.reply(Reply::Voice {
                        id: voice.session.id,
                        update,
                    });
                }
            }
            voice::Update::Ended(end) => {
                let voice = self.voice.take().expect("voice session sent an update");
                let failure = match end {
                    voice::End::MembershipUnknown => Some(MembershipFailure::Unknown),
                    voice::End::MembershipLost => Some(MembershipFailure::Lost),
                    _ => None,
                };
                self.reply(Reply::Voice {
                    id: voice.session.id,
                    update: voice::Update::Ended(end),
                });
                if let Some(failure) = failure.filter(|_| !voice.session.is_stopping()) {
                    self.live_membership_failed(voice.origin, failure);
                }
            }
        }
    }
}

/// The server versions every thumbnail URL with the content-hash prefix
/// (`?v=<hex>`), so the cache file name is keyed by that hash version.
fn thumbnail_cache_key(url: &str) -> Option<String> {
    let (_, query) = url.split_once('?')?;
    let value = query.split('&').find_map(|part| part.strip_prefix("v="))?;
    if !value.is_empty() && value.len() <= 64 && value.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(value.to_ascii_lowercase())
    } else {
        None
    }
}

/// Parse PNG dimensions without allocating pixel buffers. Server thumbnails
/// are capped at 1024x1024; anything larger (or not a PNG) is rejected.
fn thumbnail_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let (width, height) = reader.into_dimensions().ok()?;
    (width > 0 && height > 0 && width <= 1024 && height <= 1024).then_some((width, height))
}

/// Full decode with the same caps before trusting (and caching) bytes, so a
/// corrupt or oversized response degrades to a placeholder instead of a blank
/// tile or a poisoned cache.
fn validate_thumbnail(bytes: &[u8]) -> bool {
    if thumbnail_dimensions(bytes).is_none() {
        return false;
    }
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(1024);
    limits.max_image_height = Some(1024);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().is_ok()
}

fn store_thumbnail(dir: &std::path::Path, path: &std::path::Path, bytes: &[u8]) -> io::Result<()> {
    crate::private_fs::create_private_dir(dir)?;
    let temp = tempfile::NamedTempFile::new_in(dir)?;
    std::fs::write(temp.path(), bytes)?;
    crate::private_fs::set_file_permissions(temp.as_file(), 0o600)?;
    temp.persist(path).map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_actions_map_to_kinds() {
        assert_eq!(
            AppearanceAction::UploadAvatar(vec![1]).kind(),
            AppearanceKind::Avatar
        );
        assert_eq!(
            AppearanceAction::RemoveAvatar.kind(),
            AppearanceKind::Avatar
        );
        assert_eq!(
            AppearanceAction::UploadServerIcon(vec![1]).kind(),
            AppearanceKind::ServerIcon
        );
        assert_eq!(AppearanceAction::ClearTheme.kind(), AppearanceKind::Theme);
    }

    #[test]
    fn thumbnail_cache_keys_use_hash_version() {
        assert_eq!(
            thumbnail_cache_key("/v1/server-icon?v=0123456789ABCDEF").as_deref(),
            Some("0123456789abcdef")
        );
        assert_eq!(
            thumbnail_cache_key("/v1/members/abc/avatar?x=1&v=deadbeef").as_deref(),
            Some("deadbeef")
        );
        assert_eq!(thumbnail_cache_key("/v1/server-icon"), None);
        assert_eq!(thumbnail_cache_key("/v1/server-icon?v="), None);
        assert_eq!(thumbnail_cache_key("/v1/server-icon?v=nothex"), None);
        assert_eq!(
            thumbnail_cache_key(&format!("/v1/server-icon?v={}", "a".repeat(65))),
            None
        );
    }

    fn tiny_png() -> Vec<u8> {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            4,
            4,
            image::Rgba([10, 20, 30, 255]),
        ));
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    #[test]
    fn thumbnails_are_validated_before_caching() {
        let valid = tiny_png();
        assert_eq!(thumbnail_dimensions(&valid), Some((4, 4)));
        assert!(validate_thumbnail(&valid));
        assert!(!validate_thumbnail(b"not a png"));
        assert!(!validate_thumbnail(&valid[..12]));
        let mut corrupt = valid.clone();
        let end = corrupt.len().saturating_sub(16);
        corrupt[end..end + 8].fill(0xff);
        assert!(!validate_thumbnail(&corrupt));
    }

    struct TestStore {
        values: Arc<Mutex<HashMap<String, String>>>,
        deleted: Arc<Mutex<Vec<String>>>,
    }

    impl CredentialStore for TestStore {
        fn available(&self) -> bool {
            true
        }

        fn get(&self, account: &str) -> Option<String> {
            self.values.lock().unwrap().get(account).cloned()
        }

        fn set(&self, account: &str, token: &str) -> bool {
            self.values
                .lock()
                .unwrap()
                .insert(account.to_owned(), token.to_owned());
            true
        }

        fn delete(&self, account: &str) {
            self.values.lock().unwrap().remove(account);
            self.deleted.lock().unwrap().push(account.to_owned());
        }
    }

    #[test]
    fn sign_out_clears_stored_credential_and_persists_signed_out_membership() {
        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(dir.path().to_path_buf());
        if profile.load().is_err() {
            panic!("profile should load");
        }
        let origin = Origin::parse("https://signout.example").unwrap();
        profile
            .save(
                &[SavedMembership {
                    origin: origin.clone(),
                    token: None,
                    joined: true,
                }],
                true,
            )
            .unwrap();
        let account = crate::creds::account(dir.path(), &origin);
        let values = Arc::new(Mutex::new(HashMap::from([(
            account.clone(),
            "stored-token".to_owned(),
        )])));
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let (text_events, _text_updates) = tokio::sync::mpsc::unbounded_channel();
        let (responses, replies) = mpsc::channel();
        let mut state = State {
            profile,
            store: Box::new(TestStore {
                values: Arc::clone(&values),
                deleted: Arc::clone(&deleted),
            }),
            remember_me: true,
            plaintext_credentials: Vec::new(),
            stored_credentials: HashSet::from([origin.clone()]),
            minted_credentials: HashSet::new(),
            noise_suppression: Arc::new(AtomicU8::new(0)),
            agc: Arc::new(AtomicBool::new(true)),
            audio: AudioSettings::default(),
            member_gains: Arc::new(Mutex::new(HashMap::new())),
            api: None,
            memberships: vec![SavedMembership {
                origin: origin.clone(),
                token: Some("stored-token".to_owned()),
                joined: true,
            }],
            network: JoinSet::new(),
            homes: HashMap::new(),
            join: None,
            text: HashMap::new(),
            text_events,
            text_generation: 0,
            voice: None,
            responses,
        };
        state.handle(Command::SignOut(origin.clone()));
        match replies.try_recv().unwrap() {
            Reply::CredentialStorage {
                remember_me,
                plaintext,
            } => {
                assert!(remember_me);
                assert!(plaintext.is_empty());
            }
            _ => panic!("expected credential storage reply"),
        }
        match replies.try_recv().unwrap() {
            Reply::SignedOut {
                origin: replied,
                cleared,
            } => {
                assert!(replied == origin);
                assert!(cleared);
            }
            _ => panic!("expected signed out reply"),
        }
        assert!(!values.lock().unwrap().contains_key(&account));
        assert_eq!(deleted.lock().unwrap().as_slice(), [account]);
        let loaded = match state.profile.load() {
            Ok(loaded) => loaded,
            Err(_) => panic!("profile should load after sign out"),
        };
        assert!(loaded.remember_me);
        assert_eq!(loaded.memberships.len(), 1);
        assert!(loaded.memberships[0].joined);
        assert!(loaded.memberships[0].token.is_none());
        assert!(state.stored_credentials.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn failed_sign_out_rolls_back_token_and_reports_credential_storage() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(dir.path().to_path_buf());
        if profile.load().is_err() {
            panic!("profile should load");
        }
        let origin = Origin::parse("https://signout-fail.example").unwrap();
        profile
            .save(
                &[SavedMembership {
                    origin: origin.clone(),
                    token: Some("plain-token".to_owned()),
                    joined: true,
                }],
                true,
            )
            .unwrap();
        let values = Arc::new(Mutex::new(HashMap::new()));
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let (text_events, _text_updates) = tokio::sync::mpsc::unbounded_channel();
        let (responses, replies) = mpsc::channel();
        let mut state = State {
            profile,
            store: Box::new(TestStore {
                values: Arc::clone(&values),
                deleted: Arc::clone(&deleted),
            }),
            remember_me: true,
            plaintext_credentials: vec![origin.clone()],
            stored_credentials: HashSet::new(),
            minted_credentials: HashSet::new(),
            noise_suppression: Arc::new(AtomicU8::new(0)),
            agc: Arc::new(AtomicBool::new(true)),
            audio: AudioSettings::default(),
            member_gains: Arc::new(Mutex::new(HashMap::new())),
            api: None,
            memberships: vec![SavedMembership {
                origin: origin.clone(),
                token: Some("plain-token".to_owned()),
                joined: true,
            }],
            network: JoinSet::new(),
            homes: HashMap::new(),
            join: None,
            text: HashMap::new(),
            text_events,
            text_generation: 0,
            voice: None,
            responses,
        };
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        state.handle(Command::SignOut(origin.clone()));
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(
            replies.try_recv().unwrap(),
            Reply::CredentialStorage { plaintext, .. } if plaintext.is_empty()
        ));
        assert!(matches!(
            replies.try_recv().unwrap(),
            Reply::CredentialStorage { plaintext, .. }
                if plaintext.as_slice() == [origin.clone()]
        ));
        assert!(matches!(
            replies.try_recv().unwrap(),
            Reply::SignedOut { cleared: false, .. }
        ));
        assert!(state.memberships[0].token.as_deref() == Some("plain-token"));
        assert!(state.plaintext_credentials.as_slice() == [origin.clone()]);
        assert!(values.lock().unwrap().is_empty());
        assert!(deleted.lock().unwrap().is_empty());
        let loaded = match state.profile.load() {
            Ok(loaded) => loaded,
            Err(_) => panic!("profile should load after failed sign out"),
        };
        assert_eq!(loaded.memberships[0].token.as_deref(), Some("plain-token"));
    }

    #[test]
    fn changing_server_address_signs_out_and_moves_local_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(dir.path().to_path_buf());
        if profile.load().is_err() {
            panic!("profile should load");
        }
        let old = Origin::parse("https://old-address.example").unwrap();
        let new = Origin::parse("https://new-address.example").unwrap();
        profile
            .save(
                &[SavedMembership {
                    origin: old.clone(),
                    token: None,
                    joined: true,
                }],
                true,
            )
            .unwrap();
        let old_account = crate::creds::account(dir.path(), &old);
        let new_account = crate::creds::account(dir.path(), &new);
        let values = Arc::new(Mutex::new(HashMap::from([(
            old_account.clone(),
            "stored-token".to_owned(),
        )])));
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let gains = Arc::new(Mutex::new(HashMap::from([(
            audio::gain_key(old.as_str(), "member-1"),
            0.5,
        )])));
        let (text_events, _text_updates) = tokio::sync::mpsc::unbounded_channel();
        let (responses, replies) = mpsc::channel();
        let mut state = State {
            profile,
            store: Box::new(TestStore {
                values: Arc::clone(&values),
                deleted: Arc::clone(&deleted),
            }),
            remember_me: true,
            plaintext_credentials: Vec::new(),
            stored_credentials: HashSet::from([old.clone()]),
            minted_credentials: HashSet::new(),
            noise_suppression: Arc::new(AtomicU8::new(0)),
            agc: Arc::new(AtomicBool::new(true)),
            audio: AudioSettings::default(),
            member_gains: Arc::clone(&gains),
            api: None,
            memberships: vec![SavedMembership {
                origin: old.clone(),
                token: Some("stored-token".to_owned()),
                joined: true,
            }],
            network: JoinSet::new(),
            homes: HashMap::new(),
            join: None,
            text: HashMap::new(),
            text_events,
            text_generation: 0,
            voice: None,
            responses,
        };
        state.handle(Command::ChangeServerAddress {
            origin: old.clone(),
            new_origin: new.clone(),
        });
        assert!(matches!(
            replies.try_recv().unwrap(),
            Reply::CredentialStorage { plaintext, .. } if plaintext.is_empty()
        ));
        match replies.try_recv().unwrap() {
            Reply::ServerAddressChanged { origin, new_origin } => {
                assert!(origin == old);
                assert!(new_origin == new);
            }
            _ => panic!("expected server address changed reply"),
        }
        assert_eq!(state.memberships.len(), 1);
        assert!(state.memberships[0].origin == new);
        assert!(state.memberships[0].token.is_none());
        assert!(!state.stored_credentials.contains(&new));
        assert!(!state.stored_credentials.contains(&old));
        assert!(!values.lock().unwrap().contains_key(&new_account));
        assert!(!values.lock().unwrap().contains_key(&old_account));
        assert_eq!(deleted.lock().unwrap().as_slice(), [old_account]);
        assert_eq!(
            gains
                .lock()
                .unwrap()
                .get(&audio::gain_key(new.as_str(), "member-1")),
            Some(&0.5)
        );
        assert!(
            !gains
                .lock()
                .unwrap()
                .contains_key(&audio::gain_key(old.as_str(), "member-1"))
        );
        let loaded = match state.profile.load() {
            Ok(loaded) => loaded,
            Err(_) => panic!("profile should reload"),
        };
        assert_eq!(loaded.memberships.len(), 1);
        assert!(loaded.memberships[0].origin == new);
        assert!(loaded.memberships[0].token.is_none());
        state.memberships.push(SavedMembership {
            origin: old.clone(),
            token: None,
            joined: true,
        });
        state.change_server_address(new.clone(), old.clone());
        assert!(matches!(
            replies.try_recv().unwrap(),
            Reply::ServerAddressChangeFailed { error, .. }
                if error.contains("already added")
        ));
        assert_eq!(state.memberships.len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn failed_server_address_change_restores_origin_and_token() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(dir.path().to_path_buf());
        if profile.load().is_err() {
            panic!("profile should load");
        }
        let old = Origin::parse("https://old-fail.example").unwrap();
        let new = Origin::parse("https://new-fail.example").unwrap();
        profile
            .save(
                &[SavedMembership {
                    origin: old.clone(),
                    token: Some("plain-token".to_owned()),
                    joined: true,
                }],
                true,
            )
            .unwrap();
        let values = Arc::new(Mutex::new(HashMap::new()));
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let (text_events, _text_updates) = tokio::sync::mpsc::unbounded_channel();
        let (responses, replies) = mpsc::channel();
        let mut state = State {
            profile,
            store: Box::new(TestStore {
                values: Arc::clone(&values),
                deleted: Arc::clone(&deleted),
            }),
            remember_me: true,
            plaintext_credentials: vec![old.clone()],
            stored_credentials: HashSet::new(),
            minted_credentials: HashSet::new(),
            noise_suppression: Arc::new(AtomicU8::new(0)),
            agc: Arc::new(AtomicBool::new(true)),
            audio: AudioSettings::default(),
            member_gains: Arc::new(Mutex::new(HashMap::new())),
            api: None,
            memberships: vec![SavedMembership {
                origin: old.clone(),
                token: Some("plain-token".to_owned()),
                joined: true,
            }],
            network: JoinSet::new(),
            homes: HashMap::new(),
            join: None,
            text: HashMap::new(),
            text_events,
            text_generation: 0,
            voice: None,
            responses,
        };
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500)).unwrap();
        state.change_server_address(old.clone(), new);
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let mut failed = None;
        while let Ok(reply) = replies.try_recv() {
            if let Reply::ServerAddressChangeFailed { error, .. } = reply {
                failed = Some(error);
            }
        }
        assert!(failed.is_some_and(|error| error.contains("Could not save this profile")));
        assert!(state.memberships[0].origin == old);
        assert_eq!(state.memberships[0].token.as_deref(), Some("plain-token"));
        let loaded = match state.profile.load() {
            Ok(loaded) => loaded,
            Err(_) => panic!("profile should load after failed address change"),
        };
        assert!(loaded.memberships[0].origin == old);
        assert_eq!(loaded.memberships[0].token.as_deref(), Some("plain-token"));
    }

    #[test]
    fn finishing_leave_removes_membership_and_credential_and_persists_profile() {
        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(dir.path().to_path_buf());
        if profile.load().is_err() {
            panic!("profile should load");
        }
        let origin = Origin::parse("https://leave.example").unwrap();
        let other = Origin::parse("https://stay.example").unwrap();
        profile
            .save(
                &[
                    SavedMembership {
                        origin: origin.clone(),
                        token: None,
                        joined: true,
                    },
                    SavedMembership {
                        origin: other.clone(),
                        token: Some("other-token".to_owned()),
                        joined: true,
                    },
                ],
                true,
            )
            .unwrap();
        let account = crate::creds::account(dir.path(), &origin);
        let values = Arc::new(Mutex::new(HashMap::from([
            (account.clone(), "stored-token".to_owned()),
            (
                crate::creds::account(dir.path(), &other),
                "other-token".to_owned(),
            ),
        ])));
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let (text_events, _text_updates) = tokio::sync::mpsc::unbounded_channel();
        let (responses, replies) = mpsc::channel();
        let mut state = State {
            profile,
            store: Box::new(TestStore {
                values: Arc::clone(&values),
                deleted: Arc::clone(&deleted),
            }),
            remember_me: true,
            plaintext_credentials: Vec::new(),
            stored_credentials: HashSet::from([origin.clone(), other.clone()]),
            minted_credentials: HashSet::new(),
            noise_suppression: Arc::new(AtomicU8::new(0)),
            agc: Arc::new(AtomicBool::new(true)),
            audio: AudioSettings::default(),
            member_gains: Arc::new(Mutex::new(HashMap::new())),
            api: None,
            memberships: vec![
                SavedMembership {
                    origin: origin.clone(),
                    token: Some("stored-token".to_owned()),
                    joined: true,
                },
                SavedMembership {
                    origin: other.clone(),
                    token: Some("other-token".to_owned()),
                    joined: true,
                },
            ],
            network: JoinSet::new(),
            homes: HashMap::new(),
            join: None,
            text: HashMap::new(),
            text_events,
            text_generation: 0,
            voice: None,
            responses,
        };
        state.finish_leave(origin.clone());
        match replies.try_recv().unwrap() {
            Reply::CredentialStorage { plaintext, .. } => {
                assert!(plaintext.is_empty());
            }
            _ => panic!("expected credential storage reply"),
        }
        match replies.try_recv().unwrap() {
            Reply::Left {
                origin: replied,
                cleared,
            } => {
                assert!(replied == origin);
                assert!(cleared);
            }
            _ => panic!("expected left reply"),
        }
        assert_eq!(state.memberships.len(), 1);
        assert!(state.memberships[0].origin == other);
        assert!(!values.lock().unwrap().contains_key(&account));
        assert_eq!(deleted.lock().unwrap().as_slice(), [account]);
        let loaded = match state.profile.load() {
            Ok(loaded) => loaded,
            Err(_) => panic!("profile should reload"),
        };
        assert_eq!(loaded.memberships.len(), 1);
        assert!(loaded.memberships[0].origin == other);
    }

    #[test]
    fn channel_admin_command_plumbs_without_membership() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(
            Profile::new(dir.path().to_path_buf()),
            AudioSettings::default(),
        )
        .unwrap();
        let origin = Origin::parse("https://channels.example").unwrap();
        worker
            .commands
            .send(Command::Admin(origin.clone(), AdminAction::Channels))
            .unwrap();
        match worker.replies.recv_timeout(Duration::from_secs(2)).unwrap() {
            Reply::AdminChannelFailed {
                origin: replied_origin,
                error,
            } => {
                assert!(replied_origin == origin);
                assert_eq!(error.message(), ApiError::MembershipUnknown.message());
            }
            _ => panic!("expected admin channel failure"),
        }
    }

    #[test]
    fn attachment_limit_admin_command_plumbs_without_membership() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(
            Profile::new(dir.path().to_path_buf()),
            AudioSettings::default(),
        )
        .unwrap();
        let origin = Origin::parse("https://limits.example").unwrap();
        worker
            .commands
            .send(Command::Admin(
                origin.clone(),
                AdminAction::AttachmentLimits,
            ))
            .unwrap();
        match worker.replies.recv_timeout(Duration::from_secs(2)).unwrap() {
            Reply::AttachmentLimitsFailed {
                origin: replied_origin,
                error,
            } => {
                assert!(replied_origin == origin);
                assert_eq!(error, ApiError::MembershipUnknown);
            }
            _ => panic!("expected admin attachment limit failure"),
        }
    }

    #[test]
    fn invite_admin_command_plumbs_without_membership() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(
            Profile::new(dir.path().to_path_buf()),
            AudioSettings::default(),
        )
        .unwrap();
        let origin = Origin::parse("https://invites.example").unwrap();
        worker
            .commands
            .send(Command::Admin(
                origin.clone(),
                AdminAction::CreateInvite {
                    expires_in_hours: 24,
                },
            ))
            .unwrap();
        match worker.replies.recv_timeout(Duration::from_secs(2)).unwrap() {
            Reply::AdminInviteFailed {
                origin: replied_origin,
                error,
            } => {
                assert!(replied_origin == origin);
                assert_eq!(error, ApiError::MembershipUnknown);
            }
            _ => panic!("expected admin invite failure"),
        }
    }

    #[test]
    fn download_command_plumbs_missing_membership_reply() {
        let dir = tempfile::tempdir().unwrap();
        let worker = Worker::start(
            Profile::new(dir.path().to_path_buf()),
            AudioSettings::default(),
        )
        .unwrap();
        let origin = Origin::parse("https://download.example").unwrap();
        worker
            .commands
            .send(Command::DownloadAttachment {
                origin: origin.clone(),
                attachment_id: "attachment-1".into(),
                url: "/v1/attachments/attachment-1".into(),
            })
            .unwrap();
        match worker.replies.recv_timeout(Duration::from_secs(2)).unwrap() {
            Reply::AttachmentDownloaded {
                origin: replied_origin,
                attachment_id,
                result,
            } => {
                assert!(replied_origin == origin);
                assert_eq!(attachment_id, "attachment-1");
                assert!(matches!(
                    result,
                    Err(AttachmentError::Api(ApiError::MembershipUnknown))
                ));
            }
            _ => panic!("expected attachment download reply"),
        }
    }

    fn minted_credential_state(
        dir: &std::path::Path,
    ) -> (
        State,
        Origin,
        Arc<Mutex<HashMap<String, String>>>,
        Arc<Mutex<Vec<String>>>,
        mpsc::Receiver<Reply>,
    ) {
        let mut profile = Profile::new(dir.to_path_buf());
        if profile.load().is_err() {
            panic!("profile should load");
        }
        let origin = Origin::parse("https://minted.example").unwrap();
        profile
            .save(
                &[SavedMembership {
                    origin: origin.clone(),
                    token: None,
                    joined: false,
                }],
                true,
            )
            .unwrap();
        let account = crate::creds::account(dir, &origin);
        let values = Arc::new(Mutex::new(HashMap::from([(
            account,
            "minted-token".to_owned(),
        )])));
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let (text_events, _text_updates) = tokio::sync::mpsc::unbounded_channel();
        let (responses, replies) = mpsc::channel();
        let state = State {
            profile,
            store: Box::new(TestStore {
                values: Arc::clone(&values),
                deleted: Arc::clone(&deleted),
            }),
            remember_me: true,
            plaintext_credentials: Vec::new(),
            stored_credentials: HashSet::from([origin.clone()]),
            minted_credentials: HashSet::from([origin.clone()]),
            noise_suppression: Arc::new(AtomicU8::new(0)),
            agc: Arc::new(AtomicBool::new(true)),
            audio: AudioSettings::default(),
            member_gains: Arc::new(Mutex::new(HashMap::new())),
            api: None,
            memberships: vec![SavedMembership {
                origin: origin.clone(),
                token: Some("minted-token".to_owned()),
                joined: false,
            }],
            network: JoinSet::new(),
            homes: HashMap::new(),
            join: None,
            text: HashMap::new(),
            text_events,
            text_generation: 0,
            voice: None,
            responses,
        };
        (state, origin, values, deleted, replies)
    }

    #[test]
    fn restore_credential_puts_stored_token_back_into_joined_membership() {
        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(dir.path().to_path_buf());
        if profile.load().is_err() {
            panic!("profile should load");
        }
        let origin = Origin::parse("https://unlock.example").unwrap();
        profile
            .save(
                &[SavedMembership {
                    origin: origin.clone(),
                    token: None,
                    joined: true,
                }],
                true,
            )
            .unwrap();
        let account = crate::creds::account(dir.path(), &origin);
        let values = Arc::new(Mutex::new(HashMap::from([(
            account,
            "stored-token".to_owned(),
        )])));
        let deleted = Arc::new(Mutex::new(Vec::new()));
        let (text_events, _text_updates) = tokio::sync::mpsc::unbounded_channel();
        let (responses, replies) = mpsc::channel();
        let mut state = State {
            profile,
            store: Box::new(TestStore {
                values: Arc::clone(&values),
                deleted: Arc::clone(&deleted),
            }),
            remember_me: true,
            plaintext_credentials: Vec::new(),
            stored_credentials: HashSet::new(),
            minted_credentials: HashSet::new(),
            noise_suppression: Arc::new(AtomicU8::new(0)),
            agc: Arc::new(AtomicBool::new(true)),
            audio: AudioSettings::default(),
            member_gains: Arc::new(Mutex::new(HashMap::new())),
            api: None,
            memberships: vec![SavedMembership {
                origin: origin.clone(),
                token: None,
                joined: true,
            }],
            network: JoinSet::new(),
            homes: HashMap::new(),
            join: None,
            text: HashMap::new(),
            text_events,
            text_generation: 0,
            voice: None,
            responses,
        };
        assert!(state.restore_credential(&origin));
        assert_eq!(
            state
                .membership(&origin)
                .and_then(|saved| saved.token.as_deref()),
            Some("stored-token")
        );
        assert!(state.stored_credentials.contains(&origin));
        assert!(matches!(
            replies.try_recv(),
            Ok(Reply::CredentialStorage { .. })
        ));
        let loaded = match state.profile.load() {
            Ok(loaded) => loaded,
            Err(_) => panic!("profile should reload"),
        };
        assert_eq!(loaded.memberships[0].token, None);
        assert!(deleted.lock().unwrap().is_empty());

        state.remember_me = false;
        state.memberships[0].token = None;
        assert!(!state.restore_credential(&origin));
        assert!(
            state
                .membership(&origin)
                .is_some_and(|saved| saved.token.is_none())
        );
        assert!(replies.try_recv().is_err());
    }

    #[test]
    fn ambiguous_auth_failures_keep_minted_credential_for_recovery() {
        let dir = tempfile::tempdir().unwrap();
        let (mut state, origin, values, deleted, replies) = minted_credential_state(dir.path());
        let account = crate::creds::account(dir.path(), &origin);
        state.join_result(
            origin.clone(),
            JoinRequest {
                invite: "invite".into(),
                username: "user".into(),
                password: "password".into(),
                display_name: "User".into(),
            },
            Err(ApiError::TimedOut),
        );
        assert!(matches!(replies.try_recv(), Ok(Reply::JoinFailed { .. })));
        state.signin_result(
            origin.clone(),
            "user".into(),
            "password".into(),
            Err(ApiError::ConnectionFailed),
        );
        assert!(matches!(replies.try_recv(), Ok(Reply::SignInFailed { .. })));
        state.reset_result(
            origin.clone(),
            "user".into(),
            "reset-token".into(),
            "password".into(),
            Err(ApiError::UnexpectedResponse),
        );
        assert!(matches!(
            replies.try_recv(),
            Ok(Reply::ResetPasswordFailed { .. })
        ));
        assert!(state.minted_credentials.contains(&origin));
        assert_eq!(
            state
                .membership(&origin)
                .and_then(|saved| saved.token.as_deref()),
            Some("minted-token")
        );
        assert!(state.stored_credentials.contains(&origin));
        assert_eq!(
            values.lock().unwrap().get(&account).map(String::as_str),
            Some("minted-token")
        );
        assert!(deleted.lock().unwrap().is_empty());
        let loaded = match state.profile.load() {
            Ok(loaded) => loaded,
            Err(_) => panic!("profile should reload"),
        };
        assert_eq!(loaded.memberships[0].token, None);
    }

    #[test]
    fn definitive_signin_rejection_clears_minted_credential_and_keyring() {
        let dir = tempfile::tempdir().unwrap();
        let (mut state, origin, values, deleted, replies) = minted_credential_state(dir.path());
        let account = crate::creds::account(dir.path(), &origin);
        state.signin_result(
            origin.clone(),
            "user".into(),
            "password".into(),
            Err(ApiError::InvalidUsername),
        );
        let mut saw_credential_storage = false;
        let mut saw_signin_failed = false;
        while let Ok(reply) = replies.try_recv() {
            match reply {
                Reply::CredentialStorage { plaintext, .. } => {
                    assert!(plaintext.is_empty());
                    saw_credential_storage = true;
                }
                Reply::SignInFailed { .. } => saw_signin_failed = true,
                _ => panic!("unexpected reply"),
            }
        }
        assert!(saw_credential_storage);
        assert!(saw_signin_failed);
        assert!(!state.minted_credentials.contains(&origin));
        assert!(
            state
                .membership(&origin)
                .and_then(|saved| saved.token.as_ref())
                .is_none()
        );
        assert!(!state.stored_credentials.contains(&origin));
        assert!(!values.lock().unwrap().contains_key(&account));
        assert_eq!(deleted.lock().unwrap().as_slice(), [account]);
        let loaded = match state.profile.load() {
            Ok(loaded) => loaded,
            Err(_) => panic!("profile should reload"),
        };
        assert_eq!(loaded.memberships[0].token, None);
        assert!(!ApiError::TimedOut.is_definitive_rejection());
        assert!(ApiError::InvalidUsername.is_definitive_rejection());
        assert!(
            ApiError::Compatibility {
                message: "update".into(),
                action: voice_protocol::CompatibilityAction::UpdateClient,
            }
            .is_definitive_rejection()
        );
    }

    #[test]
    fn token_ambiguous_errors_recover_only_when_home_confirms_rejection() {
        assert_eq!(
            settle_probe(
                ApiError::InvalidPasswordReset,
                Err(ApiError::MembershipUnknown)
            )
            .err(),
            Some(ApiError::InvalidPasswordReset)
        );
        assert_eq!(
            settle_probe(ApiError::MembershipUnknown, Err(ApiError::TimedOut)).err(),
            Some(ApiError::UnexpectedResponse)
        );
    }

    #[test]
    fn pending_unjoined_membership_clears_on_definitive_rejection() {
        let dir = tempfile::tempdir().unwrap();
        let (mut state, origin, values, deleted, _replies) = minted_credential_state(dir.path());
        let account = crate::creds::account(dir.path(), &origin);
        state.minted_credentials.clear();
        state.signin_result(
            origin.clone(),
            "user".into(),
            "password".into(),
            Err(ApiError::InvalidPassword),
        );
        assert!(
            state
                .membership(&origin)
                .and_then(|saved| saved.token.as_ref())
                .is_none()
        );
        assert!(!state.stored_credentials.contains(&origin));
        assert!(!values.lock().unwrap().contains_key(&account));
        assert_eq!(deleted.lock().unwrap().as_slice(), [account]);
    }

    #[test]
    fn thumbnail_cache_round_trip_is_atomic() {
        let dir = tempfile::tempdir().unwrap();
        let cache_dir = dir.path().join("thumbnails");
        let cache_path = cache_dir.join("0123abcd.png");
        assert!(std::fs::read(&cache_path).is_err());
        store_thumbnail(&cache_dir, &cache_path, b"png-bytes").unwrap();
        assert_eq!(std::fs::read(&cache_path).unwrap(), b"png-bytes");
        store_thumbnail(&cache_dir, &cache_path, b"new-bytes").unwrap();
        assert_eq!(std::fs::read(&cache_path).unwrap(), b"new-bytes");
    }
}
