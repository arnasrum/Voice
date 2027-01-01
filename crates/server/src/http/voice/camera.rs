use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::Notify;
use uuid::Uuid;
use voice_protocol::{CameraCapabilities, CameraInfo, VoiceRequest};

use super::{Participation, media::ScreenMedia, room::CameraShare};

pub(super) type CameraState = (Vec<CameraInfo>, Option<String>);

pub(super) struct CameraSession {
    media: Arc<ScreenMedia>,
    capabilities: OnceLock<CameraCapabilities>,
    watched: Mutex<Option<Arc<CameraShare>>>,
    pub(super) changed: Notify,
}

impl CameraSession {
    pub(super) fn new(media: Arc<ScreenMedia>) -> Self {
        Self {
            media,
            capabilities: OnceLock::new(),
            watched: Mutex::new(None),
            changed: Notify::new(),
        }
    }

    pub(super) async fn negotiate(&self) -> CameraCapabilities {
        let capabilities = self.media.camera_capabilities().await;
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
            .ok_or("Camera video has not been negotiated yet.")?;
        match request {
            VoiceRequest::StartCamera if caps.publish => participation.start_camera(),
            VoiceRequest::StopCamera { camera_id } if caps.publish => {
                parse_id(&camera_id).and_then(|id| participation.stop_camera(id))
            }
            VoiceRequest::WatchCamera { camera_id } if caps.watch => parse_id(&camera_id)
                .and_then(|id| participation.watch_camera(id))
                .map(|camera| {
                    let mut watched = self.watched.lock().unwrap();
                    if watched.as_ref().is_none_or(|old| old.id != camera.id) {
                        self.media.watch_camera(Some(Arc::clone(&camera)));
                        *watched = Some(camera);
                        self.changed.notify_one();
                    }
                }),
            VoiceRequest::UnwatchCamera { camera_id } if caps.watch => parse_id(&camera_id)
                .and_then(|id| {
                    let mut watched = self.watched.lock().unwrap();
                    if watched.as_ref().is_none_or(|camera| camera.id != id) {
                        return Err("You are not watching that camera.");
                    }
                    self.media.watch_camera(None);
                    *watched = None;
                    self.changed.notify_one();
                    Ok(())
                }),
            _ => Err("This voice session did not negotiate that camera capability."),
        }
    }

    pub(super) fn state(&self, participation: &Participation<'_>) -> CameraState {
        let cameras = participation.camera_list();
        let mut watched = self.watched.lock().unwrap();
        if watched
            .as_ref()
            .is_some_and(|camera| camera.stopped.is_cancelled())
        {
            self.media.watch_camera(None);
            *watched = None;
        }
        let watching = watched.as_ref().map(|camera| camera.id.to_string());
        (cameras, watching)
    }
}

fn parse_id(value: &str) -> Result<Uuid, &'static str> {
    Uuid::parse_str(value).map_err(|_| "That camera ID is invalid.")
}
