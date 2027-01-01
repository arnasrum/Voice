//! Publishing side of a screen share: capture frames, encode VP8, packetize
//! into RTP (with the share-id header extension), and honor keyframe requests.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use bytes::Bytes;
use tokio::{
    sync::{Notify, mpsc, watch},
    time::{Instant, sleep_until, timeout},
};
use uuid::Uuid;
use webrtc::{
    rtcp::{
        payload_feedbacks::{
            full_intra_request::FullIntraRequest, picture_loss_indication::PictureLossIndication,
        },
        receiver_report::ReceiverReport,
    },
    rtp::{
        codecs::vp8::Vp8Payloader,
        header::{EXTENSION_PROFILE_TWO_BYTE, Header},
        packet::Packet,
        packetizer::Payloader,
    },
    rtp_transceiver::{
        RTCRtpTransceiver, rtp_sender::RTCRtpSender,
        rtp_transceiver_direction::RTCRtpTransceiverDirection,
    },
    track::track_local::{
        TrackLocalWriter, track_local_static_rtp::TrackLocalStaticRTP,
        track_local_static_sample::TrackLocalStaticSample,
    },
    util::MarshalSize,
};

use super::{
    PublisherControl, ShareTarget,
    encode::{CLOCK_RATE, Vp8Encoder},
    rate::{CongestionControl, Pacer, Rate},
};
use crate::{
    audio::ReferenceTap,
    screen_capture::{
        self, BgraFrame, CaptureEvent, KEEPALIVE, SOURCE_CHECK, ScreenSource,
        frame_interval as frame_duration,
    },
};

const MTU: usize = 1160;
// IPv6 + UDP + SRTP authentication tag; RTP headers are counted separately.
const WIRE_OVERHEAD: usize = 64;
const WRITE_TIMEOUT: Duration = Duration::from_millis(250);

pub(crate) struct PublishAudio {
    pub(super) track: Arc<TrackLocalStaticSample>,
    pub(super) sender: Arc<RTCRtpSender>,
    pub(super) transceiver: Arc<RTCRtpTransceiver>,
}

pub(crate) struct PublishMedia {
    pub(super) track: Arc<TrackLocalStaticRTP>,
    pub(super) sender: Arc<RTCRtpSender>,
    pub(super) audio: Option<PublishAudio>,
    pub(super) reference: ReferenceTap,
    pub(super) e2ee: Option<Arc<crate::voice::e2ee::E2ee>>,
}

impl PublishMedia {
    pub(crate) fn new(
        track: Arc<TrackLocalStaticRTP>,
        sender: Arc<RTCRtpSender>,
        reference: ReferenceTap,
        e2ee: Option<Arc<crate::voice::e2ee::E2ee>>,
    ) -> Self {
        Self {
            track,
            sender,
            audio: None,
            reference,
            e2ee,
        }
    }

    pub(crate) fn with_audio(
        mut self,
        track: Arc<TrackLocalStaticSample>,
        sender: Arc<RTCRtpSender>,
        transceiver: Arc<RTCRtpTransceiver>,
    ) -> Self {
        self.audio = Some(PublishAudio {
            track,
            sender,
            transceiver,
        });
        self
    }
}

pub(crate) struct Backend {
    media: Arc<PublishMedia>,
}

impl Backend {
    pub(crate) fn new(media: Arc<PublishMedia>) -> Self {
        Self { media }
    }
}

impl super::PublisherBackend for Backend {
    fn start(
        &self,
        format: PublishFormat,
        share: Uuid,
        target: ShareTarget,
        viewer_loss: watch::Receiver<u8>,
        finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
    ) -> Box<dyn super::PublisherControl> {
        Box::new(start(
            Arc::clone(&self.media),
            format,
            share,
            target,
            viewer_loss,
            finished,
        ))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PublishFormat {
    pub(crate) payload_type: u8,
    pub(crate) extension: u8,
}

pub(super) struct Publisher {
    stop: watch::Sender<bool>,
}

impl PublisherControl for Publisher {
    fn stop(&self) {
        let _ = self.stop.send(true);
    }
}

impl Drop for Publisher {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
    }
}

pub(super) fn start(
    media: Arc<PublishMedia>,
    format: PublishFormat,
    share: Uuid,
    target: ShareTarget,
    viewer_loss: watch::Receiver<u8>,
    finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
) -> Publisher {
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(async move {
        let reason = run(media, format, share, target, viewer_loss, stop_rx).await;
        let _ = finished.send((share, reason));
    });
    Publisher { stop: stop_tx }
}

async fn wait_stop(stop: &mut watch::Receiver<bool>) {
    if *stop.borrow_and_update() {
        return;
    }
    loop {
        if stop.changed().await.is_err() || *stop.borrow() {
            return;
        }
    }
}

async fn run(
    media: Arc<PublishMedia>,
    format: PublishFormat,
    share: Uuid,
    target: ShareTarget,
    mut viewer_loss: watch::Receiver<u8>,
    mut stop: watch::Receiver<bool>,
) -> Option<String> {
    let mut congestion = CongestionControl::new(target.quality);
    if *viewer_loss.borrow_and_update() != 0 {
        congestion.observe_viewer(*viewer_loss.borrow());
    }
    let (rates, mut rate) = watch::channel(congestion.rate());
    let source = target.source;
    tokio::select! {
        biased;
        _ = wait_stop(&mut stop) => return None,
        _ = media.sender.wait_for_send() => {}
    }
    let audio_negotiated = media.audio.as_ref().is_some_and(|audio| {
        audio.transceiver.current_direction() == RTCRtpTransceiverDirection::Sendonly
    });
    let mut capture = tokio::select! {
        biased;
        _ = wait_stop(&mut stop) => return None,
        capture = screen_capture::start(source.clone(), target.quality, audio_negotiated) => {
            match capture {
                Ok(capture) => capture,
                Err(error) => return Some(error),
            }
        },
    };
    let audio_task = match (
        capture.audio.take(),
        audio_negotiated.then(|| media.audio.as_ref()).flatten(),
    ) {
        (Some(input), Some(audio)) => {
            let track = Arc::clone(&audio.track);
            let sender = Arc::clone(&audio.sender);
            let audio_stop = stop.clone();
            let reference = media.reference.clone();
            let e2ee = media.e2ee.clone();
            Some(tokio::spawn(async move {
                super::audio::publish(input, track, sender, audio_stop, reference, e2ee).await;
            }))
        }
        _ => None,
    };
    let (width, height) = (capture.width, capture.height);
    let encoder = match Vp8Encoder::new(width, height, congestion.rate().kbps) {
        Ok(encoder) => Arc::new(Mutex::new(encoder)),
        Err(error) => {
            if let Some(task) = audio_task {
                task.abort();
            }
            return Some(error);
        }
    };
    let pli = Arc::new(Notify::new());
    let rtcp = {
        let sender = Arc::clone(&media.sender);
        let pli = Arc::clone(&pli);
        let updates = rates.clone();
        tokio::spawn(async move {
            let ssrc = sender
                .get_parameters()
                .await
                .encodings
                .first()
                .map(|encoding| encoding.ssrc);
            let mut viewer_open = true;
            loop {
                tokio::select! {
                    biased;
                    changed = viewer_loss.changed(), if viewer_open => {
                        if changed.is_err() {
                            viewer_open = false;
                        } else {
                            congestion.observe_viewer(*viewer_loss.borrow_and_update());
                        }
                    }
                    result = sender.read_rtcp() => {
                        let Ok((packets, _)) = result else { break };
                        for packet in packets {
                            let packet = packet.as_any();
                            if packet.is::<PictureLossIndication>() || packet.is::<FullIntraRequest>() {
                                pli.notify_one();
                            }
                            if let Some(ssrc) = ssrc
                                && let Some(report) = packet.downcast_ref::<ReceiverReport>()
                            {
                                for block in &report.reports {
                                    congestion.observe(ssrc, block);
                                }
                            }
                        }
                    }
                }
                let next = congestion.rate();
                updates.send_if_modified(|current| {
                    if *current == next {
                        return false;
                    }
                    *current = next;
                    true
                });
            }
        })
    };
    let reason = publish_loop(
        &media,
        format,
        share,
        source,
        &mut capture.events,
        encoder,
        pli,
        &mut rate,
        &mut stop,
    )
    .await;
    // Keep the last rate available if the RTCP task stops before the publisher.
    drop(rates);
    rtcp.abort();
    if let Some(task) = audio_task {
        task.abort();
    }
    reason
}

#[allow(clippy::too_many_arguments)]
async fn publish_loop(
    media: &PublishMedia,
    format: PublishFormat,
    share: Uuid,
    source: ScreenSource,
    events: &mut mpsc::Receiver<CaptureEvent>,
    encoder: Arc<Mutex<Vp8Encoder>>,
    pli: Arc<Notify>,
    rates: &mut watch::Receiver<Rate>,
    stop: &mut watch::Receiver<bool>,
) -> Option<String> {
    let clock = Instant::now();
    let mut pacer = Pacer::new(clock, rates.borrow().kbps);
    let mut payloader = Vp8Payloader::default();
    let mut rtp = RtpState::new(share, format);
    let mut last_frame: Option<Arc<BgraFrame>> = None;
    let mut dirty = false;
    let mut force_keyframe = true;
    let mut last_attempt = None;
    let mut last_sent = clock;
    let mut next_source_check = clock + SOURCE_CHECK;
    loop {
        if *stop.borrow() {
            return None;
        }
        let now = Instant::now();
        if source.is_window() && now >= next_source_check {
            next_source_check = now + SOURCE_CHECK;
            let exists = tokio::select! {
                biased;
                _ = wait_stop(stop) => return None,
                exists = screen_capture::source_exists(&source.id) => exists,
            };
            if !exists {
                return Some("The shared window was closed.".into());
            }
        }
        let rate = *rates.borrow_and_update();
        let next_attempt = last_frame.as_ref().map(|_| {
            let due = if dirty || force_keyframe {
                now
            } else {
                last_sent + KEEPALIVE
            };
            last_attempt.map_or(due, |last| due.max(last + frame_duration(rate.fps)))
        });
        if next_attempt.is_some_and(|deadline| now >= deadline) {
            let frame = Arc::clone(last_frame.as_ref().unwrap());
            let force = force_keyframe;
            let pts = ((now - clock).as_nanos() * u128::from(CLOCK_RATE) / 1_000_000_000) as i64;
            force_keyframe = false;
            last_attempt = Some(now);
            let enc = Arc::clone(&encoder);
            let encode = tokio::task::spawn_blocking(move || {
                let mut guard = enc
                    .lock()
                    .map_err(|_| "The screen encoder stopped.".to_owned())?;
                guard.encode(&frame, rate, pts, force)
            });
            let result = tokio::select! {
                biased;
                _ = wait_stop(stop) => return None,
                result = encode => result,
            };
            let mut encoded = match result {
                Ok(Ok(encoded)) => encoded,
                Ok(Err(error)) => return Some(error),
                Err(_) => return Some("Could not encode the screen share.".into()),
            };
            if let Some(e2ee) = &media.e2ee {
                match e2ee.encrypt_frame(&encoded) {
                    Some(encrypted) => encoded = Bytes::from(encrypted),
                    None => {
                        force_keyframe = force;
                        continue;
                    }
                }
            }
            dirty = false;
            if encoded.is_empty() {
                // A skipped duplicate must not suppress PLI or a static share's keepalive.
                force_keyframe = force || now >= last_sent + KEEPALIVE;
                continue;
            }
            let packets = rtp.packets(&mut payloader, &encoded, pts as u32);
            if packets.is_empty() {
                force_keyframe = true;
                continue;
            }
            for packet in packets {
                let wire_bytes = packet.marshal_size() + WIRE_OVERHEAD;
                loop {
                    let kbps = rates.borrow_and_update().kbps;
                    let Some(deadline) = pacer.reserve(wire_bytes, Instant::now(), kbps) else {
                        break;
                    };
                    tokio::select! {
                        biased;
                        _ = wait_stop(stop) => return None,
                        _ = rates.changed() => {}
                        _ = sleep_until(deadline) => {}
                    }
                }
                let write = media.track.write_rtp(&packet);
                let sent = tokio::select! {
                    biased;
                    _ = wait_stop(stop) => return None,
                    sent = timeout(WRITE_TIMEOUT, write) => sent,
                };
                if !matches!(sent, Ok(Ok(n)) if n > 0) {
                    return Some("The screen share media connection was interrupted.".into());
                }
            }
            last_sent = Instant::now();
            continue;
        }
        let next_check = source.is_window().then_some(next_source_check);
        let deadline = match (next_attempt, next_check) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        tokio::select! {
            biased;
            _ = wait_stop(stop) => return None,
            _ = rates.changed() => {}
            _ = pli.notified() => force_keyframe = true,
            event = events.recv() => match event {
                Some(CaptureEvent::Frame(frame)) => {
                    last_frame = Some(Arc::new(frame));
                    dirty = true;
                    // Keep only the newest frame if capture outran the encoder.
                    while let Ok(extra) = events.try_recv() {
                        match extra {
                            CaptureEvent::Frame(frame) => last_frame = Some(Arc::new(frame)),
                            CaptureEvent::Stopped(reason) => return reason,
                        }
                    }
                }
                Some(CaptureEvent::Stopped(reason)) => return reason,
                None => return None,
            },
            _ = async {
                match deadline {
                    Some(deadline) => sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
    }
}

struct RtpState {
    share: Bytes,
    format: PublishFormat,
    sequence: u16,
    timestamp: u32,
}

impl RtpState {
    fn new(share: Uuid, format: PublishFormat) -> Self {
        let bytes = share.as_bytes();
        Self {
            share: Bytes::copy_from_slice(bytes),
            format,
            sequence: u16::from_le_bytes([bytes[0], bytes[1]]),
            timestamp: u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]) & 0x7fff_ffff,
        }
    }

    fn packets(&mut self, payloader: &mut Vp8Payloader, encoded: &Bytes, pts: u32) -> Vec<Packet> {
        let Ok(payloads) = payloader.payload(MTU, encoded) else {
            return Vec::new();
        };
        let timestamp = self.timestamp.wrapping_add(pts);
        let last = payloads.len();
        let mut packets = Vec::with_capacity(last);
        for (index, payload) in payloads.into_iter().enumerate() {
            let mut header = Header {
                version: 2,
                sequence_number: self.sequence,
                timestamp,
                marker: index + 1 == last,
                payload_type: self.format.payload_type,
                ..Default::default()
            };
            if self.format.extension > 14 {
                header.extension = true;
                header.extension_profile = EXTENSION_PROFILE_TWO_BYTE;
            }
            if header
                .set_extension(self.format.extension, self.share.clone())
                .is_err()
            {
                return Vec::new();
            }
            self.sequence = self.sequence.wrapping_add(1);
            packets.push(Packet { header, payload });
        }
        packets
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use webrtc::rtp::header::EXTENSION_PROFILE_ONE_BYTE;

    #[test]
    fn packetizes_frames_with_share_extension_and_rtp_clock() {
        let share = Uuid::new_v4();
        let format = PublishFormat {
            payload_type: 96,
            extension: 3,
        };
        let mut rtp = RtpState::new(share, format);
        let start_seq = rtp.sequence;
        let start_ts = rtp.timestamp;
        let mut payloader = Vp8Payloader::default();
        let frame = Bytes::from(vec![0x10u8; 2500]);
        let packets = rtp.packets(&mut payloader, &frame, 0);
        assert_eq!(
            packets.len(),
            3,
            "2500 bytes split into MTU-bounded fragments"
        );
        assert_eq!(packets[0].header.sequence_number, start_seq);
        assert_eq!(packets[1].header.sequence_number, start_seq.wrapping_add(1));
        assert_eq!(packets[0].header.timestamp, start_ts);
        assert!(packets.iter().all(|p| p.header.timestamp == start_ts));
        assert!(!packets[0].header.marker && !packets[1].header.marker && packets[2].header.marker);
        assert_eq!(packets[0].payload[0], 0x10, "start-of-partition descriptor");
        assert_eq!(packets[1].payload[0], 0x00, "continuation descriptor");
        assert_eq!(packets[0].header.payload_type, 96);
        assert_eq!(
            packets[0].header.extension_profile,
            EXTENSION_PROFILE_ONE_BYTE
        );
        for packet in &packets {
            assert_eq!(
                packet.header.get_extension(3).as_deref(),
                Some(share.as_bytes().as_slice())
            );
        }
        let frame = Bytes::from_static(&[0x10, 0x01, 0x02]);
        let next = rtp.packets(&mut payloader, &frame, 3000);
        assert_eq!(next[0].header.timestamp, start_ts.wrapping_add(3000));
        assert_eq!(next[0].header.sequence_number, start_seq.wrapping_add(3));

        let slowed = rtp.packets(&mut payloader, &frame, 9000);
        assert_eq!(
            slowed[0].header.timestamp,
            next[0].header.timestamp.wrapping_add(6000)
        );

        let mut two_byte = RtpState::new(
            share,
            PublishFormat {
                payload_type: 96,
                extension: 20,
            },
        );
        let packet = &two_byte.packets(&mut payloader, &frame, 0)[0];
        assert!(packet.header.extension);
        assert_eq!(packet.header.extension_profile, EXTENSION_PROFILE_TWO_BYTE);
        assert_eq!(
            packet.header.get_extension(20).as_deref(),
            Some(share.as_bytes().as_slice())
        );
    }
}
