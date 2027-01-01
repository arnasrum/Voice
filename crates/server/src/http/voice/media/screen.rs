use std::{
    sync::{Arc, Weak, atomic::Ordering},
    time::Duration,
};

use bytes::Bytes;
use tokio::{
    sync::{Notify, OnceCell, broadcast, mpsc, watch},
    time::{Instant, sleep, sleep_until, timeout},
};
use tokio_util::sync::{CancellationToken, DropGuard};
use uuid::Uuid;
use webrtc::{
    rtcp::{
        packet::Packet as RtcpPacket,
        payload_feedbacks::{
            full_intra_request::FullIntraRequest, picture_loss_indication::PictureLossIndication,
        },
        receiver_report::ReceiverReport,
        reception_report::ReceptionReport,
    },
    rtp::{
        header::{EXTENSION_PROFILE_TWO_BYTE, Header},
        packet::Packet,
    },
    rtp_transceiver::RTCRtpTransceiver,
    sdp::{
        description::{common::Attribute, media::MediaDescription, session::SessionDescription},
        direction::Direction,
        extmap::ExtMap,
    },
    track::track_local::{TrackLocalWriter, track_local_static_rtp::TrackLocalStaticRTP},
    util::MarshalSize,
};

use super::{
    PACKET_BUFFER, RTCPeerConnection, RTCRtpSender, RTCRtpTransceiverDirection,
    RTCSessionDescription, RTPCodecType, SCREEN_SHARE_RTP_EXTENSION, ScreenCapabilities, Source,
    TrackRemote, VP8_PAYLOAD_TYPE, opus, transceiver_init, vp8,
};
use crate::http::voice::room::{CameraShare, Share, VideoStream};
use voice_protocol::reorder::{Pushed, Reorder, VIDEO_REORDER_CAPACITY, VIDEO_REORDER_DELAY};
use voice_protocol::{CAMERA_RTP_EXTENSION, CameraCapabilities};

const PLI_INTERVAL: Duration = Duration::from_millis(500);
const VIEWER_PAUSE: Duration = Duration::from_secs(2);
const VIDEO_IDLE: Duration = Duration::from_secs(15);
const WRITE_TIMEOUT: Duration = Duration::from_millis(250);

pub(super) type Incoming = (Weak<RTCRtpTransceiver>, mpsc::Sender<Arc<TrackRemote>>);
pub(super) type AudioIncoming = (Weak<RTCRtpTransceiver>, mpsc::Sender<Arc<TrackRemote>>);

pub(in super::super) struct ScreenMedia {
    peer: Weak<RTCPeerConnection>,
    source: Arc<Source>,
    receive: Option<Arc<RTCRtpTransceiver>>,
    send: Option<Arc<RTCRtpTransceiver>>,
    audio_receive: Option<Arc<RTCRtpTransceiver>>,
    audio_send: Option<Arc<RTCRtpTransceiver>>,
    audio: bool,
    negotiated: OnceCell<Negotiated>,
    publish: watch::Sender<Option<Format>>,
    watching: watch::Sender<Option<Arc<Watch>>>,
    camera_receive: Option<Arc<RTCRtpTransceiver>>,
    camera_send: Option<Arc<RTCRtpTransceiver>>,
    camera_publish: watch::Sender<Option<Format>>,
    camera_watching: watch::Sender<Option<Arc<Watch>>>,
    _stop: DropGuard,
}

#[derive(Clone, Copy)]
struct Format {
    extension: u8,
    payload_type: u8,
}

struct Negotiated {
    publish: Option<Format>,
    watch: Option<Format>,
    camera_publish: Option<Format>,
    camera_watch: Option<Format>,
    audio: bool,
}

struct Watch {
    id: Uuid,
    stream: Arc<dyn VideoStream>,
    extension: u8,
    stopped: CancellationToken,
    loss: Notify,
    pause_video: watch::Sender<Option<Instant>>,
}

impl Watch {
    fn new(stream: Arc<dyn VideoStream>, extension: u8) -> Self {
        Self {
            id: Uuid::new_v4(),
            stream,
            extension,
            stopped: CancellationToken::new(),
            loss: Notify::new(),
            pause_video: watch::channel(None).0,
        }
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.stream.remove_viewer_quality(self.id);
    }
}

impl ScreenMedia {
    pub(super) async fn new(
        peer: &Arc<RTCPeerConnection>,
        source: &Arc<Source>,
        caps: ScreenCapabilities,
        camera_caps: CameraCapabilities,
    ) -> webrtc::error::Result<(
        Self,
        Option<Incoming>,
        Option<Incoming>,
        Option<AudioIncoming>,
    )> {
        let stopped = source.stopped.child_token();
        let (publish, format) = watch::channel(None);
        let (watching, watches) = watch::channel(None);
        let (camera_publish, camera_format) = watch::channel(None);
        let (camera_watching, camera_watches) = watch::channel(None);
        let mut screen = Self {
            peer: Arc::downgrade(peer),
            source: Arc::clone(source),
            receive: None,
            send: None,
            audio_receive: None,
            audio_send: None,
            audio: caps.audio,
            negotiated: OnceCell::new(),
            publish,
            watching,
            camera_receive: None,
            camera_send: None,
            camera_publish,
            camera_watching,
            _stop: stopped.clone().drop_guard(),
        };
        let mut incoming = None;
        let mut camera_incoming = None;
        let mut audio_incoming = None;
        if caps.publish && caps.audio {
            let transceiver = peer
                .add_transceiver_from_kind(
                    RTPCodecType::Audio,
                    Some(transceiver_init(RTCRtpTransceiverDirection::Recvonly)),
                )
                .await?;
            let (tx, rx) = mpsc::channel(1);
            audio_incoming = Some((Arc::downgrade(&transceiver), tx));
            screen.audio_receive = Some(Arc::clone(&transceiver));
            let source = Arc::clone(source);
            let stopped = stopped.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => {}
                    _ = ingest_audio(&source, rx) => {}
                }
            });
        }
        if caps.watch && caps.audio {
            let track = Arc::new(TrackLocalStaticRTP::new(
                opus(),
                "screen-audio".into(),
                "voice".into(),
            ));
            let transceiver = peer
                .add_transceiver_from_track(
                    track.clone(),
                    Some(transceiver_init(RTCRtpTransceiverDirection::Sendonly)),
                )
                .await?;
            screen.audio_send = Some(Arc::clone(&transceiver));
            let sender = transceiver.sender().await;
            let rtcp_sender = Arc::clone(&sender);
            tokio::spawn(super::audio_stats::drain_rtcp(
                rtcp_sender,
                super::audio_stats::new_stats(),
                None,
            ));
            let audio_watches = watches.clone();
            let audio_stopped = stopped.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = audio_stopped.cancelled() => {}
                    _ = forward_audio(audio_watches, &sender, &track) => {}
                }
            });
        }
        if caps.publish {
            let transceiver = peer
                .add_transceiver_from_kind(
                    RTPCodecType::Video,
                    Some(transceiver_init(RTCRtpTransceiverDirection::Recvonly)),
                )
                .await?;
            let (tx, rx) = mpsc::channel(1);
            incoming = Some((Arc::downgrade(&transceiver), tx));
            screen.receive = Some(transceiver);
            let source = Arc::clone(source);
            let peer = screen.peer.clone();
            let stopped = stopped.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => {}
                    _ = ingest(peer, source.screen.subscribe(), format, rx) => {}
                }
            });
        }
        if caps.watch {
            let track = Arc::new(TrackLocalStaticRTP::new(
                vp8(),
                "screen".into(),
                "screen".into(),
            ));
            let transceiver = peer
                .add_transceiver_from_track(
                    track.clone(),
                    Some(transceiver_init(RTCRtpTransceiverDirection::Sendonly)),
                )
                .await?;
            let sender = transceiver.sender().await;
            screen.send = Some(transceiver);
            let stopped = stopped.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => {}
                    _ = forward(watches.clone(), &sender, &track) => {}
                    _ = feedback(watches, &sender) => {}
                }
            });
        }
        if camera_caps.publish {
            let transceiver = peer
                .add_transceiver_from_kind(
                    RTPCodecType::Video,
                    Some(transceiver_init(RTCRtpTransceiverDirection::Recvonly)),
                )
                .await?;
            let (tx, rx) = mpsc::channel(1);
            camera_incoming = Some((Arc::downgrade(&transceiver), tx));
            screen.camera_receive = Some(transceiver);
            let source = Arc::clone(source);
            let peer = screen.peer.clone();
            let stopped = stopped.clone();
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => {}
                    _ = ingest(peer, source.camera.subscribe(), camera_format, rx) => {}
                }
            });
        }
        if camera_caps.watch {
            let track = Arc::new(TrackLocalStaticRTP::new(
                vp8(),
                "camera".into(),
                "camera".into(),
            ));
            let transceiver = peer
                .add_transceiver_from_track(
                    track.clone(),
                    Some(transceiver_init(RTCRtpTransceiverDirection::Sendonly)),
                )
                .await?;
            let sender = transceiver.sender().await;
            screen.camera_send = Some(transceiver);
            tokio::spawn(async move {
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => {}
                    _ = forward(camera_watches.clone(), &sender, &track) => {}
                    _ = feedback(camera_watches, &sender) => {}
                }
            });
        }
        Ok((screen, incoming, camera_incoming, audio_incoming))
    }

    pub(in super::super) async fn capabilities(&self) -> ScreenCapabilities {
        if self.receive.is_none()
            && self.send.is_none()
            && self.camera_receive.is_none()
            && self.camera_send.is_none()
        {
            return ScreenCapabilities::default();
        }
        let Some(peer) = self.peer.upgrade() else {
            return ScreenCapabilities::default();
        };
        let Some(answer) = peer.current_remote_description().await else {
            return ScreenCapabilities::default();
        };
        let negotiated = self
            .negotiated
            .get_or_init(|| async {
                let sdp = answer.unmarshal().ok();
                let publish = negotiated_format(
                    sdp.as_ref(),
                    self.receive.as_deref(),
                    RTCRtpTransceiverDirection::Recvonly,
                    Direction::SendOnly,
                    SCREEN_SHARE_RTP_EXTENSION,
                );
                let watch = negotiated_format(
                    sdp.as_ref(),
                    self.send.as_deref(),
                    RTCRtpTransceiverDirection::Sendonly,
                    Direction::RecvOnly,
                    SCREEN_SHARE_RTP_EXTENSION,
                );
                let camera_publish = negotiated_format(
                    sdp.as_ref(),
                    self.camera_receive.as_deref(),
                    RTCRtpTransceiverDirection::Recvonly,
                    Direction::SendOnly,
                    CAMERA_RTP_EXTENSION,
                );
                let camera_watch = negotiated_format(
                    sdp.as_ref(),
                    self.camera_send.as_deref(),
                    RTCRtpTransceiverDirection::Sendonly,
                    Direction::RecvOnly,
                    CAMERA_RTP_EXTENSION,
                );
                let audio = self.audio
                    && (self.audio_receive.is_some() || self.audio_send.is_some())
                    && self.audio_receive.as_deref().is_none_or(|transceiver| {
                        negotiated_audio(
                            sdp.as_ref(),
                            transceiver,
                            RTCRtpTransceiverDirection::Recvonly,
                        )
                    })
                    && self.audio_send.as_deref().is_none_or(|transceiver| {
                        negotiated_audio(
                            sdp.as_ref(),
                            transceiver,
                            RTCRtpTransceiverDirection::Sendonly,
                        )
                    });
                self.publish.send_replace(publish);
                self.camera_publish.send_replace(camera_publish);
                self.source.screen_audio.store(audio, Ordering::Release);
                if let Some(share) = self.source.screen.borrow().clone() {
                    share.audio.store(audio, Ordering::Release);
                }
                Negotiated {
                    publish,
                    watch,
                    camera_publish,
                    camera_watch,
                    audio,
                }
            })
            .await;
        ScreenCapabilities {
            publish: negotiated.publish.is_some(),
            watch: negotiated.watch.is_some(),
            audio: negotiated.audio,
        }
    }

    pub(in super::super) async fn camera_capabilities(&self) -> CameraCapabilities {
        let _ = self.capabilities().await;
        let Some(negotiated) = self.negotiated.get() else {
            return CameraCapabilities::default();
        };
        CameraCapabilities {
            publish: negotiated.camera_publish.is_some(),
            watch: negotiated.camera_watch.is_some(),
        }
    }

    pub(in super::super) fn watch(&self, share: Option<Arc<Share>>) {
        set_watch(
            &self.watching,
            self.negotiated.get().and_then(|caps| caps.watch),
            share.map(|share| share as Arc<dyn VideoStream>),
        );
    }

    pub(in super::super) fn watch_camera(&self, camera: Option<Arc<CameraShare>>) {
        set_watch(
            &self.camera_watching,
            self.negotiated.get().and_then(|caps| caps.camera_watch),
            camera.map(|camera| camera as Arc<dyn VideoStream>),
        );
    }
}

fn set_watch(
    sender: &watch::Sender<Option<Arc<Watch>>>,
    format: Option<Format>,
    stream: Option<Arc<dyn VideoStream>>,
) {
    sender.send_if_modified(|current| {
        if let (Some(current), Some(stream)) = (current.as_ref(), stream.as_ref())
            && current.stream.id() == stream.id()
        {
            return false;
        }
        if let Some(old) = current.take() {
            old.stopped.cancel();
        }
        *current = stream
            .filter(|stream| !stream.stopped().is_cancelled())
            .and_then(|stream| {
                let format = format?;
                Some(Arc::new(Watch::new(stream, format.extension)))
            });
        true
    });
}

fn negotiated_format(
    sdp: Option<&SessionDescription>,
    transceiver: Option<&RTCRtpTransceiver>,
    local_direction: RTCRtpTransceiverDirection,
    remote_direction: Direction,
    extension_uri: &str,
) -> Option<Format> {
    let sdp = sdp?;
    let transceiver = transceiver?;
    if transceiver.current_direction() != local_direction {
        return None;
    }
    let mid = transceiver.mid()?;
    let media = sdp.media_descriptions.iter().find(|media| {
        media.media_name.media == "video"
            && media.media_name.port.value != 0
            && media.attribute("mid").flatten() == Some(mid.as_str())
    })?;
    let payload_type = vp8_payload_type(media)?;
    let extension = media
        .attributes
        .iter()
        .chain(&sdp.attributes)
        .filter(|attr| attr.key == "extmap")
        .filter_map(|attr| ExtMap::unmarshal(&mut attr.to_string().as_bytes()).ok())
        .find(|ext| {
            ext.uri
                .as_ref()
                .is_some_and(|uri| uri.as_str() == extension_uri)
        })?;
    if !matches!(
        extension.direction,
        Direction::Unspecified | Direction::SendRecv
    ) && extension.direction != remote_direction
    {
        return None;
    }
    Some(Format {
        extension: extension.value as u8,
        payload_type,
    })
}

fn negotiated_audio(
    sdp: Option<&SessionDescription>,
    transceiver: &RTCRtpTransceiver,
    local_direction: RTCRtpTransceiverDirection,
) -> bool {
    let Some(sdp) = sdp else {
        return false;
    };
    if transceiver.current_direction() != local_direction {
        return false;
    }
    let Some(mid) = transceiver.mid() else {
        return false;
    };
    sdp.media_descriptions.iter().any(|media| {
        media.media_name.media == "audio"
            && media.media_name.port.value != 0
            && media.attribute("mid").flatten() == Some(mid.as_str())
            && audio_media_supports_opus(media)
    })
}

fn audio_media_supports_opus(media: &MediaDescription) -> bool {
    if media.attributes.iter().any(|attr| attr.key == "inactive") {
        return false;
    }
    media
        .attributes
        .iter()
        .filter(|attr| attr.key == "rtpmap")
        .filter_map(|attr| attr.value.as_deref())
        .any(|value| {
            value.split_once(' ').is_some_and(|(_, codec)| {
                codec.eq_ignore_ascii_case("opus/48000/2")
                    || codec.eq_ignore_ascii_case("opus/48000/1")
            })
        })
}

fn vp8_payload_type(media: &MediaDescription) -> Option<u8> {
    media
        .attributes
        .iter()
        .filter(|attr| attr.key == "rtpmap")
        .find_map(|attr| {
            let (pt, codec) = attr.value.as_deref()?.split_once(' ')?;
            if codec.eq_ignore_ascii_case("VP8/90000")
                && media.media_name.formats.iter().any(|fmt| fmt == pt)
            {
                pt.parse().ok()
            } else {
                None
            }
        })
}

pub(super) fn normalize_rejected_video(
    answer: &mut RTCSessionDescription,
    transceivers: &[Arc<RTCRtpTransceiver>],
) -> webrtc::error::Result<()> {
    if !transceivers
        .iter()
        .any(|transceiver| transceiver.kind() == RTPCodecType::Video)
    {
        return Ok(());
    }
    let is_offered_video = |media: &MediaDescription| {
        media.media_name.media == "video"
            && media.attribute("mid").flatten().is_some_and(|mid| {
                transceivers.iter().any(|transceiver| {
                    transceiver.kind() == RTPCodecType::Video
                        && transceiver.mid().is_some_and(|offered| offered == mid)
                })
            })
    };
    let mut sdp = answer.unmarshal()?;
    let fallback = sdp
        .media_descriptions
        .iter()
        .filter(|media| is_offered_video(media) && media.media_name.port.value != 0)
        .find_map(vp8_payload_type)
        .unwrap_or(VP8_PAYLOAD_TYPE);
    let mut changed = false;
    for media in &mut sdp.media_descriptions {
        if !is_offered_video(media)
            || (media.media_name.port.value != 0 && vp8_payload_type(media).is_some())
        {
            continue;
        }
        // webrtc 0.14 reads video codecs from the first video m-line only and
        // binds local tracks even on rejected sections. Keep the section
        // inactive but give its codec parser/binder a usable VP8 entry.
        media.media_name.port.value = 0;
        media.media_name.formats = vec![fallback.to_string()];
        media.attributes.retain(|attr| {
            !matches!(
                attr.key.as_str(),
                "rtpmap"
                    | "fmtp"
                    | "rtcp-fb"
                    | "extmap"
                    | "sendrecv"
                    | "sendonly"
                    | "recvonly"
                    | "inactive"
            )
        });
        media.attributes.push(Attribute {
            key: "rtpmap".into(),
            value: Some(format!("{fallback} VP8/90000")),
        });
        media.attributes.push(Attribute {
            key: "inactive".into(),
            value: None,
        });
        changed = true;
    }
    if changed {
        answer.sdp = sdp.marshal();
    }
    Ok(())
}

async fn ingest_audio(source: &Source, mut incoming: mpsc::Receiver<Arc<TrackRemote>>) {
    let mut shares = source.screen.subscribe();
    let mut share = shares.borrow_and_update().clone();
    let mut track: Option<Arc<TrackRemote>> = None;
    let mut budget = IngressBudget::new();
    loop {
        tokio::select! {
            biased;
            changed = shares.changed() => {
                if changed.is_err() {
                    return;
                }
                share = shares.borrow_and_update().clone();
            }
            next = incoming.recv(), if track.is_none() => match next {
                Some(next) => track = Some(next),
                None => return,
            },
            result = async {
                track.as_ref().expect("incoming audio track").read_rtp().await
            }, if track.is_some() => {
                match result {
                    Ok((packet, _)) => {
                        if packet.payload.is_empty() {
                            continue;
                        }
                        if !budget.take(packet.marshal_size(), Instant::now()) {
                            sleep(Duration::from_millis(1)).await;
                            continue;
                        }
                        if let Some(share) = &share
                            && !share.stopped.is_cancelled()
                        {
                            share.audio.store(true, Ordering::Release);
                            let _ = share.audio_packets.send(packet);
                        }
                    }
                    Err(_) => {
                        track = None;
                    }
                }
            }
        }
    }
}

async fn forward_audio(
    mut watches: watch::Receiver<Option<Arc<Watch>>>,
    sender: &RTCRtpSender,
    track: &TrackLocalStaticRTP,
) {
    sender.wait_for_send().await;
    let mut timeline = super::Timeline::default();
    loop {
        let watch = watches.borrow_and_update().clone();
        if let Some(watch) = watch {
            tokio::select! {
                biased;
                _ = watch.stopped.cancelled() => {}
                _ = watch.stream.stopped().cancelled() => {}
                _ = relay_audio(&watch, track, &mut timeline) => {}
            }
        }
        if watches.changed().await.is_err() {
            return;
        }
    }
}

async fn relay_audio(watch: &Watch, track: &TrackLocalStaticRTP, timeline: &mut super::Timeline) {
    let Some(audio) = watch.stream.audio_packets() else {
        return;
    };
    let mut incoming = audio.subscribe();
    let mut started = false;
    loop {
        match incoming.recv().await {
            Ok(mut packet) => {
                if started {
                    if !timeline.map_packet(&mut packet) {
                        continue;
                    }
                } else {
                    timeline.start_source(&mut packet);
                    started = true;
                }
                packet.header.version = 2;
                // Audio has no end-to-end RTP extensions; do not leak hop-by-hop ones.
                packet.header.extension = false;
                packet.header.extension_profile = 0;
                packet.header.extensions.clear();
                packet.header.extensions_padding = 0;
                match timeout(WRITE_TIMEOUT, track.write_rtp(&packet)).await {
                    Ok(Ok(bytes)) if bytes > 0 => {}
                    // Drop stalled or transiently failed frames; keeping the loop
                    // alive lets the relay recover without waiting for a rewatch.
                    Ok(Ok(_)) | Ok(Err(_)) | Err(_) => {}
                }
            }
            Err(broadcast::error::RecvError::Lagged(_)) => {
                if let Some(audio) = watch.stream.audio_packets() {
                    incoming = audio.subscribe();
                } else {
                    return;
                }
            }
            Err(broadcast::error::RecvError::Closed) => return,
        }
    }
}

async fn ingest<T: VideoStream + 'static>(
    peer: Weak<RTCPeerConnection>,
    mut streams: watch::Receiver<Option<Arc<T>>>,
    mut format: watch::Receiver<Option<Format>>,
    mut incoming: mpsc::Receiver<Arc<TrackRemote>>,
) {
    let format = match format.wait_for(Option::is_some).await {
        Ok(format) => format.expect("negotiated format"),
        Err(_) => return,
    };
    let mut share = streams
        .borrow_and_update()
        .clone()
        .map(|stream| stream as Arc<dyn VideoStream>);
    let mut track: Option<Arc<TrackRemote>> = None;
    let mut track_ended = false;
    let mut pending_pli = false;
    let mut next_pli = Instant::now();
    let mut deadline = Instant::now() + VIDEO_IDLE;
    let mut budget = IngressBudget::new();
    let mut buffer = [0; PACKET_BUFFER];
    loop {
        let active = share
            .as_ref()
            .filter(|share| !share.stopped().is_cancelled());
        tokio::select! {
            biased;
            changed = streams.changed() => {
                if changed.is_err() { return; }
                share = streams
                    .borrow_and_update()
                    .clone()
                    .map(|stream| stream as Arc<dyn VideoStream>);
                pending_pli = false;
                deadline = Instant::now() + VIDEO_IDLE;
                if track_ended && let Some(share) = &share {
                    share.stop();
                }
            }
            next = incoming.recv(), if track.is_none() && !track_ended => {
                track = next;
                track_ended = track.is_none();
            }
            _ = sleep_until(deadline), if active.is_some() => {
                if let Some(share) = active { share.stop(); }
            }
            _ = async { active.expect("active share").keyframe().notified().await }, if active.is_some() && !pending_pli => {
                pending_pli = true;
            }
            _ = sleep_until(next_pli), if active.is_some() && pending_pli && track.is_some() => {
                let share = active.expect("active share");
                let Some(peer) = peer.upgrade() else { return };
                let pli: Box<dyn webrtc::rtcp::packet::Packet + Send + Sync> = Box::new(PictureLossIndication {
                    sender_ssrc: 0,
                    media_ssrc: track.as_ref().expect("incoming track").ssrc(),
                });
                let packets = [pli];
                tokio::select! {
                    biased;
                    _ = share.stopped().cancelled() => {}
                    _ = timeout(WRITE_TIMEOUT, peer.write_rtcp(&packets)) => {}
                }
                pending_pli = false;
                next_pli = Instant::now() + PLI_INTERVAL;
            }
            result = async { track.as_ref().expect("incoming track").read(&mut buffer).await }, if track.is_some() => {
                let mut packet = match result {
                    Ok((packet, _)) => packet,
                    Err(webrtc::error::Error::ErrCodecNotFound) => {
                        sleep(Duration::from_millis(1)).await;
                        continue;
                    }
                    Err(_) => {
                        track = None;
                        track_ended = true;
                        if let Some(share) = active { share.stop(); }
                        continue;
                    }
                };
                if !budget.take(packet.marshal_size(), Instant::now()) {
                    // Don't let a continuously readable flood monopolize the media runtime.
                    sleep(Duration::from_millis(1)).await;
                    continue;
                }
                let Some(share) = active else { continue };
                if packet.header.payload_type != format.payload_type
                    || packet.payload.is_empty()
                    || !packet.header.get_extension(format.extension)
                        .is_some_and(|id| id.as_ref() == share.id().as_bytes())
                    || share.stopped().is_cancelled()
                {
                    continue;
                }
                packet.header = Header {
                    sequence_number: packet.header.sequence_number,
                    timestamp: packet.header.timestamp,
                    marker: packet.header.marker,
                    ..Default::default()
                };
                deadline = Instant::now() + VIDEO_IDLE;
                let _ = share.packets().send(packet);
            }
        }
    }
}

struct IngressBudget {
    bytes: f64,
    packets: f64,
    updated: Instant,
}

impl IngressBudget {
    const BYTES_BURST: f64 = 256.0 * 1024.0;
    const PACKETS_BURST: f64 = 256.0;

    fn new() -> Self {
        Self {
            bytes: Self::BYTES_BURST,
            packets: Self::PACKETS_BURST,
            updated: Instant::now(),
        }
    }

    fn take(&mut self, bytes: usize, now: Instant) -> bool {
        let elapsed = (now - self.updated).as_secs_f64();
        self.updated = now;
        self.bytes = (self.bytes + 500_000.0 * elapsed).min(Self::BYTES_BURST);
        self.packets = (self.packets + 700.0 * elapsed).min(Self::PACKETS_BURST);
        let bytes = bytes as f64;
        if self.bytes < bytes || self.packets < 1.0 {
            return false;
        }
        self.bytes -= bytes;
        self.packets -= 1.0;
        true
    }
}

async fn feedback(watches: watch::Receiver<Option<Arc<Watch>>>, sender: &RTCRtpSender) {
    sender.wait_for_send().await;
    let ssrc = sender
        .get_parameters()
        .await
        .encodings
        .first()
        .map(|encoding| encoding.ssrc);
    let mut viewer = ViewerFeedback::default();
    while let Ok((packets, _)) = sender.read_rtcp().await {
        if let Some(watch) = watches.borrow().as_ref()
            && !watch.stopped.is_cancelled()
            && !watch.stream.stopped().is_cancelled()
        {
            viewer.observe(watch, ssrc, &packets, Instant::now());
        }
    }
    // An RTCP reader failure must not stop an otherwise working RTP sender.
    std::future::pending::<()>().await;
}

#[derive(Default)]
struct ViewerFeedback {
    last_sequence: Option<u32>,
    quality_sequence: Option<u32>,
    share_id: Option<uuid::Uuid>,
    lossy: bool,
}

impl ViewerFeedback {
    fn observe(
        &mut self,
        watch: &Watch,
        ssrc: Option<u32>,
        packets: &[Box<dyn RtcpPacket + Send + Sync>],
        now: Instant,
    ) {
        if self.share_id != Some(watch.stream.id()) {
            self.share_id = Some(watch.stream.id());
            self.lossy = false;
            self.quality_sequence = None;
        }
        let paused = watch.pause_video.borrow().is_some_and(|until| until > now);
        let mut keyframe = false;
        for packet in packets {
            let packet = packet.as_any();
            keyframe |= packet.is::<PictureLossIndication>() || packet.is::<FullIntraRequest>();
            if let Some(ssrc) = ssrc
                && let Some(report) = packet.downcast_ref::<ReceiverReport>()
            {
                for block in &report.reports {
                    if block.ssrc == ssrc
                        && self.quality_sequence.is_none_or(|last| {
                            let distance = block.last_sequence_number.wrapping_sub(last);
                            distance != 0 && distance < 0x8000_0000
                        })
                    {
                        self.quality_sequence = Some(block.last_sequence_number);
                        watch.stream.update_viewer_quality(
                            watch.id,
                            block.fraction_lost,
                            block.jitter,
                        );
                    }
                }
                if report
                    .reports
                    .iter()
                    .any(|block| self.congested(ssrc, block, paused))
                {
                    // This downlink's video is expendable; its audio and other viewers are not.
                    watch.pause_video.send_replace(Some(now + VIEWER_PAUSE));
                    return;
                }
            }
        }
        if keyframe && !paused {
            watch.loss.notify_one();
        }
    }

    fn congested(&mut self, ssrc: u32, block: &ReceptionReport, paused: bool) -> bool {
        let sequence = block.last_sequence_number;
        if block.ssrc != ssrc
            || self.last_sequence.is_some_and(|last| {
                let distance = sequence.wrapping_sub(last);
                distance == 0 || distance >= 0x8000_0000
            })
        {
            return false;
        }
        self.last_sequence = Some(sequence);
        if paused {
            return false;
        }
        // Pause on severe loss (12.5%) or two intervals with about 5% loss.
        let lossy = block.fraction_lost >= 13;
        let severe = block.fraction_lost >= 32;
        let congested = severe || (self.lossy && lossy);
        self.lossy = lossy && !congested;
        congested
    }
}

async fn forward(
    mut watches: watch::Receiver<Option<Arc<Watch>>>,
    sender: &RTCRtpSender,
    track: &TrackLocalStaticRTP,
) {
    sender.wait_for_send().await;
    let mut timeline = Timeline::default();
    loop {
        let watch = watches.borrow_and_update().clone();
        if let Some(watch) = watch {
            tokio::select! {
                biased;
                _ = watch.stopped.cancelled() => {}
                _ = watch.stream.stopped().cancelled() => {}
                _ = relay_watch(&watch, track, &mut timeline) => {}
            }
        }
        if watches.changed().await.is_err() {
            return;
        }
    }
}

async fn relay_watch(watch: &Watch, track: &TrackLocalStaticRTP, timeline: &mut Timeline) {
    let mut incoming = watch.stream.packets().subscribe();
    let mut gate = FrameGate::default();
    let mut reorder = Reorder::new(VIDEO_REORDER_DELAY, VIDEO_REORDER_CAPACITY);
    let mut origin = None;
    let mut outgoing = Packet {
        header: Header {
            version: 2,
            ..Default::default()
        },
        ..Default::default()
    };
    if watch.extension > 14 {
        outgoing.header.extension = true;
        outgoing.header.extension_profile = EXTENSION_PROFILE_TWO_BYTE;
    }
    if outgoing
        .header
        .set_extension(
            watch.extension,
            Bytes::copy_from_slice(watch.stream.id().as_bytes()),
        )
        .is_err()
    {
        return;
    }
    let mut pauses = watch.pause_video.subscribe();
    let mut last_pause = None;
    let mut request_keyframe = true;
    'relay: loop {
        let pause = *pauses.borrow_and_update();
        if let Some(until) = pause
            && pause != last_pause
        {
            last_pause = pause;
            sleep_until(until).await;
            // Discard dependent frames queued during the pause, rather than sending a catch-up burst.
            incoming = watch.stream.packets().subscribe();
            gate.lagged();
            reorder.reset();
            request_keyframe = true;
            continue;
        }
        if std::mem::take(&mut request_keyframe) {
            watch.stream.keyframe().notify_one();
        }
        let wait = reorder.deadline();
        let ready = tokio::select! {
            biased;
            _ = pauses.changed() => { reorder.reset(); continue; }
            _ = watch.loss.notified() => {
                reorder.reset();
                gate.recover();
                watch.stream.keyframe().notify_one();
                continue;
            }
            _ = async {
                match wait {
                    Some(deadline) => sleep_until(tokio::time::Instant::from_std(deadline)).await,
                    None => std::future::pending().await,
                }
            }, if wait.is_some() => {
                reorder.expire(std::time::Instant::now()).unwrap_or_default()
            },
            result = incoming.recv() => match result {
                Ok(packet) => {
                    let sequence = packet.header.sequence_number;
                    match reorder.push(sequence, packet, std::time::Instant::now()) {
                        Pushed::Ready(packets) => packets,
                        Pushed::Buffered | Pushed::Duplicate => continue,
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    reorder.reset();
                    gate.lagged();
                    watch.stream.keyframe().notify_one();
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
        };
        for packet in ready {
            let (forward, lost) = if watch.stream.e2ee() {
                (true, false)
            } else {
                gate.accept(&packet)
            };
            if lost {
                watch.stream.keyframe().notify_one();
            }
            if !forward {
                continue;
            }
            let stamp = packet.header.timestamp;
            let (input, output) = *origin.get_or_insert_with(|| {
                // Leave a frame interval when a new source takes over the negotiated SSRC.
                (
                    stamp,
                    timeline
                        .timestamp
                        .map_or(stamp, |last| last.wrapping_add(6000)),
                )
            });
            let timestamp = output.wrapping_add(stamp.wrapping_sub(input));
            outgoing.header.sequence_number = timeline.sequence;
            outgoing.header.timestamp = timestamp;
            outgoing.header.marker = packet.header.marker;
            outgoing.payload = packet.payload;
            // Never reuse a sequence number if cancellation races a datagram write.
            if watch.stopped.is_cancelled() || watch.stream.stopped().is_cancelled() {
                return;
            }
            timeline.sequence = timeline.sequence.wrapping_add(1);
            timeline.timestamp = Some(timestamp);
            let written = tokio::select! {
                biased;
                _ = pauses.changed() => { reorder.reset(); continue 'relay; }
                written = timeout(WRITE_TIMEOUT, track.write_rtp(&outgoing)) => written,
            };
            if !matches!(written, Ok(Ok(n)) if n > 0) {
                gate.recover();
                reorder.reset();
                watch.stream.keyframe().notify_one();
                continue 'relay;
            }
        }
    }
}

#[derive(Default)]
struct Timeline {
    sequence: u16,
    timestamp: Option<u32>,
}

#[derive(Default)]
struct FrameGate {
    last_sequence: Option<u16>,
    synced: bool,
}

impl FrameGate {
    fn lagged(&mut self) {
        self.recover();
        self.last_sequence = None;
    }

    fn recover(&mut self) {
        self.synced = false;
    }

    fn accept(&mut self, packet: &Packet) -> (bool, bool) {
        let sequence = packet.header.sequence_number;
        let distance = self
            .last_sequence
            .map_or(1, |last| sequence.wrapping_sub(last));
        if distance == 0 || distance >= 0x8000 {
            return (false, false);
        }
        self.last_sequence = Some(sequence);
        let lost = self.synced && distance > 1;
        if distance > 1 {
            self.recover();
        }
        self.synced |= vp8_keyframe_start(&packet.payload);
        (self.synced, lost && !self.synced)
    }
}

fn vp8_keyframe_start(payload: &[u8]) -> bool {
    let Some(&descriptor) = payload.first() else {
        return false;
    };
    if descriptor & 0x1f != 0x10 {
        return false;
    }
    let mut offset = 1;
    if descriptor & 0x80 != 0 {
        let Some(&extension) = payload.get(offset) else {
            return false;
        };
        offset += 1;
        if extension & 0x80 != 0 {
            let Some(&picture_id) = payload.get(offset) else {
                return false;
            };
            offset += if picture_id & 0x80 == 0 { 1 } else { 2 };
        }
        offset += usize::from(extension & 0x40 != 0) + usize::from(extension & 0x30 != 0);
    }
    payload
        .get(offset)
        .is_some_and(|frame_tag| frame_tag & 1 == 0)
}

#[cfg(test)]
mod tests;
