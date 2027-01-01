mod media;
mod publish;

use std::sync::Arc;

use gpui::RenderImage;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;
use voice_protocol::{CAMERA_RTP_EXTENSION, CameraCapabilities, CameraInfo, VoiceRequest};
use webrtc::{
    api::media_engine::{MIME_TYPE_VP8, MediaEngine},
    rtp_transceiver::{
        RTCPFeedback,
        rtp_codec::{
            RTCRtpCodecCapability, RTCRtpCodecParameters, RTCRtpHeaderExtensionCapability,
            RTPCodecType,
        },
    },
};

use crate::{
    camera_capture::{self, CameraQuality},
    voice::screen::PublishFormat,
};

use super::Update;
use media::Incoming;
pub(super) use media::Video;
pub(super) use publish::PublishMedia;

#[derive(Clone, Default)]
pub(crate) struct CameraView {
    pub(crate) cameras: Vec<CameraInfo>,
    pub(crate) watching: Option<String>,
    pub(crate) frame: Option<Arc<RenderImage>>,
    pub(crate) preview: Option<Arc<RenderImage>>,
    pub(crate) publishing: bool,
    pub(crate) starting: bool,
    pub(crate) can_publish: bool,
    pub(crate) error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CameraTarget {
    pub(super) id: Uuid,
    pub(super) epoch: u64,
}

#[derive(Clone)]
pub(super) enum CameraCommand {
    Start {
        device_id: Option<String>,
        quality: CameraQuality,
    },
    Stop,
    Watch(Option<Uuid>),
}

/// The local camera publisher behind a confirmed camera ID.
pub(super) trait PublisherControl: Send {
    fn stop(&self);
}

pub(super) trait PublisherBackend: Send + Sync {
    fn start(
        &self,
        format: PublishFormat,
        camera: Uuid,
        quality: CameraQuality,
        device_id: Option<String>,
        view: watch::Sender<CameraView>,
        finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
    ) -> Box<dyn PublisherControl>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Request {
    Start,
    Stop(Uuid),
    Watch(Uuid),
    Unwatch(Uuid),
}

pub(super) struct Signaling {
    pub(super) commands: mpsc::UnboundedReceiver<CameraCommand>,
    pub(super) failures: mpsc::Receiver<(CameraTarget, String)>,
    pub(super) publish_finished: mpsc::UnboundedReceiver<(Uuid, Option<String>)>,
    finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
    view: watch::Sender<CameraView>,
    target: watch::Sender<Option<CameraTarget>>,
    backend: Option<Arc<dyn PublisherBackend>>,
    enabled: bool,
    capabilities: CameraCapabilities,
    format: Option<PublishFormat>,
    member_id: Option<Uuid>,
    cameras: Vec<CameraInfo>,
    own_camera: Option<Uuid>,
    requested_start: Option<Option<String>>,
    device_id: Option<String>,
    quality: CameraQuality,
    requested_watch: Option<Uuid>,
    watching_id: Option<Uuid>,
    sticky_error: bool,
    pending: Option<Request>,
    publisher: Option<Box<dyn PublisherControl>>,
    epoch: u64,
}

pub(super) fn register(engine: &mut MediaEngine) -> webrtc::error::Result<()> {
    engine.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_VP8.into(),
                clock_rate: 90_000,
                rtcp_feedback: vec![
                    RTCPFeedback {
                        typ: "nack".into(),
                        parameter: String::new(),
                    },
                    RTCPFeedback {
                        typ: "nack".into(),
                        parameter: "pli".into(),
                    },
                ],
                ..Default::default()
            },
            payload_type: 96,
            ..Default::default()
        },
        RTPCodecType::Video,
    )?;
    engine.register_header_extension(
        RTCRtpHeaderExtensionCapability {
            uri: CAMERA_RTP_EXTENSION.into(),
        },
        RTPCodecType::Video,
        None,
    )
}

pub(super) fn session(
    commands: mpsc::UnboundedReceiver<CameraCommand>,
    member_id: Option<Uuid>,
    publish_media: Option<Arc<PublishMedia>>,
    tracks: mpsc::Receiver<Incoming>,
    sync: Arc<super::sync::MediaSync>,
    e2ee: Option<Arc<super::e2ee::E2ee>>,
) -> (Signaling, Video) {
    let (view, _) = watch::channel(CameraView::default());
    let (target, selection) = watch::channel(None);
    let (failed, failures) = mpsc::channel(1);
    let (finished, publish_finished) = mpsc::unbounded_channel();
    let backend: Option<Arc<dyn PublisherBackend>> = publish_media
        .map(|media| Arc::new(publish::Backend::new(media)) as Arc<dyn PublisherBackend>);
    (
        Signaling {
            commands,
            failures,
            publish_finished,
            finished,
            view: view.clone(),
            target,
            backend,
            enabled: false,
            capabilities: CameraCapabilities::default(),
            format: None,
            member_id,
            cameras: Vec::new(),
            own_camera: None,
            requested_start: None,
            device_id: None,
            quality: CameraQuality::default(),
            requested_watch: None,
            watching_id: None,
            sticky_error: false,
            pending: None,
            publisher: None,
            epoch: 0,
        },
        Video {
            tracks,
            selection,
            view,
            failed,
            sync,
            cipher: e2ee.map(|e2ee| e2ee as Arc<dyn super::e2ee::FrameCipher>),
        },
    )
}

impl Signaling {
    pub(super) fn set_format(&mut self, format: Option<PublishFormat>) {
        self.format = format;
        self.sync_view();
    }

    pub(super) fn command(&mut self, command: CameraCommand) {
        if !self.enabled {
            return;
        }
        match command {
            CameraCommand::Start { device_id, quality } => {
                if !self.capabilities.publish {
                    self.fail("Camera video is not available with this server.");
                    return;
                }
                if !camera_capture::supported() || self.backend.is_none() {
                    self.fail("Camera access is not available on this platform.");
                    return;
                }
                self.requested_start = Some(device_id.clone());
                self.device_id = device_id;
                self.quality = quality;
                self.sticky_error = false;
                self.set_error(None);
                self.sync_view();
            }
            CameraCommand::Stop => {
                self.requested_start = None;
                self.stop_publisher();
                self.sync_view();
            }
            CameraCommand::Watch(camera) => {
                if camera.is_some() && !self.capabilities.watch {
                    self.fail("Watching camera video is not available with this server.");
                    return;
                }
                self.requested_watch = camera;
                self.sticky_error = false;
                self.set_error(None);
                self.sync_view();
            }
        }
    }

    pub(super) fn enable(
        &mut self,
        caps: CameraCapabilities,
        updates: &mpsc::UnboundedSender<Update>,
    ) {
        let any = !caps.is_empty();
        if any && !self.enabled {
            self.enabled = true;
            let _ = updates.send(Update::Camera(self.view.subscribe()));
        } else if !any && self.enabled {
            self.enabled = false;
            self.clear();
        }
        self.capabilities = caps;
        if !caps.watch {
            self.requested_watch = None;
        }
        if self.enabled {
            if self.requested_start.is_some()
                && !(caps.publish && self.backend.is_some() && self.format.is_some())
            {
                self.requested_start = None;
                self.fail("Camera video is not available with this server.");
                return;
            }
            self.sync_view();
        }
    }

    pub(super) fn state(&mut self, cameras: Vec<CameraInfo>, watching: Option<String>) {
        if !self.enabled {
            return;
        }
        let old_own = self.own_camera;
        self.cameras = cameras;
        self.own_camera = self
            .member_id
            .map(|member| member.to_string())
            .and_then(|member| {
                self.cameras
                    .iter()
                    .find(|camera| camera.member_id.as_str() == member.as_str())
                    .and_then(|camera| Uuid::parse_str(&camera.id).ok())
            });
        if let Some(id) = self.own_camera {
            if old_own != Some(id) {
                self.stop_publisher();
                if matches!(self.pending, Some(Request::Start)) {
                    self.pending = None;
                }
                if self.requested_start.is_some() && self.can_publish() {
                    self.start_publisher(id);
                }
            }
        } else if old_own.is_some() {
            self.stop_publisher();
            self.requested_start = None;
            if matches!(self.pending, Some(Request::Stop(_))) {
                self.pending = None;
            }
        }
        let old_watching = self.watching_id;
        self.watching_id = watching.and_then(|id| Uuid::parse_str(&id).ok());
        if matches!(self.pending, Some(Request::Watch(id)) if self.watching_id == Some(id)) {
            self.pending = None;
        }
        if matches!(self.pending, Some(Request::Unwatch(_)) if self.watching_id.is_none()) {
            self.pending = None;
        }
        if let Some(requested) = self.requested_watch {
            if !self
                .cameras
                .iter()
                .any(|camera| camera.id == requested.to_string())
            {
                self.requested_watch = None;
            }
        }
        if self.watching_id.is_none() && self.pending.is_none() {
            self.requested_watch = None;
        }
        if old_watching != self.watching_id {
            self.retarget();
        }
        self.view.send_modify(|view| {
            view.cameras = self.cameras.clone();
            view.watching = self.watching_id.map(|id| id.to_string());
            if self.watching_id.is_none() {
                view.frame = None;
            }
        });
        self.sync_view();
    }

    pub(super) fn rejected(&mut self, error: String) {
        if !self.enabled {
            return;
        }
        match self.pending.take() {
            None => {
                self.fail(&error);
            }
            Some(Request::Start) => {
                self.requested_start = None;
                self.stop_publisher();
                self.fail(&error);
            }
            Some(Request::Stop(id)) => {
                if self.own_camera == Some(id) {
                    self.own_camera = None;
                }
                self.requested_start = None;
                self.stop_publisher();
                self.fail(&error);
            }
            Some(Request::Watch(_)) => {
                self.requested_watch = self.watching_id;
                self.fail(&error);
            }
            Some(Request::Unwatch(_)) => {
                self.requested_watch = self.watching_id;
                self.fail(&error);
            }
        }
        self.sync_view();
    }

    pub(super) fn failed(&mut self, target: CameraTarget, error: String) {
        if *self.target.borrow() == Some(target) {
            self.requested_watch = None;
            self.set_error(Some(error));
            self.sync_view();
        }
    }

    pub(super) fn publisher_finished(&mut self, id: Uuid, error: Option<String>) {
        if self.own_camera != Some(id) || self.publisher.is_none() {
            return;
        }
        self.publisher = None;
        self.requested_start = None;
        if let Some(error) = error {
            self.sticky_error = true;
            self.set_error(Some(error));
        }
        self.sync_view();
    }

    pub(super) fn clear(&mut self) {
        self.stop_publisher();
        self.own_camera = None;
        self.requested_start = None;
        self.requested_watch = None;
        self.watching_id = None;
        self.cameras.clear();
        self.pending = None;
        self.sticky_error = false;
        self.target.send_replace(None);
        self.view.send_replace(CameraView::default());
    }

    pub(super) fn next_request(&mut self) -> Option<VoiceRequest> {
        if !self.enabled || self.pending.is_some() {
            return None;
        }
        if self.requested_start.is_some() && self.own_camera.is_none() && self.can_publish() {
            self.pending = Some(Request::Start);
            self.sync_view();
            return Some(VoiceRequest::StartCamera);
        }
        if self.requested_start.is_none()
            && let Some(id) = self.own_camera
        {
            self.pending = Some(Request::Stop(id));
            self.sync_view();
            return Some(VoiceRequest::StopCamera {
                camera_id: id.to_string(),
            });
        }
        if self.capabilities.watch && self.requested_watch != self.watching_id {
            if let Some(id) = self.requested_watch {
                self.pending = Some(Request::Watch(id));
                return Some(VoiceRequest::WatchCamera {
                    camera_id: id.to_string(),
                });
            }
            if let Some(id) = self.watching_id {
                self.pending = Some(Request::Unwatch(id));
                return Some(VoiceRequest::UnwatchCamera {
                    camera_id: id.to_string(),
                });
            }
        }
        None
    }

    fn can_publish(&self) -> bool {
        self.capabilities.publish
            && self.backend.is_some()
            && self.format.is_some()
            && self.member_id.is_some()
    }

    fn start_publisher(&mut self, camera: Uuid) {
        let (Some(backend), Some(format)) = (self.backend.clone(), self.format) else {
            self.fail("Camera video is not available with this server.");
            return;
        };
        self.publisher = Some(backend.start(
            format,
            camera,
            self.quality,
            self.device_id.clone(),
            self.view.clone(),
            self.finished.clone(),
        ));
    }

    fn stop_publisher(&mut self) {
        if let Some(publisher) = self.publisher.take() {
            publisher.stop();
        }
        self.view.send_if_modified(|view| {
            if view.preview.is_some() {
                view.preview = None;
                true
            } else {
                false
            }
        });
    }

    fn retarget(&mut self) {
        let selected = self.watching_id;
        if self.target.borrow().map(|target| target.id) != selected {
            self.epoch = self.epoch.wrapping_add(1);
            self.target.send_replace(selected.map(|id| CameraTarget {
                id,
                epoch: self.epoch,
            }));
        }
    }

    fn sync_view(&self) {
        let publishing =
            self.own_camera.is_some() && self.publisher.is_some() && self.requested_start.is_some();
        let starting = self.requested_start.is_some() && self.own_camera.is_none();
        let can_publish = self.can_publish();
        self.view.send_modify(|view| {
            view.publishing = publishing;
            view.starting = starting;
            view.can_publish = can_publish;
        });
    }

    fn set_error(&self, error: Option<String>) {
        self.view.send_modify(|view| view.error = error);
    }

    fn fail(&mut self, error: &str) {
        self.sticky_error = false;
        self.set_error(Some(error.to_owned()));
    }
}
