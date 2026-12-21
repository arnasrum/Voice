use std::{
    future::pending,
    io,
    sync::mpsc::{self, Receiver},
    thread,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use eframe::egui::Context;
use tokio::{
    runtime,
    sync::mpsc::{UnboundedSender, unbounded_channel},
};
use uuid::Uuid;
use voice_protocol::{Home, JoinRequest};

use crate::{
    api::{Api, ApiError, Origin},
    profile::{Profile, ProfileError, SavedMembership},
    text::{self, Session},
    voice,
};

pub enum Command {
    OpenProfile,
    Join(Origin, JoinRequest),
    FetchHome,
    Text(text::Command),
    Voice(voice::Command),
}

pub enum Reply {
    NewProfile,
    ProfileReadFailed(ProfileError),
    Joined(Home),
    JoinFailed {
        request: JoinRequest,
        error: JoinFailure,
    },
    HomeLoaded(Result<Home, ApiError>),
    Text(text::Update),
    Voice {
        id: Uuid,
        update: voice::Update,
    },
    NotJoined(String),
    MembershipLost {
        origin: Origin,
        cleared: bool,
    },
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
    pub fn start(profile: Profile, ctx: Context) -> io::Result<Self> {
        let runtime = runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (commands, mut requests) = unbounded_channel();
        let (responses, replies) = mpsc::channel();
        thread::Builder::new()
            .name("voice-membership".into())
            .spawn(move || {
                runtime.block_on(async move {
                    let mut state = State {
                        profile,
                        api: None,
                        membership: None,
                        text: None,
                        voice: None,
                    };
                    loop {
                        let reply = tokio::select! {
                            request = requests.recv() => {
                                let Some(request) = request else { break };
                                state.handle(request).await
                            }
                            Some(update) = text_update(&mut state.text) => Some(match update {
                                text::Update::MembershipUnknown => state.not_joined(),
                                text::Update::MembershipLost => state.membership_lost(),
                                update => Reply::Text(update),
                            }),
                            Some(update) = voice_update(&mut state.voice) => state.voice_reply(update),
                        };
                        if let Some(reply) = reply {
                            if responses.send(reply).is_err() {
                                break;
                            }
                            ctx.request_repaint();
                        }
                    }
                })
            })?;
        Ok(Self { commands, replies })
    }
}

async fn text_update(session: &mut Option<Session>) -> Option<text::Update> {
    match session {
        Some(session) => session.receive().await,
        None => pending().await,
    }
}

async fn voice_update(session: &mut Option<voice::Session>) -> Option<voice::Update> {
    match session {
        Some(session) => session.receive().await,
        None => pending().await,
    }
}

struct State {
    profile: Profile,
    api: Option<Api>,
    membership: Option<SavedMembership>,
    text: Option<Session>,
    voice: Option<voice::Session>,
}

impl State {
    async fn handle(&mut self, command: Command) -> Option<Reply> {
        Some(match command {
            Command::OpenProfile => match self.profile.load() {
                Ok(Some(membership)) => {
                    self.membership = Some(membership);
                    self.fetch_home().await
                }
                Ok(None) => Reply::NewProfile,
                Err(error) => Reply::ProfileReadFailed(error),
            },
            Command::Join(origin, request) => match self.admit(origin, &request).await {
                Ok(home) => {
                    self.start_text();
                    Reply::Joined(home)
                }
                Err(error) => Reply::JoinFailed { request, error },
            },
            Command::FetchHome => self.fetch_home().await,
            Command::Text(request) => {
                if let Some(session) = &self.text {
                    session.send(request);
                }
                return None;
            }
            Command::Voice(command) => {
                match command {
                    voice::Command::Join { id, channel_id } => {
                        if let Some(membership) = &self.membership {
                            self.voice = Some(voice::Session::start(
                                membership,
                                id,
                                channel_id,
                                self.voice.take(),
                            ));
                        }
                    }
                    voice::Command::SetMuted { id, muted } => {
                        if let Some(session) = self.voice.as_ref().filter(|s| s.id == id) {
                            session.set_muted(muted);
                        }
                    }
                    voice::Command::Leave { id } => {
                        if let Some(session) = self.voice.as_mut().filter(|s| s.id == id) {
                            session.stop();
                        }
                    }
                }
                return None;
            }
        })
    }

    fn voice_reply(&mut self, update: voice::Update) -> Option<Reply> {
        let session = self.voice.as_ref().expect("voice session sent an update");
        let id = session.id;
        let stopping = session.is_stopping();
        if matches!(update, voice::Update::Ended(_)) {
            self.voice = None;
        }
        if stopping {
            return None;
        }
        Some(match update {
            voice::Update::Ended(voice::End::MembershipUnknown) => self.not_joined(),
            voice::Update::Ended(voice::End::MembershipLost) => self.membership_lost(),
            update => Reply::Voice { id, update },
        })
    }

    fn stop_voice(&mut self) {
        if let Some(session) = &mut self.voice {
            session.stop();
        }
    }

    async fn admit(&mut self, origin: Origin, request: &JoinRequest) -> Result<Home, JoinFailure> {
        let api = api(&mut self.api)?;
        if let Some(saved) = self
            .membership
            .as_ref()
            .filter(|saved| saved.origin == origin)
        {
            match api.home(&saved.origin, &saved.token).await {
                // A previous join may have committed even if its response never arrived.
                Ok(home) => return Ok(home),
                Err(ApiError::MembershipUnknown) => {}
                Err(ApiError::MembershipLost) => self.membership = None,
                Err(error) => return Err(error.into()),
            }
        }

        if self
            .membership
            .as_ref()
            .is_none_or(|saved| saved.origin != origin)
        {
            let mut token = [0; 32];
            getrandom::fill(&mut token).map_err(|_| JoinFailure::Generate)?;
            let saved = SavedMembership {
                origin,
                token: URL_SAFE_NO_PAD.encode(token),
            };
            // The credential must survive a lost response or an exit mid-request.
            self.profile.save(&saved).map_err(|_| JoinFailure::Save)?;
            self.membership = Some(saved);
        }

        let saved = self.membership.as_ref().expect("join credential saved");
        Ok(api.join(&saved.origin, &saved.token, request).await?)
    }

    async fn fetch_home(&mut self) -> Reply {
        let membership = self
            .membership
            .as_ref()
            .expect("fetch requires a saved membership");
        let result = match api(&mut self.api) {
            Ok(api) => api.home(&membership.origin, &membership.token).await,
            Err(error) => Err(error),
        };
        match result {
            Err(ApiError::MembershipUnknown) => self.not_joined(),
            Err(ApiError::MembershipLost) => self.membership_lost(),
            Ok(home) => {
                self.start_text();
                Reply::HomeLoaded(Ok(home))
            }
            Err(error) => Reply::HomeLoaded(Err(error)),
        }
    }

    fn start_text(&mut self) {
        if self.text.is_none() {
            let saved = self.membership.as_ref().expect("admission was saved");
            self.text = Some(Session::start(saved));
        }
    }

    fn not_joined(&mut self) -> Reply {
        self.text = None;
        self.stop_voice();
        let saved = self.membership.as_ref().expect("membership was saved");
        Reply::NotJoined(saved.origin.as_str().to_owned())
    }

    fn membership_lost(&mut self) -> Reply {
        self.text = None;
        self.stop_voice();
        let saved = self.membership.take().expect("membership was saved");
        Reply::MembershipLost {
            origin: saved.origin,
            cleared: self.profile.clear().is_ok(),
        }
    }
}

fn api(client: &mut Option<Api>) -> Result<&Api, ApiError> {
    if client.is_none() {
        *client = Some(Api::new()?);
    }
    Ok(client.as_ref().expect("client initialized"))
}
