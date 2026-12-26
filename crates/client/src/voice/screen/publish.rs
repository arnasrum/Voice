//! Publishing side of a screen share: capture frames, encode VP8, packetize
//! into RTP (with the share-id header extension), and honor keyframe requests.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use bytes::Bytes;
use tokio::{
    sync::{Notify, mpsc, watch},
    time::{Instant, timeout},
};
use uuid::Uuid;
use webrtc::{
    rtcp::payload_feedbacks::{
        full_intra_request::FullIntraRequest, picture_loss_indication::PictureLossIndication,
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
};

use super::{PublisherControl, ShareTarget, encode::Vp8Encoder};
use crate::screen_capture::{
    self, BgraFrame, CaptureEvent, KEEPALIVE, SOURCE_CHECK, ScreenSource,
    frame_interval as frame_duration,
};

const MTU: usize = 1200;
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
}

impl PublishMedia {
    pub(crate) fn new(track: Arc<TrackLocalStaticRTP>, sender: Arc<RTCRtpSender>) -> Self {
        Self {
            track,
            sender,
            audio: None,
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
        finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
    ) -> Box<dyn super::PublisherControl> {
        Box::new(start(
            Arc::clone(&self.media),
            format,
            share,
            target,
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
    finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
) -> Publisher {
    let (stop_tx, stop_rx) = watch::channel(false);
    tokio::spawn(async move {
        let reason = run(media, format, share, target, stop_rx).await;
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
    mut stop: watch::Receiver<bool>,
) -> Option<String> {
    let fps = target.quality.fps();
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
            Some(tokio::spawn(async move {
                super::audio::publish(input, track, sender, audio_stop).await;
            }))
        }
        _ => None,
    };
    let (width, height) = (capture.width, capture.height);
    let encoder = match Vp8Encoder::new(width, height, fps) {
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
        tokio::spawn(async move {
            while let Ok((packets, _)) = sender.read_rtcp().await {
                if packets.iter().any(|packet| {
                    packet.as_any().is::<PictureLossIndication>()
                        || packet.as_any().is::<FullIntraRequest>()
                }) {
                    pli.notify_one();
                }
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
        fps,
        &mut stop,
    )
    .await;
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
    fps: u32,
    stop: &mut watch::Receiver<bool>,
) -> Option<String> {
    let frame_interval = frame_duration(fps);
    let mut payloader = Vp8Payloader::default();
    let mut rtp = RtpState::new(share, format, fps);
    let mut last_frame: Option<Arc<BgraFrame>> = None;
    let mut dirty = false;
    let mut force_keyframe = true;
    let mut last_attempt = Instant::now() - frame_interval;
    let mut last_sent = Instant::now();
    let mut next_source_check = Instant::now() + SOURCE_CHECK;
    let capture_open = true;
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
        let keepalive_due = last_frame.is_some() && last_sent.elapsed() >= KEEPALIVE;
        if last_frame.is_some()
            && now.duration_since(last_attempt) >= frame_interval
            && (dirty || force_keyframe || keepalive_due)
        {
            let frame = Arc::clone(last_frame.as_ref().unwrap());
            let force = force_keyframe;
            force_keyframe = false;
            let enc = Arc::clone(&encoder);
            let encode = tokio::task::spawn_blocking(move || {
                let mut guard = enc
                    .lock()
                    .map_err(|_| "The screen encoder stopped.".to_owned())?;
                let mut out = Vec::new();
                let outcome = guard.encode(&frame, force, &mut out)?;
                Ok::<_, String>((outcome, out))
            });
            let result = tokio::select! {
                biased;
                _ = wait_stop(stop) => return None,
                result = encode => result,
            };
            last_attempt = Instant::now();
            let (outcome, encoded) = match result {
                Ok(Ok(encoded)) => encoded,
                Ok(Err(error)) => return Some(error),
                Err(_) => return Some("Could not encode the screen share.".into()),
            };
            dirty = false;
            match outcome {
                Some(keyframe) => {
                    let packets = rtp.packets(&mut payloader, &encoded);
                    if packets.is_empty() {
                        force_keyframe = true;
                        continue;
                    }
                    let _ = keyframe;
                    for packet in packets {
                        if *stop.borrow() {
                            return None;
                        }
                        let write = media.track.write_rtp(&packet);
                        let sent = tokio::select! {
                            biased;
                            _ = wait_stop(stop) => return None,
                            sent = timeout(WRITE_TIMEOUT, write) => sent,
                        };
                        if !matches!(sent, Ok(Ok(n)) if n > 0) {
                            return Some(
                                "The screen share media connection was interrupted.".into(),
                            );
                        }
                    }
                    last_sent = Instant::now();
                }
                None => {
                    // Ask for a keyframe on the next attempt; a duplicate static frame was skipped.
                    force_keyframe = true;
                }
            }
            continue;
        }
        let next_attempt = if (dirty || force_keyframe) && last_frame.is_some() {
            Some(last_attempt + frame_interval)
        } else if last_frame.is_some() {
            Some(last_sent + KEEPALIVE)
        } else {
            None
        };
        let next_check = source.is_window().then_some(next_source_check);
        let deadline = match (next_attempt, next_check) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        tokio::select! {
            biased;
            _ = wait_stop(stop) => return None,
            event = events.recv(), if capture_open => match event {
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
            _ = pli.notified() => force_keyframe = true,
            _ = async {
                match deadline {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            } => {}
        }
    }
}

struct RtpState {
    share: Uuid,
    format: PublishFormat,
    sequence: u16,
    timestamp: u32,
    ticks_per_frame: u32,
}

impl RtpState {
    fn new(share: Uuid, format: PublishFormat, fps: u32) -> Self {
        let bytes = share.as_bytes();
        Self {
            share,
            format,
            sequence: u16::from_le_bytes([bytes[0], bytes[1]]),
            timestamp: u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]) & 0x7fff_ffff,
            // 90 kHz RTP clock at the encoder frame rate.
            ticks_per_frame: 90_000 / fps.max(1),
        }
    }

    fn packets(&mut self, payloader: &mut Vp8Payloader, encoded: &[u8]) -> Vec<Packet> {
        let Ok(payloads) = payloader.payload(MTU, &Bytes::copy_from_slice(encoded)) else {
            return Vec::new();
        };
        let timestamp = self.timestamp;
        self.timestamp = self.timestamp.wrapping_add(self.ticks_per_frame);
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
                .set_extension(
                    self.format.extension,
                    Bytes::copy_from_slice(self.share.as_bytes()),
                )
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
        let mut rtp = RtpState::new(share, format, 15);
        let start_seq = rtp.sequence;
        let start_ts = rtp.timestamp;
        let mut payloader = Vp8Payloader::default();
        let frame = vec![0x10u8; 2500];
        let packets = rtp.packets(&mut payloader, &frame);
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
        let next = rtp.packets(&mut payloader, &[0x10, 0x01, 0x02]);
        assert_eq!(next[0].header.timestamp, start_ts.wrapping_add(6000));
        assert_eq!(next[0].header.sequence_number, start_seq.wrapping_add(3));

        let mut thirty = RtpState::new(share, format, 30);
        let first = thirty.packets(&mut payloader, &[0x10, 1, 2])[0]
            .header
            .timestamp;
        let second = thirty.packets(&mut payloader, &[0x10, 1, 2])[0]
            .header
            .timestamp;
        assert_eq!(second, first.wrapping_add(3000));

        let mut two_byte = RtpState::new(
            share,
            PublishFormat {
                payload_type: 96,
                extension: 20,
            },
            15,
        );
        let packet = &two_byte.packets(&mut payloader, &[0x10, 1, 2])[0];
        assert!(packet.header.extension);
        assert_eq!(packet.header.extension_profile, EXTENSION_PROFILE_TWO_BYTE);
        assert_eq!(
            packet.header.get_extension(20).as_deref(),
            Some(share.as_bytes().as_slice())
        );
    }
}
