use std::{future::pending, sync::Arc, time::Duration};

use tokio::{
    sync::{mpsc, watch},
    time::{Instant, sleep, sleep_until, timeout},
};
use webrtc::{
    api::media_engine::MIME_TYPE_VP8, peer_connection::RTCPeerConnection,
    rtcp::payload_feedbacks::picture_loss_indication::PictureLossIndication,
    rtp_transceiver::rtp_receiver::RTCRtpReceiver, track::track_remote::TrackRemote,
};

use super::{CameraTarget, CameraView};
use crate::{
    video::{ScreenPlayback, decode_screen},
    voice::screen::{VideoBudget, VideoFrame, VideoFrames},
};
use voice_protocol::CAMERA_RTP_EXTENSION;

const PLI_INTERVAL: Duration = Duration::from_millis(500);
const CORRUPT_TRACK: &str = "The camera video stopped. Start watching again to retry.";

type Size = (u16, u16);

pub(in crate::voice) type Incoming = (Arc<TrackRemote>, Arc<RTCRtpReceiver>);

pub(in crate::voice) struct Video {
    pub(super) tracks: mpsc::Receiver<Incoming>,
    pub(super) selection: watch::Receiver<Option<CameraTarget>>,
    pub(super) view: watch::Sender<CameraView>,
    pub(super) failed: mpsc::Sender<(CameraTarget, String)>,
    pub(super) sync: Arc<super::super::sync::MediaSync>,
    pub(super) cipher: Option<Arc<dyn crate::voice::e2ee::FrameCipher>>,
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
        let mut frames = VideoFrames::new(self.cipher.clone());
        let mut decoder: Option<Decoder> = None;
        let mut request_pli = false;
        let mut next_pli = Instant::now();
        let mut frame_budget = VideoBudget::new(Instant::now());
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
                    frames = VideoFrames::new(self.cipher.clone());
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
                        .find(|ext| ext.uri == CAMERA_RTP_EXTENSION)
                        .and_then(|ext| u8::try_from(ext.id).ok()).filter(|id| *id != 0);
                    if let Some(extension) = extension
                        && track.codec().capability.mime_type.eq_ignore_ascii_case(MIME_TYPE_VP8)
                    {
                        remote = Some(Remote { track, extension });
                        decoder = None;
                        frames = VideoFrames::new(self.cipher.clone());
                        request_pli = target.is_some();
                    } else if let Some(target) = target {
                        self.report(target, "The server did not negotiate the camera video format.".into());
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
            let sync_source = self
                .view
                .borrow()
                .cameras
                .iter()
                .find(|camera| camera.id == target.id.to_string())
                .map(|camera| camera.member_id.clone());
            let Some(sync_source) = sync_source else {
                continue;
            };
            let video_ssrc = remote
                .as_ref()
                .map(|remote| remote.track.ssrc())
                .unwrap_or(0);
            for VideoFrame {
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

    fn report(&self, target: CameraTarget, error: String) {
        let _ = self.failed.try_send((target, error));
    }
}
