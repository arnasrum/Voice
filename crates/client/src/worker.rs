use std::{
    collections::HashMap,
    future::pending,
    io,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use eframe::egui::Context;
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
    AdminGrantRequest, AdminResetTokenRequest, Home, JoinRequest, Membership, ResetPasswordRequest,
    SignInRequest, UpgradeRequest,
};

use crate::{
    api::{Api, ApiError, Origin},
    audio::AudioSettings,
    profile::{Profile, ProfileError, SavedMembership},
    text, voice,
};

pub enum AdminAction {
    Members,
    ResetToken(String),
    SetAdmin(String, bool),
    Remove(String),
}

pub enum AdminData {
    Members(Vec<Membership>),
    ResetToken(String),
    Changed(String, bool),
    Removed(String),
}

pub enum Command {
    OpenProfile,
    Join(Origin, JoinRequest),
    SignIn(Origin, SignInRequest),
    ResetPassword(Origin, ResetPasswordRequest),
    Admin(Origin, AdminAction),
    UpgradeAccount(Origin, UpgradeRequest),
    FetchHome(Origin),
    SetAudioDevices(AudioSettings),
    Text(Origin, u64, text::Command),
    Voice(Origin, u64, voice::Command),
}

pub enum Reply {
    ProfileOpened(Vec<Origin>),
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
    AudioSettingsSaveFailed,
}

pub enum ResetPasswordFailure {
    InvalidToken,
    Api(ApiError),
    Generate,
    Save,
}

impl ResetPasswordFailure {
    pub fn message(&self) -> &'static str {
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
    pub fn message(&self) -> &'static str {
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
    pub fn message(&self) -> &'static str {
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
    pub fn start(profile: Profile, audio: AudioSettings, ctx: Context) -> io::Result<Self> {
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
                    let mut state = State {
                        profile,
                        noise_suppression: Arc::new(AtomicBool::new(audio.noise_suppression)),
                        audio,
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
                        ctx,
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
                                    NetworkReply::PasswordReset { origin, username, reset_token, password, result } => {
                                        state.join = None;
                                        state.reset_result(origin, username, reset_token, password, result);
                                    }
                                    NetworkReply::Admin { origin, members_request, result } => {
                                        state.admin_result(origin, members_request, result);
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
        result: Result<AdminData, ApiError>,
    },
}

#[derive(Clone, Copy)]
enum MembershipFailure {
    Unknown,
    Lost,
}

struct State {
    profile: Profile,
    audio: AudioSettings,
    noise_suppression: Arc<AtomicBool>,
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
    ctx: Context,
}

impl State {
    fn handle(&mut self, command: Command) {
        match command {
            Command::OpenProfile => self.open_profile(),
            Command::Join(origin, request) => self.join(origin, request),
            Command::SignIn(origin, request) => self.signin(origin, request),
            Command::ResetPassword(origin, request) => self.reset_password(origin, request),
            Command::Admin(origin, action) => self.admin(origin, action),
            Command::UpgradeAccount(origin, request) => self.upgrade_account(origin, request),
            Command::FetchHome(origin) => self.fetch_home(origin),
            Command::SetAudioDevices(settings) => {
                self.noise_suppression
                    .store(settings.noise_suppression, Ordering::Relaxed);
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
        }
    }

    fn reply(&self, reply: Reply) {
        if self.responses.send(reply).is_ok() {
            self.ctx.request_repaint();
        }
    }

    fn open_profile(&mut self) {
        match self.profile.load() {
            Ok(memberships) => self.memberships = memberships,
            Err(error) => return self.reply(Reply::ProfileReadFailed(error)),
        }
        let origins = self
            .memberships
            .iter()
            .filter(|saved| saved.joined)
            .map(|saved| saved.origin.clone())
            .collect();
        self.reply(Reply::ProfileOpened(origins));
        for index in 0..self.memberships.len() {
            self.fetch_home(self.memberships[index].origin.clone());
        }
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
                Ok(api) => api.home(&saved.origin, &saved.token).await,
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
        if self.membership(&origin).is_some() {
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
            return Ok((api, saved.clone()));
        }
        let mut token = [0; 32];
        getrandom::fill(&mut token).map_err(|_| JoinFailure::Generate)?;
        let saved = SavedMembership {
            origin: origin.clone(),
            token: URL_SAFE_NO_PAD.encode(token),
            joined: false,
        };
        // Keep the credential even if this request is rejected or its response is lost.
        self.memberships.push(saved.clone());
        if self.profile.save(&self.memberships).is_err() {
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
        self.network.spawn(async move {
            let result = api.signup(&saved.origin, &saved.token, &request).await;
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
            Err(error) => {
                if let Some(request) = invite {
                    self.reply(Reply::JoinFailed {
                        request,
                        error: error.into(),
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
        self.network.spawn(async move {
            let result = api.signin(&saved.origin, &saved.token, &request).await;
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
        self.network.spawn(async move {
            let result = api
                .upgrade_account(&saved.origin, &saved.token, &request)
                .await;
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

    fn admin(&mut self, origin: Origin, action: AdminAction) {
        let members_request = matches!(action, AdminAction::Members);
        let Some(saved) = self.membership(&origin).cloned() else {
            return self.reply(Reply::AdminFailed {
                origin,
                error: ApiError::MembershipUnknown,
            });
        };
        let api = match self.api() {
            Ok(api) => api,
            Err(error) => return self.reply(Reply::AdminFailed { origin, error }),
        };
        self.network.spawn(async move {
            let result = match &action {
                AdminAction::Members => api
                    .admin_members(&saved.origin, &saved.token)
                    .await
                    .map(AdminData::Members),
                AdminAction::ResetToken(membership_id) => api
                    .admin_reset_token(
                        &saved.origin,
                        &saved.token,
                        &AdminResetTokenRequest {
                            membership_id: membership_id.clone(),
                        },
                    )
                    .await
                    .map(|response| AdminData::ResetToken(response.token)),
                AdminAction::SetAdmin(membership_id, is_admin) => api
                    .admin_set(
                        &saved.origin,
                        &saved.token,
                        membership_id,
                        &AdminGrantRequest {
                            is_admin: *is_admin,
                        },
                    )
                    .await
                    .map(|_| AdminData::Changed(membership_id.clone(), *is_admin)),
                AdminAction::Remove(membership_id) => api
                    .admin_remove(&saved.origin, &saved.token, membership_id)
                    .await
                    .map(|_| AdminData::Removed(membership_id.clone())),
            };
            NetworkReply::Admin {
                origin: saved.origin,
                members_request,
                result,
            }
        });
    }

    fn admin_result(
        &mut self,
        origin: Origin,
        members_request: bool,
        result: Result<AdminData, ApiError>,
    ) {
        match result {
            Ok(data) => self.reply(Reply::AdminUpdated { origin, data }),
            Err(error) => {
                self.reply(Reply::AdminFailed {
                    origin: origin.clone(),
                    error,
                });
                if !members_request {
                    self.admin(origin, AdminAction::Members);
                }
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
        self.network.spawn(async move {
            let result = api
                .reset_password(&saved.origin, &saved.token, &request)
                .await;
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
            Err(error) => self.reply(Reply::ResetPasswordFailed {
                username,
                reset_token,
                password,
                error: error.into(),
            }),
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
            Err(error) => self.reply(Reply::SignInFailed {
                username,
                password,
                error: error.into(),
            }),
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
            Err(error) => self.reply(Reply::JoinFailed {
                request,
                error: error.into(),
            }),
        }
    }

    fn admitted(&mut self, origin: &Origin, home: Home) -> ReadyServer {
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
            let session = text::Session::start(
                Arc::clone(&origin),
                &saved.token,
                self.text_generation,
                self.text_events.clone(),
            );
            self.text.insert(origin, session);
            self.text_generation
        };
        if newly_joined {
            // If promotion cannot be written, the durable pending credential still
            // recovers this admission on the next startup.
            let _ = self.profile.save(&self.memberships);
        }
        ReadyServer { home, generation }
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
                    let _ = self.profile.save(&self.memberships);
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
                let cleared = self.profile.save(&self.memberships).is_ok();
                self.reply(Reply::MembershipLost {
                    origin: saved.origin,
                    cleared,
                });
            }
        }
    }

    fn voice_command(&mut self, origin: Origin, generation: u64, command: voice::Command) {
        match command {
            voice::Command::Join { id, channel_id } => {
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
                    previous,
                    self.audio.clone(),
                    self.noise_suppression.clone(),
                );
                self.voice = Some(ActiveVoice { origin, session });
            }
            voice::Command::SetMuted { id, muted } => {
                if let Some(voice) = self
                    .voice
                    .as_ref()
                    .filter(|voice| voice.origin == origin && voice.session.id == id)
                {
                    voice.session.set_muted(muted);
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
            voice::Update::Connected => {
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
