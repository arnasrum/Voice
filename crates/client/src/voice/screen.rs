mod media;

use std::sync::Arc;

use gpui::RenderImage;
use tokio::sync::{mpsc, watch};
use uuid::Uuid;
use voice_protocol::{SCREEN_SHARE_RTP_EXTENSION, ScreenShare, VoiceRequest};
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

use super::Update;
use media::Incoming;
pub(super) use media::Video;

#[derive(Clone, Default)]
pub(crate) struct ScreenView {
    pub(crate) share: Option<ScreenShare>,
    pub(crate) watching: bool,
    pub(crate) frame: Option<Arc<RenderImage>>,
    pub(crate) error: Option<String>,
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
}

pub(super) struct Signaling {
    pub(super) requests: watch::Receiver<Option<Uuid>>,
    pub(super) failures: mpsc::Receiver<(Target, String)>,
    view: watch::Sender<ScreenView>,
    target: watch::Sender<Option<Target>>,
    enabled: bool,
    share: Option<Uuid>,
    desired: Option<Uuid>,
    remote: Option<Uuid>,
    pending: Option<Request>,
    epoch: u64,
}

pub(super) fn register(engine: &mut MediaEngine) -> webrtc::error::Result<()> {
    engine.register_codec(
        RTCRtpCodecParameters {
            capability: RTCRtpCodecCapability {
                mime_type: MIME_TYPE_VP8.into(),
                clock_rate: 90_000,
                rtcp_feedback: vec![RTCPFeedback {
                    typ: "nack".into(),
                    parameter: "pli".into(),
                }],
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

pub(super) fn watch_session(
    requests: watch::Receiver<Option<Uuid>>,
    tracks: mpsc::Receiver<Incoming>,
) -> (Signaling, Video) {
    let (view, _) = watch::channel(ScreenView::default());
    let (target, selection) = watch::channel(None);
    let (failed, failures) = mpsc::channel(1);
    (
        Signaling {
            requests,
            failures,
            view: view.clone(),
            target,
            enabled: false,
            share: None,
            desired: None,
            remote: None,
            pending: None,
            epoch: 0,
        },
        Video {
            tracks,
            selection,
            view,
            failed,
        },
    )
}

impl Signaling {
    pub(super) fn enable(&mut self, watch: bool, updates: &mpsc::UnboundedSender<Update>) {
        if watch && !self.enabled {
            self.enabled = true;
            let _ = updates.send(Update::Screen(self.view.subscribe()));
        } else if !watch && self.enabled {
            self.enabled = false;
            self.clear();
        }
    }

    pub(super) fn clear(&mut self) {
        self.share = None;
        self.desired = None;
        self.remote = None;
        self.pending = None;
        self.target.send_replace(None);
        self.view.send_replace(ScreenView::default());
    }

    pub(super) fn requested(&mut self) {
        let request = *self.requests.borrow_and_update();
        if !self.enabled {
            return;
        }
        self.desired = request.filter(|id| Some(*id) == self.share);
        self.retarget();
        self.view.send_modify(|view| {
            view.error = None;
            view.watching = self.desired.is_some();
            if !view.watching {
                view.frame = None;
            }
        });
    }

    pub(super) fn state(&mut self, share: Option<ScreenShare>, watching: Option<String>) {
        if !self.enabled {
            return;
        }
        let share = share.and_then(|share| Uuid::parse_str(&share.id).ok().map(|id| (id, share)));
        let previous = self.share;
        self.share = share.as_ref().map(|(id, _)| *id);
        self.remote = watching
            .and_then(|id| Uuid::parse_str(&id).ok())
            .filter(|id| Some(*id) == self.share);
        if self.pending.is_some_and(|request| match request {
            Request::Watch(id) => self.share != Some(id) || self.remote == Some(id),
            Request::Unwatch(id) => self.remote != Some(id),
        }) {
            self.pending = None;
        }
        self.desired = self.desired.filter(|id| self.share == Some(*id));
        // If the server ended a confirmed subscription, don't auto-watch it again.
        if self
            .target
            .borrow()
            .is_some_and(|target| Some(target.id) != self.remote)
        {
            self.desired = None;
        }
        self.retarget();
        self.view.send_modify(|view| {
            view.share = share.map(|(_, share)| share);
            view.watching = self.desired.is_some();
            if !view.watching {
                view.frame = None;
            }
            if previous != self.share {
                view.error = None;
            }
        });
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
        }
    }

    pub(super) fn failed(&mut self, target: Target, error: String) {
        if *self.target.borrow() == Some(target) {
            self.close_watch(error);
        }
    }

    fn close_watch(&mut self, error: String) {
        self.desired = None;
        self.retarget();
        self.view.send_modify(|view| {
            view.watching = false;
            view.frame = None;
            view.error = Some(error);
        });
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
        if !self.enabled || self.pending.is_some() || self.desired == self.remote {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn share() -> (Uuid, ScreenShare) {
        let id = Uuid::new_v4();
        (
            id,
            ScreenShare {
                id: id.to_string(),
                member_id: "other".into(),
                display_name: "Other member".into(),
            },
        )
    }

    #[test]
    fn watch_requires_opt_in_and_ack_and_stop_wins_over_late_packets() {
        let (send, requests) = watch::channel(None);
        let (mut watcher, _video) = watch_session(requests, mpsc::channel(1).1);
        let (updates, _) = mpsc::unbounded_channel();
        let (id, share) = share();
        watcher.state(Some(share.clone()), None);
        assert!(watcher.view.borrow().share.is_none());
        watcher.enable(true, &updates);
        watcher.state(Some(share.clone()), None);
        assert!(watcher.next_request().is_none());

        send.send_replace(Some(id));
        watcher.requested();
        assert!(matches!(
            watcher.next_request(),
            Some(VoiceRequest::WatchScreenShare { .. })
        ));
        assert!(watcher.target.borrow().is_none());
        watcher.state(Some(share.clone()), Some(id.to_string()));
        let target = watcher.target.borrow().unwrap();
        assert_eq!(target.id, id);
        send.send_replace(None);
        watcher.requested();
        assert!(!watcher.view.borrow().watching);
        assert!(watcher.target.borrow().is_none());
        assert!(matches!(
            watcher.next_request(),
            Some(VoiceRequest::UnwatchScreenShare { .. })
        ));
        watcher.failed(target, "old decoder failed".into());
        assert!(watcher.view.borrow().error.is_none());
        watcher.state(Some(share), None);
        assert!(watcher.next_request().is_none());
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
        let mut session = super::super::Session::start(
            &membership,
            Uuid::new_v4(),
            channel.id,
            None,
            AudioSettings::default(),
            Arc::new(std::sync::atomic::AtomicBool::new(false)),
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

    #[test]
    fn a_rejected_watch_and_replaced_share_do_not_retry_implicitly() {
        let (send, requests) = watch::channel(None);
        let (mut watcher, _video) = watch_session(requests, mpsc::channel(1).1);
        let (updates, _) = mpsc::unbounded_channel();
        let (id, first) = share();
        let (_, second) = share();
        watcher.enable(true, &updates);
        watcher.state(Some(first.clone()), None);
        send.send_replace(Some(id));
        watcher.requested();
        watcher.next_request().unwrap();
        watcher.rejected("watch rejected".into());
        assert_eq!(
            watcher.view.borrow().error.as_deref(),
            Some("watch rejected")
        );
        assert!(!watcher.view.borrow().watching);
        assert!(watcher.next_request().is_none());
        watcher.state(Some(second), None);
        assert!(watcher.target.borrow().is_none());
        assert!(watcher.next_request().is_none());
    }
}
