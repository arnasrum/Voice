mod audio;
pub(crate) mod encode;
mod media;
mod publish;
pub(crate) mod rate;

use std::sync::Arc;

use gpui::RenderImage;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;
use voice_protocol::{SCREEN_SHARE_RTP_EXTENSION, ScreenCapabilities, ScreenShare, VoiceRequest};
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

use crate::screen_capture::{ScreenQuality, ScreenSource};

use super::Update;
use media::Incoming;
pub(super) use media::Video;
pub(super) use media::{Frame as VideoFrame, FrameBudget as VideoBudget, Frames as VideoFrames};
pub(super) use publish::{PublishFormat, PublishMedia};

#[derive(Clone, Default)]
pub(crate) struct ScreenView {
    pub(crate) share: Option<ScreenShare>,
    pub(crate) watching: bool,
    pub(crate) audio: bool,
    pub(crate) frame: Option<Arc<RenderImage>>,
    pub(crate) error: Option<String>,
    pub(crate) sharing: bool,
    pub(crate) starting: bool,
    pub(crate) can_publish: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ShareTarget {
    pub(super) source: ScreenSource,
    pub(super) quality: ScreenQuality,
}

#[derive(Clone)]
pub(super) enum ShareCommand {
    Start(ShareTarget),
    Stop,
}

/// The local publisher behind a confirmed share ID.
pub(super) trait PublisherControl: Send {
    fn stop(&self);
}

/// Platform capture + encode + RTP send, started only after the server assigns
/// this session a share ID.
pub(super) trait PublisherBackend: Send + Sync {
    fn start(
        &self,
        format: PublishFormat,
        share: Uuid,
        target: ShareTarget,
        viewer_loss: watch::Receiver<u8>,
        finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
    ) -> Box<dyn PublisherControl>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Target {
    id: Uuid,
    epoch: u64,
}

#[derive(Clone, Copy)]
enum Request {
    Watch(Uuid),
    Unwatch(Uuid),
    StartShare,
    StopShare(Uuid),
}

pub(super) struct Signaling {
    pub(super) requests: watch::Receiver<Option<Uuid>>,
    pub(super) share_commands: mpsc::UnboundedReceiver<ShareCommand>,
    pub(super) failures: mpsc::Receiver<(Target, String)>,
    pub(super) publish_finished: mpsc::UnboundedReceiver<(Uuid, Option<String>)>,
    finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
    view: watch::Sender<ScreenView>,
    target: watch::Sender<Option<Target>>,
    viewer_loss: watch::Sender<u8>,
    backend: Option<Arc<dyn PublisherBackend>>,
    enabled: bool,
    capabilities: ScreenCapabilities,
    format: Option<PublishFormat>,
    member_id: Option<Uuid>,
    share: Option<Uuid>,
    own_share: Option<Uuid>,
    desired: Option<Uuid>,
    remote: Option<Uuid>,
    desired_source: Option<ShareTarget>,
    stop_share: bool,
    restart_share: bool,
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
            uri: SCREEN_SHARE_RTP_EXTENSION.into(),
        },
        RTPCodecType::Video,
        None,
    )
}

pub(super) fn session(
    requests: watch::Receiver<Option<Uuid>>,
    share_commands: mpsc::UnboundedReceiver<ShareCommand>,
    member_id: Option<Uuid>,
    publish_media: Option<Arc<PublishMedia>>,
    tracks: mpsc::Receiver<Incoming>,
    sync: Arc<super::sync::MediaSync>,
    e2ee: Option<Arc<super::e2ee::E2ee>>,
) -> (Signaling, Video) {
    let (view, _) = watch::channel(ScreenView::default());
    let (target, selection) = watch::channel(None);
    let (failed, failures) = mpsc::channel(1);
    let (finished, publish_finished) = mpsc::unbounded_channel();
    let (viewer_loss, _) = watch::channel(0);
    let backend: Option<Arc<dyn PublisherBackend>> = publish_media
        .map(|media| Arc::new(publish::Backend::new(media)) as Arc<dyn PublisherBackend>);
    (
        Signaling {
            requests,
            share_commands,
            failures,
            publish_finished,
            finished,
            view: view.clone(),
            target,
            viewer_loss,
            backend,
            enabled: false,
            capabilities: ScreenCapabilities::default(),
            format: None,
            member_id,
            share: None,
            own_share: None,
            desired: None,
            remote: None,
            desired_source: None,
            stop_share: false,
            restart_share: false,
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

    pub(super) fn viewer_quality(&mut self, fraction_lost: u8) {
        if self.enabled {
            self.viewer_loss.send_replace(fraction_lost);
        }
    }

    fn can_publish(&self) -> bool {
        self.capabilities.publish
            && self.backend.is_some()
            && self.format.is_some()
            && self.member_id.is_some()
    }

    pub(super) fn enable(
        &mut self,
        caps: ScreenCapabilities,
        updates: &mpsc::UnboundedSender<Update>,
    ) {
        let any = !caps.is_empty();
        if any && !self.enabled {
            self.enabled = true;
            let _ = updates.send(Update::Screen(self.view.subscribe()));
        } else if !any && self.enabled {
            self.enabled = false;
            self.clear();
        }
        self.capabilities = caps;
        if !caps.watch {
            self.desired = None;
            self.retarget();
        }
        if self.enabled {
            if self.desired_source.is_some() && !self.can_publish() {
                self.desired_source = None;
                self.restart_share = false;
                self.view.send_modify(|view| {
                    view.error = Some("Screen sharing is not available with this server.".into())
                });
            }
            self.sync_view();
        }
    }

    pub(super) fn clear(&mut self) {
        self.stop_publisher();
        self.share = None;
        self.own_share = None;
        self.desired = None;
        self.remote = None;
        self.desired_source = None;
        self.stop_share = false;
        self.restart_share = false;
        self.sticky_error = false;
        self.pending = None;
        self.target.send_replace(None);
        self.view.send_replace(ScreenView::default());
    }

    fn sync_view(&self) {
        let sharing = self.own_share.is_some() && self.publisher.is_some() && !self.stop_share;
        let starting = self.desired_source.is_some() && self.own_share.is_none();
        let watching = self.desired.is_some();
        let can_publish = self.can_publish();
        self.view.send_modify(|view| {
            view.watching = watching;
            if !watching {
                view.frame = None;
            }
            view.sharing = sharing;
            view.starting = starting;
            view.can_publish = can_publish;
            view.audio =
                self.capabilities.audio && view.share.as_ref().is_some_and(|share| share.audio);
        });
    }

    pub(super) fn command(&mut self, command: ShareCommand) {
        if !self.enabled {
            return;
        }
        match command {
            ShareCommand::Start(target) => {
                if !self.can_publish() {
                    self.view.send_modify(|view| {
                        view.error =
                            Some("Screen sharing is not available with this server.".into());
                    });
                    return;
                }
                if self.own_share.is_some() {
                    if !self.stop_share
                        && self.desired_source.as_ref().is_some_and(|desired| {
                            desired.source.id == target.source.id
                                && desired.quality == target.quality
                        })
                    {
                        return;
                    }
                    self.desired_source = Some(target);
                    self.restart_share = true;
                    self.stop_share = true;
                    self.sticky_error = false;
                    self.stop_publisher();
                    self.view.send_modify(|view| view.error = None);
                    self.sync_view();
                    return;
                }
                if self.share.is_some() {
                    self.view.send_modify(|view| {
                        view.error = Some("Someone is already sharing.".into());
                    });
                    return;
                }
                self.desired_source = Some(target);
                self.restart_share = false;
                self.stop_share = false;
                self.sticky_error = false;
                self.view.send_modify(|view| view.error = None);
                self.sync_view();
            }
            ShareCommand::Stop => {
                self.desired_source = None;
                self.restart_share = false;
                if self.own_share.is_some() {
                    self.stop_share = true;
                    self.stop_publisher();
                }
                self.sync_view();
            }
        }
    }

    pub(super) fn requested(&mut self) {
        let request = *self.requests.borrow_and_update();
        if !self.enabled {
            return;
        }
        self.desired = request.filter(|id| {
            self.capabilities.watch && Some(*id) == self.share && Some(*id) != self.own_share
        });
        self.retarget();
        self.sync_view();
    }

    pub(super) fn state(&mut self, share: Option<ScreenShare>, watching: Option<String>) {
        if !self.enabled {
            return;
        }
        let parsed = share.and_then(|share| Uuid::parse_str(&share.id).ok().map(|id| (id, share)));
        let previous = self.share;
        let new_share = parsed.as_ref().map(|(id, _)| *id);
        let is_own = parsed.as_ref().is_some_and(|(_, share)| {
            self.member_id
                .is_some_and(|id| id.to_string() == share.member_id)
        });
        if is_own {
            let id = new_share.expect("own share has an id");
            if self.own_share != Some(id) {
                self.own_share = Some(id);
                self.stop_share = false;
                self.restart_share = false;
                if matches!(self.pending, Some(Request::StartShare)) {
                    self.pending = None;
                }
                self.stop_publisher();
                if let Some(target) = self.desired_source.clone() {
                    self.start_publisher(id, target);
                } else {
                    self.stop_share = true;
                }
            }
        } else if let Some(old) = self.own_share.take() {
            let restart = std::mem::take(&mut self.restart_share);
            self.stop_share = false;
            if !restart {
                self.desired_source = None;
            }
            self.stop_publisher();
            if matches!(self.pending, Some(Request::StopShare(id)) if id == old) {
                self.pending = None;
            }
        }
        self.share = new_share;
        self.remote = watching
            .and_then(|id| Uuid::parse_str(&id).ok())
            .filter(|id| Some(*id) == self.share);
        if self.pending.is_some_and(|request| match request {
            Request::Watch(id) => self.share != Some(id) || self.remote == Some(id),
            Request::Unwatch(id) => self.remote != Some(id),
            Request::StartShare | Request::StopShare(_) => false,
        }) {
            self.pending = None;
        }
        self.desired = self.desired.filter(|id| {
            self.capabilities.watch && self.share == Some(*id) && self.own_share != Some(*id)
        });
        // If the server ended a confirmed subscription, don't auto-watch it again.
        if self
            .target
            .borrow()
            .is_some_and(|target| Some(target.id) != self.remote)
        {
            self.desired = None;
        }
        let clear_error = previous != self.share && (self.share.is_some() || !self.sticky_error);
        if clear_error {
            self.sticky_error = false;
        }
        self.retarget();
        self.view.send_modify(|view| {
            view.share = parsed.map(|(_, share)| share);
            if clear_error {
                view.error = None;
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
                self.view.send_modify(|view| view.error = Some(error));
            }
            Some(Request::Unwatch(id)) => {
                // The server already dropped it; do not retry an unwatch it rejected.
                if self.remote == Some(id) {
                    self.remote = None;
                }
                self.close_watch(error);
            }
            Some(Request::Watch(_)) => self.close_watch(error),
            Some(Request::StartShare) => {
                self.desired_source = None;
                self.restart_share = false;
                self.view.send_modify(|view| view.error = Some(error));
                self.sync_view();
            }
            Some(Request::StopShare(id)) => {
                // The server no longer recognizes our share; stop retrying and clear locally.
                if self.own_share == Some(id) {
                    self.own_share = None;
                }
                self.stop_share = false;
                self.restart_share = false;
                self.stop_publisher();
                self.sync_view();
            }
        }
    }

    pub(super) fn failed(&mut self, target: Target, error: String) {
        if *self.target.borrow() == Some(target) {
            self.close_watch(error);
        }
    }

    pub(super) fn publisher_finished(&mut self, id: Uuid, error: Option<String>) {
        if self.own_share != Some(id) || self.publisher.is_none() {
            return;
        }
        self.publisher = None;
        self.desired_source = None;
        self.restart_share = false;
        self.stop_share = true;
        if let Some(error) = error {
            self.sticky_error = true;
            self.view.send_modify(|view| view.error = Some(error));
        }
        self.sync_view();
    }

    fn close_watch(&mut self, error: String) {
        self.desired = None;
        self.retarget();
        self.view.send_modify(|view| {
            view.watching = false;
            view.frame = None;
            view.error = Some(error);
        });
        self.sync_view();
    }

    fn start_publisher(&mut self, share: Uuid, target: ShareTarget) {
        let (Some(backend), Some(format)) = (self.backend.clone(), self.format) else {
            self.stop_share = true;
            self.sticky_error = true;
            self.view.send_modify(|view| {
                view.error = Some("Screen sharing is not available with this server.".into());
            });
            return;
        };
        self.publisher = Some(backend.start(
            format,
            share,
            target,
            self.viewer_loss.subscribe(),
            self.finished.clone(),
        ));
    }

    fn stop_publisher(&mut self) {
        if let Some(publisher) = self.publisher.take() {
            publisher.stop();
        }
    }

    fn retarget(&mut self) {
        let selected = self.desired.filter(|id| Some(*id) == self.remote);
        if self.target.borrow().map(|target| target.id) != selected {
            self.epoch = self.epoch.wrapping_add(1);
            self.target.send_replace(selected.map(|id| Target {
                id,
                epoch: self.epoch,
            }));
        }
    }

    pub(super) fn next_request(&mut self) -> Option<VoiceRequest> {
        if !self.enabled || self.pending.is_some() {
            return None;
        }
        if self.stop_share
            && let Some(id) = self.own_share
        {
            self.pending = Some(Request::StopShare(id));
            self.sync_view();
            return Some(VoiceRequest::StopScreenShare {
                share_id: id.to_string(),
            });
        }
        if self.own_share.is_none()
            && self.desired_source.is_some()
            && !self.stop_share
            && self.can_publish()
        {
            self.pending = Some(Request::StartShare);
            self.sync_view();
            return Some(VoiceRequest::StartScreenShare);
        }
        if !self.capabilities.watch || self.desired == self.remote {
            return None;
        }
        let (request, wire) = if let Some(id) = self.remote {
            (
                Request::Unwatch(id),
                VoiceRequest::UnwatchScreenShare {
                    share_id: id.to_string(),
                },
            )
        } else {
            let id = self.desired?;
            (
                Request::Watch(id),
                VoiceRequest::WatchScreenShare {
                    share_id: id.to_string(),
                },
            )
        };
        self.pending = Some(request);
        Some(wire)
    }
}

/// Reads the negotiated VP8 payload type and share-ID extension from the
/// send-only video section of our answer SDP.
pub(super) fn parse_publish_format(sdp: &str, mid: &str) -> Option<PublishFormat> {
    parse_publish_format_for(sdp, mid, SCREEN_SHARE_RTP_EXTENSION)
}

pub(super) fn parse_publish_format_for(
    sdp: &str,
    mid: &str,
    extension_uri: &str,
) -> Option<PublishFormat> {
    struct Section {
        media: String,
        formats: Vec<String>,
        mid: Option<String>,
        sendonly: bool,
        vp8_payload: Option<u8>,
        extension: Option<u8>,
    }
    let mut session_extension = None;
    let mut sections: Vec<Section> = Vec::new();
    for raw in sdp.lines() {
        let line = raw.trim_end_matches('\r');
        if let Some(media) = line.strip_prefix("m=") {
            let mut tokens = media.split_whitespace();
            let kind = tokens.next().unwrap_or_default().to_owned();
            let formats = tokens.skip(2).map(str::to_owned).collect();
            sections.push(Section {
                media: kind,
                formats,
                mid: None,
                sendonly: false,
                vp8_payload: None,
                extension: None,
            });
            continue;
        }
        let Some(attr) = line.strip_prefix("a=") else {
            continue;
        };
        if let Some(extmap) = attr.strip_prefix("extmap:") {
            let mut parts = extmap.split_whitespace();
            let id = parts
                .next()
                .and_then(|id| id.split('/').next())
                .and_then(|id| id.parse::<u8>().ok());
            if let (Some(id), Some(uri)) = (id, parts.next())
                && uri == extension_uri
            {
                if let Some(section) = sections.last_mut() {
                    if section.extension.is_none() {
                        section.extension = Some(id);
                    }
                } else {
                    session_extension = Some(id);
                }
            }
            continue;
        }
        let Some(section) = sections.last_mut() else {
            continue;
        };
        if let Some(value) = attr.strip_prefix("mid:") {
            section.mid = Some(value.trim().to_owned());
        } else if attr.trim() == "sendonly" {
            section.sendonly = true;
        } else if let Some(rtpmap) = attr.strip_prefix("rtpmap:") {
            if let Some((pt, codec)) = rtpmap.split_once(' ')
                && codec.trim().eq_ignore_ascii_case("VP8/90000")
                && section.formats.iter().any(|f| f == pt.trim())
                && let Ok(pt) = pt.trim().parse::<u8>()
            {
                section.vp8_payload = Some(pt);
            }
        }
    }
    let section = sections
        .into_iter()
        .find(|section| section.media == "video" && section.mid.as_deref() == Some(mid))?;
    if !section.sendonly {
        return None;
    }
    let extension = section.extension.or(session_extension)?;
    Some(PublishFormat {
        payload_type: section.vp8_payload?,
        extension,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Mutex, atomic::AtomicUsize};

    fn share() -> (Uuid, ScreenShare) {
        let id = Uuid::new_v4();
        (
            id,
            ScreenShare {
                id: id.to_string(),
                member_id: "other".into(),
                display_name: "Other member".into(),
                audio: false,
            },
        )
    }

    fn own_share(owner: Uuid) -> ScreenShare {
        share_for(owner, "Me")
    }

    fn share_for(owner: Uuid, name: &str) -> ScreenShare {
        ScreenShare {
            id: Uuid::new_v4().to_string(),
            member_id: owner.to_string(),
            display_name: name.into(),
            audio: false,
        }
    }

    fn source() -> ScreenSource {
        ScreenSource {
            id: crate::screen_capture::ScreenSourceId::Display(1),
            title: "Main display".into(),
            subtitle: "Display".into(),
            is_main: true,
        }
    }

    fn target() -> ShareTarget {
        ShareTarget {
            source: source(),
            quality: ScreenQuality::default(),
        }
    }

    struct FakeBackend {
        starts: Arc<Mutex<Vec<(Uuid, ShareTarget)>>>,
        stops: Arc<AtomicUsize>,
    }

    struct FakePublisher {
        stops: Arc<AtomicUsize>,
    }

    impl PublisherControl for FakePublisher {
        fn stop(&self) {
            self.stops.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl PublisherBackend for FakeBackend {
        fn start(
            &self,
            _format: PublishFormat,
            share: Uuid,
            target: ShareTarget,
            _viewer_loss: watch::Receiver<u8>,
            _finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
        ) -> Box<dyn PublisherControl> {
            self.starts.lock().unwrap().push((share, target));
            Box::new(FakePublisher {
                stops: Arc::clone(&self.stops),
            })
        }
    }

    struct Harness {
        signaling: Signaling,
        watch_tx: watch::Sender<Option<Uuid>>,
        starts: Arc<Mutex<Vec<(Uuid, ShareTarget)>>>,
        stops: Arc<AtomicUsize>,
        updates: mpsc::UnboundedReceiver<Update>,
        member: Uuid,
    }

    fn harness(watch_only: bool) -> Harness {
        let (watch_tx, requests) = watch::channel(None);
        let (_share_tx, share_commands) = mpsc::unbounded_channel();
        let (_video_tx, tracks) = mpsc::channel(1);
        let (failed, failures) = mpsc::channel(1);
        let (finished, publish_finished) = mpsc::unbounded_channel();
        let (view, _) = watch::channel(ScreenView::default());
        let (target, selection) = watch::channel(None);
        let starts = Arc::new(Mutex::new(Vec::new()));
        let stops = Arc::new(AtomicUsize::new(0));
        let backend: Option<Arc<dyn PublisherBackend>> = (!watch_only).then(|| {
            Arc::new(FakeBackend {
                starts: Arc::clone(&starts),
                stops: Arc::clone(&stops),
            }) as Arc<dyn PublisherBackend>
        });
        let member = Uuid::new_v4();
        let (update_tx, updates) = mpsc::unbounded_channel();
        drop(update_tx);
        let signaling = Signaling {
            requests,
            share_commands,
            failures,
            publish_finished,
            finished,
            view: view.clone(),
            target,
            viewer_loss: watch::channel(0).0,
            backend,
            enabled: false,
            capabilities: ScreenCapabilities::default(),
            format: None,
            member_id: Some(member),
            share: None,
            own_share: None,
            desired: None,
            remote: None,
            desired_source: None,
            stop_share: false,
            restart_share: false,
            sticky_error: false,
            pending: None,
            publisher: None,
            epoch: 0,
        };
        let _ = Video {
            tracks,
            selection,
            view,
            failed,
            sync: Arc::new(super::super::sync::MediaSync::new()),
            cipher: None,
        };
        Harness {
            signaling,
            watch_tx,
            starts,
            stops,
            updates,
            member,
        }
    }

    fn enable(harness: &mut Harness) {
        let (updates, rx) = mpsc::unbounded_channel();
        harness.signaling.enable(
            ScreenCapabilities {
                publish: true,
                watch: true,
                audio: false,
            },
            &updates,
        );
        harness.updates = rx;
        harness.signaling.set_format(Some(PublishFormat {
            payload_type: 96,
            extension: 3,
        }));
    }

    #[test]
    fn screen_audio_capability_is_optional_on_the_wire() {
        let old_client: VoiceRequest = serde_json::from_str(
            r#"{"type":"join","channel_id":"c","screen":{"publish":true,"watch":true}}"#,
        )
        .expect("legacy join");
        assert!(matches!(
            old_client,
            VoiceRequest::Join {
                screen: ScreenCapabilities {
                    publish: true,
                    watch: true,
                    audio: false
                },
                ..
            }
        ));
        let new_client: VoiceRequest = serde_json::from_str(
            r#"{"type":"join","channel_id":"c","screen":{"publish":true,"watch":true,"audio":true}}"#,
        )
        .expect("audio join");
        assert!(matches!(
            new_client,
            VoiceRequest::Join {
                screen: ScreenCapabilities { audio: true, .. },
                ..
            }
        ));
        let empty = serde_json::to_value(VoiceRequest::Join {
            channel_id: "c".into(),
            screen: ScreenCapabilities::default(),
            camera: Default::default(),
            e2ee: false,
            audio_feedback: false,
            screen_feedback: false,
        })
        .expect("serialize default");
        assert!(empty.get("screen").is_none());
        assert!(empty.get("screen_feedback").is_none());
        assert!(ScreenCapabilities::default().is_empty());
    }

    #[test]
    fn audio_slider_flag_requires_share_audio() {
        let mut h = harness(false);
        let (updates, rx) = mpsc::unbounded_channel();
        h.signaling.enable(
            ScreenCapabilities {
                publish: true,
                watch: true,
                audio: true,
            },
            &updates,
        );
        h.updates = rx;
        let (id, mut share) = share();
        share.audio = false;
        h.signaling.state(Some(share.clone()), Some(id.to_string()));
        assert!(!h.signaling.view.borrow().audio);
        share.audio = true;
        h.signaling.state(Some(share), Some(id.to_string()));
        assert!(h.signaling.view.borrow().audio);
    }

    #[test]
    fn starts_sharing_only_after_server_assigns_share_and_stops_cleanly() {
        let mut h = harness(false);
        enable(&mut h);
        assert!(h.signaling.view.borrow().can_publish);
        h.signaling.command(ShareCommand::Start(target()));
        assert!(h.signaling.view.borrow().starting);
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StartScreenShare)
        ));
        assert!(matches!(h.signaling.next_request(), None));

        let own = own_share(h.member);
        let id = Uuid::parse_str(&own.id).unwrap();
        h.signaling.state(Some(own.clone()), None);
        assert_eq!(h.starts.lock().unwrap().len(), 1);
        assert_eq!(h.starts.lock().unwrap()[0].0, id);
        {
            let view = h.signaling.view.borrow();
            assert!(view.sharing && !view.starting);
            assert_eq!(
                view.share.as_ref().map(|s| s.id.clone()),
                Some(own.id.clone())
            );
        }
        h.signaling.state(Some(own.clone()), None);
        assert_eq!(h.starts.lock().unwrap().len(), 1, "no duplicate publisher");

        h.signaling.command(ShareCommand::Stop);
        assert!(!h.signaling.view.borrow().sharing);
        assert_eq!(h.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StopScreenShare { .. })
        ));
        h.signaling.state(None, None);
        assert!(h.signaling.own_share.is_none());
        h.signaling.publisher_finished(id, Some("late".into()));
        assert!(!h.signaling.view.borrow().sharing);
    }

    #[test]
    fn changing_source_stops_the_current_share_then_starts_the_new_source() {
        let mut h = harness(false);
        enable(&mut h);
        h.signaling.command(ShareCommand::Start(target()));
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StartScreenShare)
        ));
        let first = own_share(h.member);
        let first_id = Uuid::parse_str(&first.id).unwrap();
        h.signaling.state(Some(first.clone()), None);
        assert_eq!(h.starts.lock().unwrap().len(), 1);
        assert!(h.signaling.view.borrow().sharing);

        let replacement = ShareTarget {
            source: ScreenSource {
                id: crate::screen_capture::ScreenSourceId::Window(7),
                title: "Voice".into(),
                subtitle: "Window".into(),
                is_main: false,
            },
            quality: ScreenQuality::default(),
        };
        h.signaling
            .command(ShareCommand::Start(replacement.clone()));
        assert!(!h.signaling.view.borrow().sharing);
        assert_eq!(h.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StopScreenShare { share_id }) if share_id == first.id
        ));
        h.signaling.state(None, None);
        assert!(h.signaling.view.borrow().starting);
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StartScreenShare)
        ));
        let second = own_share(h.member);
        let second_id = Uuid::parse_str(&second.id).unwrap();
        h.signaling.state(Some(second), None);
        let starts = h.starts.lock().unwrap();
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[0].0, first_id);
        assert_eq!(starts[1].0, second_id);
        assert_eq!(starts[1].1.source.id, replacement.source.id);
        drop(starts);
        assert!(h.signaling.view.borrow().sharing);
        assert_eq!(h.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn changing_quality_restarts_the_share_but_same_preset_deduplicates() {
        let mut h = harness(false);
        enable(&mut h);
        let original = target();
        h.signaling.command(ShareCommand::Start(original.clone()));
        let first = own_share(h.member);
        let first_id = Uuid::parse_str(&first.id).unwrap();
        h.signaling.state(Some(first), None);
        assert_eq!(h.starts.lock().unwrap().len(), 1);

        h.signaling.command(ShareCommand::Start(original.clone()));
        assert_eq!(h.starts.lock().unwrap().len(), 1);
        assert_eq!(h.stops.load(std::sync::atomic::Ordering::SeqCst), 0);

        let renamed = ShareTarget {
            source: ScreenSource {
                title: "Main display (renamed)".into(),
                ..original.source.clone()
            },
            quality: original.quality,
        };
        h.signaling.command(ShareCommand::Start(renamed));
        assert_eq!(h.starts.lock().unwrap().len(), 1);
        assert_eq!(h.stops.load(std::sync::atomic::Ordering::SeqCst), 0);

        let faster = ShareTarget {
            quality: original
                .quality
                .with_fps(crate::screen_capture::ScreenFps::Fps30),
            ..original
        };
        h.signaling.command(ShareCommand::Start(faster.clone()));
        assert!(!h.signaling.view.borrow().sharing);
        assert_eq!(h.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StopScreenShare { share_id }) if share_id == first_id.to_string()
        ));
        h.signaling.state(None, None);
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StartScreenShare)
        ));
        let second = own_share(h.member);
        let second_id = Uuid::parse_str(&second.id).unwrap();
        h.signaling.state(Some(second), None);
        let starts = h.starts.lock().unwrap();
        assert_eq!(starts.len(), 2);
        assert_eq!(starts[1].0, second_id);
        assert_eq!(starts[1].1, faster);
    }

    #[test]
    fn rejected_start_and_capture_failure_report_and_stop_the_share() {
        let mut h = harness(false);
        enable(&mut h);
        h.signaling.command(ShareCommand::Start(target()));
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StartScreenShare)
        ));
        h.signaling.rejected("Someone is already sharing.".into());
        {
            let view = h.signaling.view.borrow();
            assert!(!view.starting && !view.sharing);
            assert_eq!(view.error.as_deref(), Some("Someone is already sharing."));
        }
        assert!(h.signaling.next_request().is_none());

        h.signaling.command(ShareCommand::Start(target()));
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StartScreenShare)
        ));
        let own = own_share(h.member);
        let id = Uuid::parse_str(&own.id).unwrap();
        h.signaling.state(Some(own), None);
        assert!(h.signaling.view.borrow().sharing);
        h.signaling
            .publisher_finished(id, Some("The shared window was closed.".into()));
        let view = h.signaling.view.borrow();
        assert!(!view.sharing);
        assert_eq!(view.error.as_deref(), Some("The shared window was closed."));
        drop(view);
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StopScreenShare { .. })
        ));
        // The server confirming the stopped share must not erase the capture
        // recovery message; starting a new share or another share clears it.
        h.signaling.state(None, None);
        assert_eq!(
            h.signaling.view.borrow().error.as_deref(),
            Some("The shared window was closed.")
        );
        let (_, other) = share();
        h.signaling.state(Some(other), None);
        assert!(h.signaling.view.borrow().error.is_none());
    }

    #[test]
    fn unrelated_share_blocks_starting_and_server_end_stops_capture() {
        let mut h = harness(false);
        enable(&mut h);
        let (other_id, other) = share();
        h.signaling.state(Some(other), None);
        h.signaling.command(ShareCommand::Start(target()));
        assert!(!h.signaling.view.borrow().starting);
        assert!(h.signaling.view.borrow().error.is_some());
        assert!(h.signaling.next_request().is_none());
        let _ = other_id;

        h.signaling.state(None, None);
        h.signaling.command(ShareCommand::Start(target()));
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::StartScreenShare)
        ));
        h.signaling.state(Some(own_share(h.member)), None);
        assert!(h.signaling.view.borrow().sharing);
        h.signaling.state(None, None);
        assert!(!h.signaling.view.borrow().sharing);
        assert_eq!(h.stops.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn watch_requires_opt_in_and_ack_and_stop_wins_over_late_packets() {
        let mut h = harness(true);
        let (id, share) = share();
        h.signaling.state(Some(share.clone()), None);
        assert!(h.signaling.view.borrow().share.is_none());
        enable(&mut h);
        h.signaling.state(Some(share.clone()), None);
        assert!(h.signaling.next_request().is_none());

        h.watch_tx.send_replace(Some(id));
        h.signaling.requested();
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::WatchScreenShare { .. })
        ));
        assert!(h.signaling.target.borrow().is_none());
        h.signaling.state(Some(share.clone()), Some(id.to_string()));
        let target = h.signaling.target.borrow().unwrap();
        assert_eq!(target.id, id);
        h.watch_tx.send_replace(None);
        h.signaling.requested();
        assert!(!h.signaling.view.borrow().watching);
        assert!(h.signaling.target.borrow().is_none());
        assert!(matches!(
            h.signaling.next_request(),
            Some(VoiceRequest::UnwatchScreenShare { .. })
        ));
        h.signaling.failed(target, "old decoder failed".into());
        assert!(h.signaling.view.borrow().error.is_none());
        h.signaling.state(Some(share), None);
        assert!(h.signaling.next_request().is_none());
    }

    #[test]
    fn a_rejected_watch_and_replaced_share_do_not_retry_implicitly() {
        let mut h = harness(true);
        enable(&mut h);
        let (id, first) = share();
        let (_, second) = share();
        h.signaling.state(Some(first.clone()), None);
        h.watch_tx.send_replace(Some(id));
        h.signaling.requested();
        h.signaling.next_request().unwrap();
        h.signaling.rejected("watch rejected".into());
        assert_eq!(
            h.signaling.view.borrow().error.as_deref(),
            Some("watch rejected")
        );
        assert!(!h.signaling.view.borrow().watching);
        assert!(h.signaling.next_request().is_none());
        h.signaling.state(Some(second), None);
        assert!(h.signaling.target.borrow().is_none());
        assert!(h.signaling.next_request().is_none());
    }

    #[test]
    fn parses_publish_payload_and_extension_from_the_answer() {
        let sdp = "v=0\r\n\
a=extmap:7 urn:voice:screen-share-id\r\n\
m=audio 9 UDP/TLS/RTP/SAVPF 111\r\n\
c=IN IP4 0.0.0.0\r\n\
a=mid:0\r\n\
a=sendonly\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
c=IN IP4 0.0.0.0\r\n\
a=mid:1\r\n\
a=sendonly\r\n\
a=rtpmap:96 VP8/90000\r\n\
a=extmap:5 urn:voice:screen-share-id\r\n\
a=rtcp-fb:96 nack pli\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 96\r\n\
c=IN IP4 0.0.0.0\r\n\
a=mid:2\r\n\
a=recvonly\r\n\
a=rtpmap:96 VP8/90000\r\n\
a=extmap:6 urn:voice:screen-share-id\r\n";
        assert_eq!(
            parse_publish_format(sdp, "1"),
            Some(PublishFormat {
                payload_type: 96,
                extension: 5,
            })
        );
        assert_eq!(
            parse_publish_format(sdp, "2"),
            None,
            "recvonly is not publish"
        );
        assert_eq!(parse_publish_format(sdp, "0"), None);
        let session_ext = "v=0\r\n\
a=extmap:7 urn:voice:screen-share-id\r\n\
m=video 9 UDP/TLS/RTP/SAVPF 98\r\n\
c=IN IP4 0.0.0.0\r\n\
a=mid:4\r\n\
a=sendonly\r\n\
a=rtpmap:98 VP8/90000\r\n";
        assert_eq!(
            parse_publish_format(session_ext, "4"),
            Some(PublishFormat {
                payload_type: 98,
                extension: 7,
            })
        );
    }

    async fn wait_view(
        receiver: &mut watch::Receiver<ScreenView>,
        deadline: tokio::time::Instant,
        what: &str,
        mut ready: impl FnMut(&ScreenView) -> bool,
    ) -> ScreenView {
        loop {
            let view = receiver.borrow_and_update().clone();
            if ready(&view) {
                return view;
            }
            if view.error.is_some() && !ready(&view) {
                // Keep waiting: some errors are transient while the server settles.
            }
            let changed = tokio::time::timeout_at(deadline, receiver.changed()).await;
            if !matches!(changed, Ok(Ok(()))) {
                let view = receiver.borrow().clone();
                panic!(
                    "timed out waiting for {what}; last view: share={:?} watching={} sharing={} starting={} can={} error={:?}",
                    view.share.as_ref().map(|s| s.display_name.clone()),
                    view.watching,
                    view.sharing,
                    view.starting,
                    view.can_publish,
                    view.error
                );
            }
        }
    }

    struct TestSession {
        session: super::super::Session,
        screen: watch::Receiver<ScreenView>,
        member: Uuid,
    }

    async fn join_member(
        api: &crate::api::Api,
        origin: &crate::api::Origin,
        invite: String,
        room: &str,
        label: &str,
    ) -> (super::super::Session, Uuid) {
        use crate::{audio::AudioSettings, profile::SavedMembership};
        let tag = Uuid::new_v4().simple().to_string();
        let second = Uuid::new_v4().simple().to_string();
        let token = format!("{}{}", tag, &second[..11]);
        let home = api
            .signup(
                origin,
                &token,
                &voice_protocol::JoinRequest {
                    invite,
                    username: format!("{label}{}", &tag[..10]),
                    password: "correct horse battery".into(),
                    display_name: format!("{label} {}", &tag[..6]),
                },
            )
            .await
            .expect("signup");
        let channel = home
            .channels
            .iter()
            .find(|channel| {
                channel.kind == voice_protocol::ChannelKind::Voice && channel.name == room
            })
            .expect("voice room")
            .id
            .clone();
        let member = Uuid::parse_str(&home.membership.id).expect("member id");
        let membership = SavedMembership {
            origin: origin.clone(),
            token: Some(token),
            joined: true,
        };
        let session = super::super::Session::start(
            &membership,
            Uuid::new_v4(),
            channel,
            Some(member),
            None,
            AudioSettings::default(),
            Arc::new(std::sync::atomic::AtomicU8::new(0)),
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
            Default::default(),
        );
        (session, member)
    }

    async fn connect_member(
        api: &crate::api::Api,
        origin: &crate::api::Origin,
        invite: String,
        room: &str,
        label: &str,
    ) -> TestSession {
        let (mut session, member) = join_member(api, origin, invite, room, label).await;
        let mut screen = None;
        let mut connected = false;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        while !connected || screen.is_none() {
            match tokio::time::timeout_at(deadline, session.updates.recv())
                .await
                .expect("timed out joining voice")
            {
                Some(Update::Connected) => connected = true,
                Some(Update::Screen(receiver)) => screen = Some(receiver),
                Some(Update::Camera(_)) | Some(Update::E2ee(_)) => {}
                Some(Update::MicrophoneError(_)) => {}
                Some(Update::Ended(_)) => panic!("voice session ended during setup"),
                None => panic!("updates channel closed"),
            }
        }
        TestSession {
            session,
            screen: screen.unwrap(),
            member,
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "requires a pre-screen server, TLS proxy, voice room and invite (VOICE_WATCH_* env)"]
    async fn client_stays_audio_only_against_legacy_server() {
        use crate::api::{Api, Origin};
        let origin = Origin::parse(&std::env::var("VOICE_WATCH_ORIGIN").unwrap()).unwrap();
        let invite = std::env::var("VOICE_WATCH_INVITE_PUBLISHER").unwrap();
        let room = std::env::var("VOICE_WATCH_ROOM").unwrap();
        let api = Api::new().unwrap();
        let (mut session, _member) = join_member(&api, &origin, invite, &room, "legacy").await;
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            match tokio::time::timeout_at(deadline, session.updates.recv())
                .await
                .expect("timed out joining legacy server")
            {
                Some(Update::Connected) => break,
                Some(Update::Screen(_)) => {
                    panic!("legacy server unexpectedly emitted screen capabilities")
                }
                Some(Update::Camera(_)) | Some(Update::E2ee(_)) => {}
                Some(Update::MicrophoneError(_)) => {}
                Some(Update::Ended(_)) => panic!("legacy audio session ended during setup"),
                None => panic!("updates channel closed"),
            }
        }
        let quiet = tokio::time::timeout(
            std::time::Duration::from_millis(1500),
            session.updates.recv(),
        )
        .await;
        match quiet {
            Err(_) => {}
            Ok(Some(Update::Connected | Update::MicrophoneError(_))) => {}
            Ok(Some(Update::Camera(_) | Update::E2ee(_))) => {}
            Ok(Some(Update::Screen(_))) => {
                panic!("legacy server unexpectedly enabled screen sharing")
            }
            Ok(Some(Update::Ended(_))) => panic!("legacy audio session ended while idle"),
            Ok(None) => panic!("updates channel closed while idle"),
        }
        session.stop();
        let stopped =
            tokio::time::timeout(std::time::Duration::from_secs(5), session.updates.recv()).await;
        assert!(
            !matches!(
                stopped,
                Ok(Some(Update::Ended(super::super::End::Unavailable(_))))
            ),
            "legacy session could not leave cleanly"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "requires local server, TLS proxy, voice room and two invites (VOICE_WATCH_* env)"]
    async fn client_publishes_screen_to_a_viewer() {
        use crate::api::{Api, Origin};
        let origin = Origin::parse(&std::env::var("VOICE_WATCH_ORIGIN").unwrap()).unwrap();
        let invite_publisher = std::env::var("VOICE_WATCH_INVITE_PUBLISHER").unwrap();
        let invite_viewers = std::env::var("VOICE_WATCH_INVITE_VIEWER").unwrap();
        let viewer_invites: Vec<String> = invite_viewers
            .split(',')
            .map(str::trim)
            .filter(|invite| !invite.is_empty())
            .map(str::to_owned)
            .collect();
        assert!(!viewer_invites.is_empty(), "no viewer invites");
        let room = std::env::var("VOICE_WATCH_ROOM").unwrap();
        let api = Api::new().unwrap();
        let mut publisher = connect_member(&api, &origin, invite_publisher, &room, "pub").await;
        let mut viewers = Vec::new();
        for (index, invite) in viewer_invites.into_iter().enumerate() {
            viewers
                .push(connect_member(&api, &origin, invite, &room, &format!("view{index}")).await);
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(45);
        let pv = wait_view(&mut publisher.screen, deadline, "publish capability", |v| {
            v.can_publish
        })
        .await;
        assert!(pv.error.is_none(), "{:?}", pv.error);
        for viewer in &mut viewers {
            let _ = wait_view(&mut viewer.screen, deadline, "viewer ready", |_| true).await;
        }

        let sources = crate::screen_capture::list_sources()
            .await
            .expect("capture sources");
        let source = match std::env::var("VOICE_WATCH_SOURCE").as_deref() {
            Ok("window") => sources
                .iter()
                .find(|source| source.is_window())
                .expect("a window to share")
                .clone(),
            _ => sources
                .iter()
                .find(|source| source.is_main)
                .or_else(|| sources.iter().find(|source| !source.is_window()))
                .expect("a display to share")
                .clone(),
        };
        let source_title = source.title.clone();
        publisher
            .session
            .start_screen_share(source, ScreenQuality::default());

        let pv = wait_view(
            &mut publisher.screen,
            deadline,
            "own share confirmed",
            |v| v.sharing || v.starting,
        )
        .await;
        let _ = pv;
        let pv = wait_view(&mut publisher.screen, deadline, "publisher started", |v| {
            v.sharing
        })
        .await;
        assert!(pv.error.is_none(), "publisher error: {:?}", pv.error);
        let share_id = pv
            .share
            .as_ref()
            .expect("publisher sees its share")
            .id
            .clone();

        let mut first_frame = None;
        let mut last_frames: Vec<Option<*const RenderImage>> = vec![None; viewers.len()];
        for (index, viewer) in viewers.iter_mut().enumerate() {
            let vv = wait_view(&mut viewer.screen, deadline, "viewer sees share", |v| {
                v.share.as_ref().is_some_and(|share| share.id == share_id)
            })
            .await;
            assert_eq!(
                vv.share.as_ref().unwrap().member_id,
                publisher.member.to_string()
            );
            viewer
                .session
                .watch_screen(Some(Uuid::parse_str(&share_id).unwrap()));

            let vv = wait_view(&mut viewer.screen, deadline, "decoded screen frame", |v| {
                v.watching && v.frame.is_some()
            })
            .await;
            let frame = vv.frame.clone().unwrap();
            let size = frame.size(0);
            let width = size.width.0;
            let height = size.height.0;
            assert!(width > 0 && height > 0, "empty frame");
            assert!(
                width <= 1920 && height <= 1080 && width % 2 == 0 && height % 2 == 0,
                "unexpected frame size {width}x{height} from {source_title}"
            );
            let bytes = frame.as_bytes(0).expect("frame pixels");
            let mut lit = 0usize;
            for pixel in bytes.chunks_exact(4) {
                if pixel[0] > 24 || pixel[1] > 24 || pixel[2] > 24 {
                    lit += 1;
                }
            }
            assert!(
                lit > 1000,
                "captured screen frame looks blank ({lit} lit pixels)"
            );
            if index == 0 {
                first_frame = Some((width as u32, height as u32, bytes.to_vec()));
                eprintln!("publisher decoded frame: {width}x{height}, lit pixels {lit}");
            }
            last_frames[index] = Some(Arc::as_ptr(&frame));
        }
        let (width, height, bytes) = first_frame.expect("first viewer frame");
        let steady = std::time::Duration::from_millis(
            std::env::var("VOICE_WATCH_STEADY_MS")
                .ok()
                .and_then(|value| value.parse().ok())
                .unwrap_or(2400),
        );
        eprintln!(
            "SCREEN_METRICS steady_start viewers={} steady_ms={}",
            viewers.len(),
            steady.as_millis()
        );
        let animating = std::env::var_os("VOICE_WATCH_PROGRESS").is_some();
        let started = tokio::time::Instant::now();
        let mut ticks = 0u64;
        let mut frame_updates = 0usize;
        while started.elapsed() < steady {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            ticks += 1;
            for (index, viewer) in viewers.iter_mut().enumerate() {
                let current = viewer.screen.borrow().frame.clone();
                if let Some(frame) = current {
                    let pointer = Arc::as_ptr(&frame);
                    if last_frames[index] != Some(pointer) {
                        last_frames[index] = Some(pointer);
                        frame_updates += 1;
                    }
                }
            }
            if animating && ticks % 5 == 0 {
                eprintln!("SCREEN_METRICS anim {ticks}");
            }
        }
        eprintln!(
            "SCREEN_METRICS steady_end frame_updates={frame_updates} viewers={}",
            viewers.len()
        );
        let pv = publisher.screen.borrow().clone();
        assert!(
            pv.sharing && pv.error.is_none(),
            "share did not stay healthy: {:?}",
            pv.error
        );
        for (index, viewer) in viewers.iter().enumerate() {
            let vv = viewer.screen.borrow().clone();
            assert!(
                vv.watching && vv.frame.is_some() && vv.error.is_none(),
                "viewer {index} lost the share: {:?}",
                vv.error
            );
        }
        if let Ok(path) = std::env::var("VOICE_WATCH_SAVE_FRAME") {
            let mut rgba = bytes;
            for pixel in rgba.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
            image::RgbaImage::from_raw(width, height, rgba)
                .expect("rgba frame")
                .save(path)
                .expect("save frame");
        }

        publisher.session.stop_screen_share();
        let _ = wait_view(&mut publisher.screen, deadline, "share stopped", |v| {
            !v.sharing
        })
        .await;
        for (index, viewer) in viewers.iter_mut().enumerate() {
            let vv = wait_view(&mut viewer.screen, deadline, "viewer sees share end", |v| {
                v.share.is_none() && !v.watching
            })
            .await;
            assert!(vv.frame.is_none(), "viewer {index} kept a frame");
        }
        // All sessions must still be alive after the share ends.
        let mut sessions = vec![publisher.session];
        sessions.extend(viewers.into_iter().map(|viewer| viewer.session));
        for mut session in sessions {
            if let Ok(Some(Update::Ended(_))) =
                tokio::time::timeout(std::time::Duration::from_millis(200), session.receive()).await
            {
                panic!("voice session ended during the screen share");
            }
        }
    }

    // With the local server on :18080, a trusted TLS proxy on :18443, and
    // `native_desktop_watches_vp8_pattern` running, set VOICE_WATCH_ORIGIN=https://localhost:18443,
    // VOICE_WATCH_INVITE and VOICE_WATCH_ROOM (from the fixture output), plus SSL_CERT_FILE.
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "requires the native_watch server publisher fixture and SSL_CERT_FILE"]
    async fn client_decodes_published_vp8_bars() {
        use crate::{
            api::{Api, Origin},
            audio::AudioSettings,
            profile::SavedMembership,
        };
        let origin = Origin::parse(&std::env::var("VOICE_WATCH_ORIGIN").unwrap()).unwrap();
        let invite = std::env::var("VOICE_WATCH_INVITE").unwrap();
        let room_prefix = std::env::var("VOICE_WATCH_ROOM").unwrap();
        let api = Api::new().unwrap();
        let tag = Uuid::new_v4().simple().to_string();
        let second = Uuid::new_v4().simple().to_string();
        let token = format!("{}{}", tag, &second[..11]);
        let home = api
            .signup(
                &origin,
                &token,
                &voice_protocol::JoinRequest {
                    invite,
                    username: format!("watch{}", &tag[..12]),
                    password: "correct horse battery".into(),
                    display_name: format!("Watcher {}", &tag[..6]),
                },
            )
            .await
            .expect("signup");
        let channel = home
            .channels
            .iter()
            .find(|channel| {
                channel.kind == voice_protocol::ChannelKind::Voice
                    && channel.name.starts_with(&room_prefix)
            })
            .expect("voice room")
            .clone();
        let membership = SavedMembership {
            origin: origin.clone(),
            token: Some(token),
            joined: true,
        };
        let member_id = Uuid::parse_str(&home.membership.id).ok();
        let mut session = super::super::Session::start(
            &membership,
            Uuid::new_v4(),
            channel.id,
            member_id,
            None,
            AudioSettings::default(),
            Arc::new(std::sync::atomic::AtomicU8::new(0)),
            Arc::new(std::sync::atomic::AtomicBool::new(true)),
            Default::default(),
        );
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(90);
        let mut screen = None;
        let mut connected = false;
        while !connected || screen.is_none() {
            match tokio::time::timeout_at(deadline, session.updates.recv())
                .await
                .expect("timed out waiting for session")
            {
                Some(Update::Connected) => connected = true,
                Some(Update::Screen(receiver)) => screen = Some(receiver),
                Some(Update::Camera(_)) | Some(Update::E2ee(_)) => {}
                Some(Update::MicrophoneError(_)) => {}
                Some(Update::Ended(_)) => panic!("session ended before screen capabilities"),
                None => panic!("updates channel closed"),
            }
        }
        let mut receiver = screen.unwrap();
        let mut frame = None;
        let mut requested = false;
        while frame.is_none() {
            let changed = tokio::time::timeout_at(deadline, receiver.changed()).await;
            if !matches!(changed, Ok(Ok(()))) {
                panic!("timed out waiting for screen video");
            }
            let view = receiver.borrow_and_update().clone();
            if let Some(error) = &view.error {
                panic!("screen viewer error: {error}");
            }
            if !requested
                && let Some(share) = &view.share
                && !view.watching
                && let Ok(id) = Uuid::parse_str(&share.id)
            {
                requested = true;
                session.watch_screen(Some(id));
            }
            if let Some(image) = view.frame {
                frame = Some(image);
            }
        }
        let image = frame.unwrap();
        let bytes = image.as_bytes(0).expect("frame bytes");
        assert_eq!(image.size(0), gpui::size(320_u32.into(), 180_u32.into()));
        // SMPTE bars contain saturated yellow/green/cyan/magenta/red/blue regions.
        let mut saturated = 0;
        for pixel in bytes.chunks_exact(4).take(320 * 180) {
            let max = pixel[..3].iter().copied().max().unwrap();
            let min = pixel[..3].iter().copied().min().unwrap();
            if max > 150 && max - min > 100 {
                saturated += 1;
            }
        }
        assert!(
            saturated > 5000,
            "bars not decoded: {saturated} saturated pixels"
        );
        session.stop();
    }
}
