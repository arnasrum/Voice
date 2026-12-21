use std::{
    io,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use eframe::egui::Context;
use voice_protocol::{Home, JoinRequest};

use crate::{
    api::{Api, ApiError, Origin},
    profile::{Profile, ProfileError, SavedMembership},
};

pub enum Command {
    OpenProfile,
    Join(Origin, JoinRequest),
    FetchHome,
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
    pub commands: Sender<Command>,
    pub replies: Receiver<Reply>,
}

impl Worker {
    pub fn start(profile: Profile, ctx: Context) -> io::Result<Self> {
        let (commands, requests) = mpsc::channel();
        let (responses, replies) = mpsc::channel();
        thread::Builder::new()
            .name("voice-membership".into())
            .spawn(move || {
                let mut state = State {
                    profile,
                    api: None,
                    membership: None,
                };
                for request in requests {
                    if responses.send(state.handle(request)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
            })?;
        Ok(Self { commands, replies })
    }
}

struct State {
    profile: Profile,
    api: Option<Api>,
    membership: Option<SavedMembership>,
}

impl State {
    fn handle(&mut self, command: Command) -> Reply {
        match command {
            Command::OpenProfile => match self.profile.load() {
                Ok(Some(membership)) => {
                    self.membership = Some(membership);
                    self.fetch_home()
                }
                Ok(None) => Reply::NewProfile,
                Err(error) => Reply::ProfileReadFailed(error),
            },
            Command::Join(origin, request) => match self.admit(origin, &request) {
                Ok(home) => Reply::Joined(home),
                Err(error) => Reply::JoinFailed { request, error },
            },
            Command::FetchHome => self.fetch_home(),
        }
    }

    fn admit(&mut self, origin: Origin, request: &JoinRequest) -> Result<Home, JoinFailure> {
        let api = api(&mut self.api)?;
        if let Some(saved) = self
            .membership
            .as_ref()
            .filter(|saved| saved.origin == origin)
        {
            match api.home(&saved.origin, &saved.token) {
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
        Ok(api.join(&saved.origin, &saved.token, request)?)
    }

    fn fetch_home(&mut self) -> Reply {
        let membership = self
            .membership
            .as_ref()
            .expect("fetch requires an active membership");
        match api(&mut self.api).and_then(|api| api.home(&membership.origin, &membership.token)) {
            Err(ApiError::MembershipUnknown) => {
                Reply::NotJoined(membership.origin.as_str().to_owned())
            }
            Err(ApiError::MembershipLost) => {
                let membership = self
                    .membership
                    .take()
                    .expect("fetch requires an active membership");
                let cleared = self.profile.clear().is_ok();
                Reply::MembershipLost {
                    origin: membership.origin,
                    cleared,
                }
            }
            result => Reply::HomeLoaded(result),
        }
    }
}

fn api(client: &mut Option<Api>) -> Result<&Api, ApiError> {
    if client.is_none() {
        *client = Some(Api::new()?);
    }
    Ok(client.as_ref().expect("client initialized"))
}
