//! Encodes captured stereo system audio for a screen share and sends it over
//! the screen audio track. Failures here must never stop the video share.

use std::{sync::Arc, time::Duration};

use opus::{Application, Bitrate, Channels, Signal};
use tokio::{
    sync::{mpsc, watch},
    time::timeout,
};
use webrtc::{
    media::Sample, rtp_transceiver::rtp_sender::RTCRtpSender,
    track::track_local::track_local_static_sample::TrackLocalStaticSample,
};

use crate::{
    audio::{LoopbackEcho, ReferenceTap, opus_ext, pcm::Resampler},
    screen_capture::AudioFrame,
};

const RATE: u32 = 48_000;
const FRAME_SAMPLES: usize = RATE as usize / 50;
const STEREO_SAMPLES: usize = FRAME_SAMPLES * 2;
const BITRATE: i32 = 96_000;
const COMPLEXITY: i32 = 6;
const LOSS_PERC: i32 = 10;
const WRITE_TIMEOUT: Duration = Duration::from_millis(250);

struct Framer {
    encoder: opus_ext::Encoder,
    resampler: Option<(u32, [Resampler; 2])>,
    left_out: Vec<f32>,
    right_out: Vec<f32>,
    pending: [f32; STEREO_SAMPLES],
    pending_filled: usize,
    frame: [f32; STEREO_SAMPLES],
    filled: usize,
    echo: LoopbackEcho,
}

impl Framer {
    fn new(reference: ReferenceTap) -> Result<Self, String> {
        let mut encoder = opus_ext::Encoder::new(RATE, Channels::Stereo, Application::Audio)
            .map_err(|error| format!("Could not start screen audio Opus encoder: {error}"))?;
        let configure = |result: opus_ext::Result<()>| {
            result.map_err(|error| format!("Could not configure screen audio encoder: {error}"))
        };
        configure(encoder.set_bitrate(Bitrate::Bits(BITRATE)))?;
        configure(encoder.set_vbr(true))?;
        configure(encoder.set_complexity(COMPLEXITY))?;
        configure(encoder.set_signal(Signal::Music))?;
        configure(encoder.set_inband_fec(true))?;
        configure(encoder.set_packet_loss_perc(LOSS_PERC))?;
        configure(encoder.set_dred_duration(0))?;
        let mut echo = LoopbackEcho::new(reference);
        echo.reset();
        Ok(Self {
            encoder,
            resampler: None,
            left_out: Vec::new(),
            right_out: Vec::new(),
            pending: [0.0; STEREO_SAMPLES],
            pending_filled: 0,
            frame: [0.0; STEREO_SAMPLES],
            filled: 0,
            echo,
        })
    }

    fn reset(&mut self) {
        self.resampler = None;
        self.left_out.clear();
        self.right_out.clear();
        self.pending.fill(0.0);
        self.pending_filled = 0;
        self.frame.fill(0.0);
        self.filled = 0;
        self.echo.reset();
    }

    fn push(&mut self, audio: &AudioFrame) -> Vec<Vec<u8>> {
        if audio.sample_rate == 0 || audio.samples.len() < 2 {
            return Vec::new();
        }
        let changed = !matches!(
            &self.resampler,
            Some((rate, _)) if *rate == audio.sample_rate
        );
        if changed {
            self.pending_filled = 0;
            self.pending.fill(0.0);
            self.filled = 0;
            self.frame.fill(0.0);
            self.left_out.clear();
            self.right_out.clear();
            self.resampler = Some((
                audio.sample_rate,
                [
                    Resampler::new(audio.sample_rate, RATE),
                    Resampler::new(audio.sample_rate, RATE),
                ],
            ));
            self.echo.reset();
        }
        let Self {
            encoder,
            resampler,
            left_out,
            right_out,
            pending,
            pending_filled,
            frame,
            filled,
            echo,
        } = self;
        let (_, [left, right]) = resampler.as_mut().expect("resampler initialized");
        left_out.clear();
        right_out.clear();
        for pair in audio.samples.chunks_exact(2) {
            left.push(pair[0], |value| left_out.push(value));
            right.push(pair[1], |value| right_out.push(value));
        }
        let mut packets = Vec::new();
        for (&left, &right) in left_out.iter().zip(right_out.iter()) {
            pending[*pending_filled * 2] = left;
            pending[*pending_filled * 2 + 1] = right;
            *pending_filled += 1;
            if *pending_filled != FRAME_SAMPLES {
                continue;
            }
            echo.push(pending, |left, right| {
                frame[*filled * 2] = left;
                frame[*filled * 2 + 1] = right;
                *filled += 1;
                if *filled == FRAME_SAMPLES {
                    *filled = 0;
                    let mut packet = [0_u8; 1276];
                    if let Ok(size) = encoder.encode_float(frame, &mut packet) {
                        packets.push(packet[..size].to_vec());
                    }
                }
            });
            pending.fill(0.0);
            *pending_filled = 0;
        }
        packets
    }
}

pub(super) async fn publish(
    mut input: mpsc::Receiver<AudioFrame>,
    track: Arc<TrackLocalStaticSample>,
    sender: Arc<RTCRtpSender>,
    mut stop: watch::Receiver<bool>,
    reference: ReferenceTap,
    e2ee: Option<Arc<crate::voice::e2ee::E2ee>>,
) {
    loop {
        if *stop.borrow() {
            return;
        }
        tokio::select! {
            biased;
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    return;
                }
            }
            _ = sender.wait_for_send() => break,
        }
    }
    while input.try_recv().is_ok() {}
    let Ok(mut framer) = Framer::new(reference) else {
        return;
    };
    loop {
        let next = tokio::select! {
            biased;
            changed = stop.changed() => {
                if changed.is_err() || *stop.borrow() {
                    return;
                }
                continue;
            }
            next = input.recv() => next,
        };
        let Some(audio) = next else {
            return;
        };
        for packet in framer.push(&audio) {
            let packet = match &e2ee {
                Some(e2ee) => match e2ee.encrypt_audio(&packet) {
                    Some(packet) => packet,
                    None => continue,
                },
                None => packet,
            };
            let sample = Sample {
                data: packet.into(),
                duration: Duration::from_millis(20),
                ..Default::default()
            };
            match timeout(WRITE_TIMEOUT, track.write_sample(&sample)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return,
                // Drop the stale backlog and reset filter/reference alignment.
                Err(_) => {
                    while input.try_recv().is_ok() {}
                    framer.reset();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use opus::{Bitrate, Channels, Signal};

    use super::*;

    fn tone(sample_rate: u32, frames: usize) -> AudioFrame {
        let mut samples = Vec::with_capacity(frames * 2);
        for index in 0..frames {
            let t = index as f32 / sample_rate as f32;
            samples.push((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.4);
            samples.push((2.0 * std::f32::consts::PI * 660.0 * t).sin() * 0.4);
        }
        AudioFrame {
            sample_rate,
            samples,
        }
    }

    fn assert_decodes(packets: &[Vec<u8>]) {
        let mut decoder = opus_ext::Decoder::new(RATE, Channels::Stereo).expect("decoder");
        for packet in packets {
            let mut pcm = [0.0_f32; STEREO_SAMPLES];
            assert_eq!(
                decoder
                    .decode_float(packet, &mut pcm, false)
                    .expect("decode"),
                FRAME_SAMPLES
            );
        }
    }

    fn framer() -> Framer {
        Framer::new(ReferenceTap::default()).expect("framer")
    }

    #[test]
    fn screen_audio_uses_explicit_stereo_music_profile() {
        let mut framer = framer();
        assert_eq!(
            framer.encoder.get_application().unwrap(),
            Application::Audio
        );
        assert_eq!(
            framer.encoder.get_bitrate().unwrap(),
            Bitrate::Bits(BITRATE)
        );
        assert_eq!(framer.encoder.get_complexity().unwrap(), COMPLEXITY);
        assert!(framer.encoder.get_vbr().unwrap());
        assert_eq!(framer.encoder.get_signal().unwrap(), Signal::Music);
        assert!(framer.encoder.get_inband_fec().unwrap());
        assert_eq!(framer.encoder.get_packet_loss_perc().unwrap(), LOSS_PERC);
    }

    #[test]
    fn frames_48k_stereo_audio_in_20ms_packets() {
        let mut framer = framer();
        assert!(framer.push(&tone(RATE, FRAME_SAMPLES - 1)).is_empty());
        let packets = framer.push(&tone(RATE, 1));
        assert_eq!(packets.len(), 1);
        let packets = framer.push(&tone(RATE, FRAME_SAMPLES * 2));
        assert_eq!(packets.len(), 2);
        assert_decodes(&packets);
    }

    #[test]
    fn preserves_distinct_left_and_right_channels() {
        let mut framer = framer();
        let packets = framer.push(&tone(RATE, FRAME_SAMPLES * 3));
        let mut decoder = opus_ext::Decoder::new(RATE, Channels::Stereo).expect("decoder");
        let mut pcm = [0.0_f32; STEREO_SAMPLES];
        decoder
            .decode_float(&packets[2], &mut pcm, false)
            .expect("decode");
        let left = pcm.iter().step_by(2).copied().collect::<Vec<_>>();
        let right = pcm.iter().skip(1).step_by(2).copied().collect::<Vec<_>>();
        let difference = left
            .iter()
            .zip(&right)
            .map(|(left, right)| (left - right).powi(2))
            .sum::<f32>();
        assert!(difference > 10.0, "stereo channels collapsed to mono");
    }

    #[test]
    fn resamples_system_audio_to_48k_frame_cadence() {
        let mut framer = framer();
        let packets = framer.push(&tone(44_100, 44_100));
        assert!((49..=51).contains(&packets.len()), "{}", packets.len());
        assert_decodes(&packets);
    }

    #[test]
    fn rate_change_discards_partial_frame() {
        let mut framer = framer();
        assert!(framer.push(&tone(RATE, 480)).is_empty());
        let packets = framer.push(&tone(44_100, 480));
        assert!(
            packets.is_empty(),
            "partial old-rate frame must not combine with the new rate"
        );
        assert!(framer.push(&tone(44_100, 0)).is_empty());
        assert!(framer.push(&tone(0, 960)).is_empty());
    }
}
