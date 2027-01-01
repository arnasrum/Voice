use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::Notify;
use uuid::Uuid;
use voice_protocol::{ScreenCapabilities, ScreenShare};

use super::{Participation, VoiceRequest, media::ScreenMedia, room::Share};

pub(super) type ScreenState = (Option<ScreenShare>, Option<String>);

pub(super) struct ScreenSession {
    media: Arc<ScreenMedia>,
    capabilities: OnceLock<ScreenCapabilities>,
    watched: Mutex<Option<Arc<Share>>>,
    pub(super) changed: Notify,
}

impl ScreenSession {
    pub(super) fn new(media: Arc<ScreenMedia>) -> Self {
        Self {
            media,
            capabilities: OnceLock::new(),
            watched: Mutex::new(None),
            changed: Notify::new(),
        }
    }

    pub(super) async fn negotiate(&self) -> ScreenCapabilities {
        let capabilities = self.media.capabilities().await;
        *self.capabilities.get_or_init(|| capabilities)
    }

    pub(super) fn handle(
        &self,
        participation: &Participation<'_>,
        request: VoiceRequest,
    ) -> Result<(), &'static str> {
        let caps = self
            .capabilities
            .get()
            .ok_or("Screen sharing has not been negotiated yet.")?;
        match request {
            VoiceRequest::StartScreenShare if caps.publish => participation.start_share(),
            VoiceRequest::StopScreenShare { share_id } if caps.publish => {
                parse_id(&share_id).and_then(|id| participation.stop_share(id))
            }
            VoiceRequest::WatchScreenShare { share_id } if caps.watch => parse_id(&share_id)
                .and_then(|id| participation.watch_share(id))
                .map(|share| {
                    let mut watched = self.watched.lock().unwrap();
                    if watched.as_ref().is_none_or(|old| old.id != share.id) {
                        self.media.watch(Some(Arc::clone(&share)));
                        *watched = Some(share);
                        self.changed.notify_one();
                    }
                }),
            VoiceRequest::UnwatchScreenShare { share_id } if caps.watch => parse_id(&share_id)
                .and_then(|id| {
                    let mut watched = self.watched.lock().unwrap();
                    if watched.as_ref().is_none_or(|share| share.id != id) {
                        return Err("You are not watching that screen share.");
                    }
                    self.media.watch(None);
                    *watched = None;
                    self.changed.notify_one();
                    Ok(())
                }),
            _ => Err("This voice session did not negotiate that screen sharing capability."),
        }
    }

    pub(super) fn state(&self, participation: &Participation<'_>) -> ScreenState {
        let share = participation.screen_share();
        let mut watched = self.watched.lock().unwrap();
        if watched
            .as_ref()
            .is_some_and(|watch| watch.stopped.is_cancelled())
        {
            self.media.watch(None);
            *watched = None;
        }
        let watching = watched.as_ref().map(|watch| watch.id.to_string());
        (share, watching)
    }
}

fn parse_id(value: &str) -> Result<Uuid, &'static str> {
    Uuid::parse_str(value).map_err(|_| "That screen share ID is invalid.")
}
