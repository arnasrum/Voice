use std::{future::pending, sync::Arc, time::Duration};

use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep, sleep_until, timeout},
};
use webrtc::{
    api::media_engine::MIME_TYPE_VP8,
    peer_connection::RTCPeerConnection,
    rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication,
    rtp::{codecs::vp8::Vp8Packet, packet::Packet, packetizer::Depacketizer},
    rtp_transceiver::rtp_receiver::RTCRtpReceiver,
    track::track_remote::TrackRemote,
};

use super::{SCREEN_SHARE_RTP_EXTENSION, ScreenView, Target};
use crate::video::{ScreenPlayback, decode_screen};
use crate::voice::e2ee::FrameCipher;
use voice_protocol::reorder::{Pushed, Reorder, VIDEO_REORDER_CAPACITY, VIDEO_REORDER_DELAY};

const MAX_FRAME: usize = 2 * 1024 * 1024;
const PLI_INTERVAL: Duration = Duration::from_millis(500);
const CORRUPT_TRACK: &str = "The screen video stopped. Start watching again to retry.";

pub(crate) type Size = (u16, u16);

pub(in crate::voice) type Incoming = (Arc<TrackRemote>, Arc<RTCRtpReceiver>);

pub(in crate::voice) struct Video {
    pub(super) tracks: mpsc::Receiver<Incoming>,
    pub(super) selection: watch::Receiver<Option<Target>>,
    pub(super) view: watch::Sender<ScreenView>,
    pub(super) failed: mpsc::Sender<(Target, String)>,
    pub(crate) sync: Arc<super::super::sync::MediaSync>,
    pub(super) cipher: Option<Arc<dyn FrameCipher>>,
}

struct Remote {
    track: Arc<TrackRemote>,
    extension: u8,
}

struct Decoder {
    size: Size,
    playback: ScreenPlayback,
}

impl Video {
    pub(in crate::voice) async fn run(mut self, peer: &RTCPeerConnection) {
        let mut target = *self.selection.borrow_and_update();
        let mut remote: Option<Remote> = None;
        let mut tracks_open = true;
        let mut frames = Frames::new(self.cipher.clone());
        let mut decoder: Option<Decoder> = None;
        let mut request_pli = false;
        let mut next_pli = Instant::now();
        let mut frame_budget = FrameBudget {
            tokens: 3.0,
            updated: Instant::now(),
        };
        let mut bytes = [0_u8; 1500];
        loop {
            let reorder_wait = frames.deadline();
            let (ready, lost) = tokio::select! {
                biased;
                changed = self.selection.changed() => {
                    if changed.is_err() {
                        decoder.take();
                        pending::<()>().await;
                    }
                    target = *self.selection.borrow_and_update();
                    frames = Frames::new(self.cipher.clone());
                    decoder = None;
                    request_pli = target.is_some();
                    continue;
                }
                incoming = self.tracks.recv(), if tracks_open => {
                    let Some((track, receiver)) = incoming else {
                        tracks_open = false;
                        continue;
                    };
                    let extension = receiver.get_parameters().await.header_extensions.into_iter()
                        .find(|ext| ext.uri == SCREEN_SHARE_RTP_EXTENSION)
                        .and_then(|ext| u8::try_from(ext.id).ok()).filter(|id| *id != 0);
                    if let Some(extension) = extension
                        && track.codec().capability.mime_type.eq_ignore_ascii_case(MIME_TYPE_VP8)
                    {
                        remote = Some(Remote { track, extension });
                        decoder = None;
                        frames = Frames::new(self.cipher.clone());
                        request_pli = target.is_some();
                    } else if let Some(target) = target {
                        self.report(target, "The server did not negotiate the screen video format.".into());
                    }
                    continue;
                }
                decoded = async {
                    let updates = &mut decoder.as_mut().unwrap().playback.updates;
                    updates.changed().await.map_err(|_| CORRUPT_TRACK.to_owned())?;
                    updates.borrow_and_update().clone()
                }, if decoder.is_some() => {
                    let Some(target) = target.filter(|target| *self.selection.borrow() == Some(*target)) else { continue };
                    match decoded {
                        Ok(Some(frame)) => self.view.send_modify(|view| view.frame = Some(frame)),
                        Ok(None) => {},
                        Err(error) => {
                            decoder = None;
                            self.report(target, error);
                        }
                    }
                    continue;
                }
                _ = sleep_until(next_pli), if target.is_some() && remote.is_some() && request_pli => {
                    let ssrc = remote.as_ref().unwrap().track.ssrc();
                    let request: [Box<dyn webrtc::rtcp::packet::Packet + Send + Sync>; 1] = [Box::new(PictureLossIndication { sender_ssrc: 0, media_ssrc: ssrc })];
                    let _ = timeout(Duration::from_millis(100), peer.write_rtcp(&request)).await;
                    // Keep asking at a bounded rate until a new keyframe restores decoding.
                    request_pli = decoder.is_none();
                    next_pli = Instant::now() + PLI_INTERVAL;
                    continue;
                }
                _ = async {
                    match reorder_wait {
                        Some(deadline) => sleep_until(tokio::time::Instant::from_std(deadline)).await,
                        None => pending().await,
                    }
                }, if reorder_wait.is_some() => frames.expire(std::time::Instant::now()),
                packet = async { remote.as_ref().unwrap().track.read(&mut bytes).await }, if remote.is_some() => {
                    let (packet, _) = match packet {
                        Ok(packet) => packet,
                        Err(webrtc::error::Error::ErrCodecNotFound) => {
                            frames.recover();
                            decoder = None;
                            request_pli = target.is_some();
                            sleep(Duration::from_millis(1)).await;
                            continue;
                        }
                        Err(_) => {
                            remote = None;
                            decoder = None;
                            if let Some(target) = target {
                                self.report(target, CORRUPT_TRACK.into());
                            }
                            continue;
                        }
                    };
                    let Some(target) = target else { continue };
                    if !packet.header.get_extension(remote.as_ref().unwrap().extension)
                        .is_some_and(|id| id.as_ref() == target.id.as_bytes())
                    {
                        continue;
                    }
                    frames.push(packet, std::time::Instant::now())
                }
            };
            if lost {
                decoder = None;
                request_pli = true;
            }
            let Some(target) = target else { continue };
            let share = self.view.borrow().share.clone();
            let sync_source = match &share {
                Some(share) if share.audio => "screen-audio".to_owned(),
                Some(share) => share.member_id.clone(),
                None => continue,
            };
            let video_ssrc = remote
                .as_ref()
                .map(|remote| remote.track.ssrc())
                .unwrap_or(0);
            for Frame {
                timestamp,
                size,
                data,
            } in ready
            {
                if let Some(delay) =
                    self.sync
                        .present_delay_now(&sync_source, video_ssrc, timestamp)
                    && !delay.is_zero()
                {
                    sleep(delay).await;
                }
                // A selection change during the presentation wait makes this frame stale.
                if *self.selection.borrow() != Some(target) {
                    break;
                }
                if !frame_budget.take() {
                    decoder = None;
                    frames.recover();
                    request_pli = true;
                    break;
                }
                if decoder.as_ref().is_none_or(|decoder| decoder.size != size) {
                    decoder = None;
                    match decode_screen(size.0, size.1) {
                        Ok(playback) => decoder = Some(Decoder { size, playback }),
                        Err(error) => {
                            self.report(target, error);
                            continue;
                        }
                    }
                }
                match decoder.as_ref().unwrap().playback.frames.try_send(data) {
                    Ok(()) => {}
                    Err(mpsc::error::TrySendError::Full(_)) => {
                        // An interframe can't be decoded after dropping its reference.
                        decoder = None;
                        frames.recover();
                        request_pli = true;
                        break;
                    }
                    Err(mpsc::error::TrySendError::Closed(_)) => {
                        let error = decoder.take().and_then(|decoder| {
                            decoder.playback.updates.borrow().as_ref().err().cloned()
                        });
                        self.report(target, error.unwrap_or_else(|| CORRUPT_TRACK.into()));
                        break;
                    }
                }
            }
        }
    }

    fn report(&self, target: Target, error: String) {
        let _ = self.failed.try_send((target, error));
    }
}

pub(crate) struct FrameBudget {
    tokens: f32,
    updated: Instant,
}

impl FrameBudget {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            tokens: 3.0,
            updated: now,
        }
    }

    pub(crate) fn take(&mut self) -> bool {
        self.take_at(Instant::now())
    }

    fn take_at(&mut self, now: Instant) -> bool {
        // Allow 30 fps plus jitter without letting an invalid sender flood the decoder.
        self.tokens = (self.tokens + 40.0 * (now - self.updated).as_secs_f32()).min(3.0);
        self.updated = now;
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }
}

pub(crate) struct Frames {
    reorder: Reorder<Packet>,
    sequence: Option<u16>,
    partial: Option<PartialFrame>,
    size: Option<Size>,
    cipher: Option<Arc<dyn FrameCipher>>,
}

impl Default for Frames {
    fn default() -> Self {
        Self::new(None)
    }
}

impl Frames {
    pub(crate) fn new(cipher: Option<Arc<dyn FrameCipher>>) -> Self {
        Self {
            reorder: Reorder::new(VIDEO_REORDER_DELAY, VIDEO_REORDER_CAPACITY),
            sequence: None,
            partial: None,
            size: None,
            cipher,
        }
    }
}

struct PartialFrame {
    timestamp: u32,
    data: Vec<u8>,
}

pub(crate) struct Frame {
    pub(crate) timestamp: u32,
    pub(crate) size: Size,
    pub(crate) data: Vec<u8>,
}

impl Frames {
    pub(crate) fn recover(&mut self) {
        self.partial = None;
        self.size = None;
    }

    pub(crate) fn deadline(&self) -> Option<std::time::Instant> {
        self.reorder.deadline()
    }

    pub(crate) fn push(&mut self, packet: Packet, now: std::time::Instant) -> (Vec<Frame>, bool) {
        match self
            .reorder
            .push(packet.header.sequence_number, packet, now)
        {
            Pushed::Ready(packets) => self.assemble(packets),
            Pushed::Buffered | Pushed::Duplicate => (Vec::new(), false),
        }
    }

    pub(crate) fn expire(&mut self, now: std::time::Instant) -> (Vec<Frame>, bool) {
        match self.reorder.expire(now) {
            Some(packets) => self.assemble(packets),
            None => (Vec::new(), false),
        }
    }

    fn assemble(&mut self, packets: Vec<Packet>) -> (Vec<Frame>, bool) {
        let mut frames = Vec::new();
        let mut lost = false;
        for packet in packets {
            let (frame, gap) = self.assemble_one(packet);
            lost |= gap;
            if let Some(frame) = frame {
                frames.push(frame);
            }
        }
        (frames, lost)
    }

    fn assemble_one(&mut self, packet: Packet) -> (Option<Frame>, bool) {
        let sequence = packet.header.sequence_number;
        let distance = self.sequence.map_or(1, |last| sequence.wrapping_sub(last));
        if distance == 0 || distance >= 0x8000 {
            return (None, false);
        }
        self.sequence = Some(sequence);
        let mut lost = distance > 1;
        if lost {
            self.recover();
        }
        let mut descriptor = Vp8Packet::default();
        let Ok(payload) = descriptor.depacketize(&packet.payload) else {
            self.recover();
            return (None, true);
        };
        if payload.is_empty() {
            self.recover();
            return (None, true);
        }
        if descriptor.s == 1 && descriptor.pid == 0 {
            if self.partial.is_some() {
                self.recover();
                lost = true;
            }
            if payload[0] & 1 != 0 && self.size.is_none() && self.cipher.is_none() {
                return (None, lost);
            }
            self.partial = Some(PartialFrame {
                timestamp: packet.header.timestamp,
                data: Vec::new(),
            });
        }
        let Some(partial) = self.partial.as_mut() else {
            return (None, lost);
        };
        if partial.timestamp != packet.header.timestamp
            || partial.data.len() + payload.len() > MAX_FRAME
        {
            self.recover();
            return (None, true);
        }
        partial.data.extend_from_slice(&payload);
        if !packet.header.marker {
            return (None, lost);
        }
        let partial = self.partial.take().unwrap();
        let mut data = partial.data;
        if let Some(cipher) = &self.cipher {
            let Some(plain) = cipher.decrypt_frame(&data) else {
                self.recover();
                return (None, true);
            };
            data = plain;
        }
        if data.len() < 3 {
            self.recover();
            return (None, true);
        }
        if data[0] & 1 == 0 {
            self.size = keyframe_size(&data);
            if self.size.is_none() {
                return (None, true);
            }
        }
        (
            self.size.map(|size| Frame {
                timestamp: partial.timestamp,
                size,
                data,
            }),
            lost,
        )
    }
}

fn keyframe_size(data: &[u8]) -> Option<Size> {
    if data.get(3..6)? != [0x9d, 0x01, 0x2a] {
        return None;
    }
    let w = u16::from_le_bytes(data.get(6..8)?.try_into().ok()?) & 0x3fff;
    let h = u16::from_le_bytes(data.get(8..10)?.try_into().ok()?) & 0x3fff;
    (w != 0 && h != 0 && w.max(h) <= 1920 && u32::from(w) * u32::from(h) <= 1920 * 1080)
        .then_some((w, h))
}

#[cfg(test)]
mod tests {
    use super::*;
    use webrtc::rtp::header::Header;

    const START: &[u8] = &[0x10, 0x10, 0x02, 0x00, 0x9d, 0x01, 0x2a];
    const END: &[u8] = &[0, 0x10, 0, 0x10, 0, 0, 0x47, 0x08];
    const DELTA: &[u8] = &[0x10, 0x01, 0, 0];

    fn packet(sequence_number: u16, timestamp: u32, marker: bool, bytes: &'static [u8]) -> Packet {
        Packet {
            header: Header {
                sequence_number,
                timestamp,
                marker,
                ..Default::default()
            },
            payload: bytes.into(),
        }
    }

    fn push_one(
        frames: &mut Frames,
        packet: Packet,
        now: std::time::Instant,
    ) -> (Option<Frame>, bool) {
        let (mut ready, lost) = frames.push(packet, now);
        (ready.pop(), lost)
    }

    #[test]
    fn reassembles_a_split_keyframe_across_wrap_and_recovers_after_loss() {
        let now = std::time::Instant::now();
        let mut frames = Frames::default();
        assert!(
            push_one(&mut frames, packet(65534, 7, true, DELTA), now)
                .0
                .is_none()
        );
        assert!(
            push_one(&mut frames, packet(65535, 8, false, START), now)
                .0
                .is_none()
        );
        let key = push_one(&mut frames, packet(0, 8, true, END), now)
            .0
            .unwrap();
        assert_eq!(key.size, (16, 16));
        assert_eq!(key.timestamp, 8);
        assert_eq!(key.data, [&START[1..], &END[1..]].concat());
        assert!(
            push_one(&mut frames, packet(1, 9, true, DELTA), now)
                .0
                .is_some()
        );
        // A late packet is held briefly; a retransmit that fills the gap restores order.
        let (missing, lost) = push_one(&mut frames, packet(3, 10, true, DELTA), now);
        assert!(missing.is_none() && !lost);
        let (filled, _) = push_one(&mut frames, packet(2, 10, true, DELTA), now);
        assert!(filled.is_some());
        // A gap that never fills expires and reports loss.
        let gap_start = now + VIDEO_REORDER_DELAY;
        let (missing, lost) = push_one(&mut frames, packet(5, 11, true, DELTA), gap_start);
        assert!(missing.is_none() && !lost);
        let (expired, lost) = frames.expire(gap_start + VIDEO_REORDER_DELAY);
        assert!(expired.is_empty() && lost);
        let now = gap_start + VIDEO_REORDER_DELAY;
        assert!(
            push_one(&mut frames, packet(6, 12, false, START), now)
                .0
                .is_none()
        );
        assert!(
            push_one(&mut frames, packet(7, 12, true, END), now)
                .0
                .is_some()
        );
    }

    struct XorCipher;

    impl FrameCipher for XorCipher {
        fn decrypt_frame(&self, payload: &[u8]) -> Option<Vec<u8>> {
            Some(payload.iter().map(|byte| byte ^ 0xAA).collect())
        }
    }

    #[test]
    fn encrypted_frames_are_decrypted_before_keyframe_parsing() {
        let now = std::time::Instant::now();
        let mut frames = Frames::new(Some(Arc::new(XorCipher)));
        let encrypt = |plain: &[u8]| -> Vec<u8> { plain.iter().map(|byte| byte ^ 0xAA).collect() };
        let encrypted_packet = |sequence_number: u16,
                                timestamp: u32,
                                marker: bool,
                                descriptor: u8,
                                bytes: &[u8]|
         -> Packet {
            let mut payload = Vec::with_capacity(bytes.len() + 1);
            payload.push(descriptor);
            payload.extend_from_slice(bytes);
            Packet {
                header: Header {
                    sequence_number,
                    timestamp,
                    marker,
                    ..Default::default()
                },
                payload: payload.into(),
            }
        };
        let frame = [&START[1..], &END[1..]].concat();
        let ciphertext = encrypt(&frame);
        let split = ciphertext.len() / 2;
        assert!(
            push_one(
                &mut frames,
                encrypted_packet(1, 1, false, 0x10, &ciphertext[..split]),
                now
            )
            .0
            .is_none()
        );
        let key = push_one(
            &mut frames,
            encrypted_packet(2, 1, true, 0x00, &ciphertext[split..]),
            now,
        )
        .0
        .unwrap();
        assert_eq!(key.size, (16, 16));
        assert_eq!(key.data, frame);
        let delta = encrypt(&DELTA[1..]);
        assert!(
            push_one(&mut frames, encrypted_packet(3, 2, true, 0x10, &delta), now)
                .0
                .is_some()
        );
    }

    #[test]
    fn frame_budget_sustains_30_fps() {
        let start = Instant::now();
        let mut budget = FrameBudget {
            tokens: 3.0,
            updated: start,
        };
        for _ in 0..3 {
            assert!(budget.take_at(start));
        }
        for frame in 1..=90u32 {
            let at = start + Duration::from_micros(u64::from(frame) * 1_000_000 / 30);
            assert!(budget.take_at(at), "frame {frame} was dropped");
        }
    }

    #[test]
    fn corrupt_resolution_or_incomplete_frames_cannot_enter_the_decoder() {
        let now = std::time::Instant::now();
        let mut frames = Frames::default();
        let (invalid, lost) = push_one(
            &mut frames,
            packet(
                1,
                1,
                true,
                &[0x10, 0x10, 2, 0, 0x9d, 1, 0x2a, 0xff, 0xff, 0xff, 0xff],
            ),
            now,
        );
        assert!(invalid.is_none() && lost);
        assert!(
            push_one(&mut frames, packet(2, 2, false, START), now)
                .0
                .is_none()
        );
        let (invalid, lost) = push_one(&mut frames, packet(3, 3, true, END), now);
        assert!(invalid.is_none() && lost);
        assert!(
            push_one(&mut frames, packet(4, 4, true, DELTA), now)
                .0
                .is_none()
        );
    }
}
