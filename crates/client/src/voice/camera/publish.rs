//! Camera publishing: capture frames, encode VP8 in camera mode, and send RTP
//! with the camera-session ID extension.

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use bytes::Bytes;
use gpui::RenderImage;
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
    rtp_transceiver::rtp_sender::RTCRtpSender,
    track::track_local::{TrackLocalWriter, track_local_static_rtp::TrackLocalStaticRTP},
    util::MarshalSize,
};

use super::{CameraQuality, CameraView, PublisherBackend, PublisherControl};
use crate::{
    camera_capture::{self, CameraEvent},
    screen_capture::{BgraFrame, frame_interval},
    voice::screen::{
        PublishFormat,
        encode::{CLOCK_RATE, Vp8Encoder},
        rate::{CongestionControl, Pacer},
    },
};

const MTU: usize = 1160;
const WIRE_OVERHEAD: usize = 64;
const WRITE_TIMEOUT: Duration = Duration::from_millis(250);

pub(crate) struct PublishMedia {
    pub(super) track: Arc<TrackLocalStaticRTP>,
    pub(super) sender: Arc<RTCRtpSender>,
    pub(super) e2ee: Option<Arc<crate::voice::e2ee::E2ee>>,
}

impl PublishMedia {
    pub(crate) fn new(
        track: Arc<TrackLocalStaticRTP>,
        sender: Arc<RTCRtpSender>,
        e2ee: Option<Arc<crate::voice::e2ee::E2ee>>,
    ) -> Self {
        Self {
            track,
            sender,
            e2ee,
        }
    }
}

pub(super) struct Backend {
    media: Arc<PublishMedia>,
}

impl Backend {
    pub(super) fn new(media: Arc<PublishMedia>) -> Self {
        Self { media }
    }
}

struct Publisher {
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

impl PublisherBackend for Backend {
    fn start(
        &self,
        format: PublishFormat,
        camera: Uuid,
        quality: CameraQuality,
        device_id: Option<String>,
        view: watch::Sender<CameraView>,
        finished: mpsc::UnboundedSender<(Uuid, Option<String>)>,
    ) -> Box<dyn PublisherControl> {
        let (stop_tx, stop_rx) = watch::channel(false);
        let media = Arc::clone(&self.media);
        tokio::spawn(async move {
            let reason = run(media, format, camera, quality, device_id, view, stop_rx).await;
            let _ = finished.send((camera, reason));
        });
        Box::new(Publisher { stop: stop_tx })
    }
}

fn limits(quality: CameraQuality) -> (u32, u32) {
    match quality {
        CameraQuality::P360 => (500, 30),
        CameraQuality::P720 => (1_800, 30),
    }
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
    camera: Uuid,
    quality: CameraQuality,
    device_id: Option<String>,
    view: watch::Sender<CameraView>,
    mut stop: watch::Receiver<bool>,
) -> Option<String> {
    let (kbps, fps) = limits(quality);
    tokio::select! {
        biased;
        _ = wait_stop(&mut stop) => return None,
        _ = media.sender.wait_for_send() => {}
    }
    let device = match device_id {
        Some(id) => id,
        None => match camera_capture::list_devices() {
            Ok(devices) => match devices.into_iter().next() {
                Some(device) => device.id,
                None => return Some("No camera was found.".into()),
            },
            Err(error) => return Some(error),
        },
    };
    let mut capture = tokio::select! {
        biased;
        _ = wait_stop(&mut stop) => return None,
        capture = camera_capture::start(&device, quality) => match capture {
            Ok(capture) => capture,
            Err(error) => return Some(error),
        },
    };
    let encoder = match Vp8Encoder::new_camera(capture.width, capture.height, kbps) {
        Ok(encoder) => Arc::new(Mutex::new(encoder)),
        Err(error) => return Some(error),
    };
    let (rates, mut rate) = watch::channel(CongestionControl::with_limit(kbps, fps).rate());
    let pli = Arc::new(Notify::new());
    let rtcp = {
        let sender = Arc::clone(&media.sender);
        let pli = Arc::clone(&pli);
        let rates = rates.clone();
        tokio::spawn(async move {
            let ssrc = sender
                .get_parameters()
                .await
                .encodings
                .first()
                .map(|encoding| encoding.ssrc);
            let mut congestion = CongestionControl::with_limit(kbps, fps);
            while let Ok((packets, _)) = sender.read_rtcp().await {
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
                let next = congestion.rate();
                rates.send_if_modified(|current| {
                    if *current == next {
                        false
                    } else {
                        *current = next;
                        true
                    }
                });
            }
        })
    };
    let clock = Instant::now();
    let mut pacer = Pacer::new(clock, rate.borrow().kbps);
    let mut payloader = Vp8Payloader::default();
    let mut rtp = RtpState::new(camera, format);
    let mut force_keyframe = true;
    let mut last_encoded: Option<Instant> = None;
    let mut preview_counter = 0_u8;
    let reason = 'publish: loop {
        tokio::select! {
            biased;
            _ = wait_stop(&mut stop) => break 'publish None,
            _ = pli.notified() => force_keyframe = true,
            result = rate.changed() => {
                if result.is_err() {
                    break 'publish None;
                }
            }
            event = capture.events.recv() => match event {
                Some(CameraEvent::Frame(frame)) => {
                    preview_counter = preview_counter.wrapping_add(1);
                    if preview_counter % 2 == 0
                        && let Some(preview) = preview_image(&frame)
                    {
                        view.send_modify(|view| view.preview = Some(preview));
                    }
                    let current = *rate.borrow_and_update();
                    let interval = frame_interval(current.fps);
                    let now = Instant::now();
                    if last_encoded.is_some_and(|last| now.saturating_duration_since(last) < interval) {
                        continue;
                    }
                    last_encoded = Some(now);
                    let pts = ((now - clock).as_nanos() * u128::from(CLOCK_RATE) / 1_000_000_000) as i64;
                    let force = force_keyframe;
                    force_keyframe = false;
                    let enc = Arc::clone(&encoder);
                    let encode = tokio::task::spawn_blocking(move || {
                        let mut guard = enc
                            .lock()
                            .map_err(|_| "The camera encoder stopped.".to_owned())?;
                        guard.encode(&frame, current, pts, force)
                    });
                    let result = tokio::select! {
                        biased;
                        _ = wait_stop(&mut stop) => break 'publish None,
                        result = encode => result,
                    };
                    let mut encoded = match result {
                        Ok(Ok(encoded)) => encoded,
                        Ok(Err(error)) => break 'publish Some(error),
                        Err(_) => break 'publish Some("Could not encode the camera.".into()),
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
                    if encoded.is_empty() {
                        force_keyframe = force;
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
                            let kbps = rate.borrow_and_update().kbps;
                            let Some(deadline) = pacer.reserve(wire_bytes, Instant::now(), kbps) else {
                                break;
                            };
                            tokio::select! {
                                biased;
                                _ = wait_stop(&mut stop) => break 'publish None,
                                _ = rate.changed() => {}
                                _ = sleep_until(deadline) => {}
                            }
                        }
                        let write = media.track.write_rtp(&packet);
                        let sent = tokio::select! {
                            biased;
                            _ = wait_stop(&mut stop) => break,
                            sent = timeout(WRITE_TIMEOUT, write) => sent,
                        };
                        if !matches!(sent, Ok(Ok(n)) if n > 0) {
                            break 'publish Some(
                                "The camera media connection was interrupted.".into(),
                            );
                        }
                    }
                }
                Some(CameraEvent::Stopped(reason)) => break 'publish Some(reason),
                None => break 'publish None,
            }
        }
    };
    rtcp.abort();
    view.send_if_modified(|view| {
        if view.preview.take().is_some() {
            true
        } else {
            false
        }
    });
    reason
}

fn preview_image(frame: &BgraFrame) -> Option<Arc<RenderImage>> {
    if frame.pixels.len() != (frame.width as usize) * (frame.height as usize) * 4 {
        return None;
    }
    let mut rgba = Vec::with_capacity(frame.pixels.len());
    for pixel in frame.pixels.chunks_exact(4) {
        rgba.extend_from_slice(&[pixel[2], pixel[1], pixel[0], 255]);
    }
    let image = image::RgbaImage::from_raw(frame.width, frame.height, rgba)?;
    Some(Arc::new(RenderImage::new([image::Frame::new(image)])))
}

struct RtpState {
    camera: Bytes,
    format: PublishFormat,
    sequence: u16,
    timestamp: u32,
}

impl RtpState {
    fn new(camera: Uuid, format: PublishFormat) -> Self {
        let bytes = camera.as_bytes();
        Self {
            camera: Bytes::copy_from_slice(bytes),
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
                .set_extension(self.format.extension, self.camera.clone())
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

    #[test]
    fn camera_packets_carry_the_camera_extension_and_rtp_clock() {
        let camera = Uuid::new_v4();
        let format = PublishFormat {
            payload_type: 96,
            extension: 3,
        };
        let mut rtp = RtpState::new(camera, format);
        let start_seq = rtp.sequence;
        let start_ts = rtp.timestamp;
        let mut payloader = Vp8Payloader::default();
        let frame = Bytes::from(vec![0x10u8; 2500]);
        let packets = rtp.packets(&mut payloader, &frame, 0);
        assert_eq!(packets.len(), 3);
        assert_eq!(packets[0].header.sequence_number, start_seq);
        assert!(packets[2].header.marker);
        for packet in &packets {
            assert_eq!(
                packet.header.get_extension(3).as_deref(),
                Some(camera.as_bytes().as_slice())
            );
        }
        let next = rtp.packets(&mut payloader, &Bytes::from_static(&[0x10, 1, 2]), 3000);
        assert_eq!(next[0].header.timestamp, start_ts.wrapping_add(3000));
    }
}
