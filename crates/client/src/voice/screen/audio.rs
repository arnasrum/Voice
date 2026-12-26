//! Encodes captured system audio for a screen share and sends it over the
//! screen audio track. Failures here must never stop the video share.

use std::{sync::Arc, time::Duration};

use opus::{Application, Bitrate, Channels, Encoder, Signal};
use tokio::{
    sync::{mpsc, watch},
    time::timeout,
};
use webrtc::{
    media::Sample, rtp_transceiver::rtp_sender::RTCRtpSender,
    track::track_local::track_local_static_sample::TrackLocalStaticSample,
};

use crate::{audio::pcm::Resampler, screen_capture::AudioFrame};

const RATE: u32 = 48_000;
const FRAME_SAMPLES: usize = RATE as usize / 50;
const BITRATE: i32 = 48_000;
const COMPLEXITY: i32 = 6;
const LOSS_PERC: i32 = 10;
const WRITE_TIMEOUT: Duration = Duration::from_millis(250);

struct Framer {
    encoder: Encoder,
    resampler: Option<(u32, Resampler)>,
    frame: [f32; FRAME_SAMPLES],
    filled: usize,
}

impl Framer {
    fn new() -> Result<Self, String> {
        let mut encoder = Encoder::new(RATE, Channels::Mono, Application::Audio)
            .map_err(|error| format!("Could not start screen audio Opus encoder: {error}"))?;
        let configure = |result: opus::Result<()>| {
            result.map_err(|error| format!("Could not configure screen audio encoder: {error}"))
        };
        configure(encoder.set_bitrate(Bitrate::Bits(BITRATE)))?;
        configure(encoder.set_vbr(true))?;
        configure(encoder.set_complexity(COMPLEXITY))?;
        configure(encoder.set_signal(Signal::Music))?;
        configure(encoder.set_inband_fec(true))?;
        configure(encoder.set_packet_loss_perc(LOSS_PERC))?;
        Ok(Self {
            encoder,
            resampler: None,
            frame: [0.0; FRAME_SAMPLES],
            filled: 0,
        })
    }

    fn push(&mut self, audio: &AudioFrame) -> Vec<Vec<u8>> {
        if audio.sample_rate == 0 || audio.samples.is_empty() {
            return Vec::new();
        }
        let changed = !matches!(
            &self.resampler,
            Some((rate, _)) if *rate == audio.sample_rate
        );
        if changed {
            self.filled = 0;
            self.frame.fill(0.0);
            self.resampler = Some((audio.sample_rate, Resampler::new(audio.sample_rate, RATE)));
        }
        let mut packets = Vec::new();
        let Self {
            encoder,
            resampler,
            frame,
            filled,
        } = self;
        let (_, resampler) = resampler.as_mut().expect("resampler initialized");
        for sample in audio.samples.iter().copied() {
            resampler.push(sample, |sample| {
                frame[*filled] = sample;
                *filled += 1;
                if *filled == FRAME_SAMPLES {
                    *filled = 0;
                    let mut packet = [0_u8; 1276];
                    if let Ok(size) = encoder.encode_float(frame, &mut packet) {
                        packets.push(packet[..size].to_vec());
                    }
                }
            });
        }
        packets
    }
}

pub(super) async fn publish(
    mut input: mpsc::Receiver<AudioFrame>,
    track: Arc<TrackLocalStaticSample>,
    sender: Arc<RTCRtpSender>,
    mut stop: watch::Receiver<bool>,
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
    let Ok(mut framer) = Framer::new() else {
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
            let sample = Sample {
                data: packet.into(),
                duration: Duration::from_millis(20),
                ..Default::default()
            };
            match timeout(WRITE_TIMEOUT, track.write_sample(&sample)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => return,
                // Drop a stalled frame rather than ending screen audio for the rest of the share.
                Err(_) => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use opus::{Bitrate, Decoder, Signal};

    use super::*;

    fn tone(sample_rate: u32, samples: usize) -> AudioFrame {
        AudioFrame {
            sample_rate,
            samples: (0..samples)
                .map(|index| {
                    (2.0 * std::f32::consts::PI * 440.0 * index as f32 / sample_rate as f32).sin()
                        * 0.4
                })
                .collect(),
        }
    }

    fn assert_decodes(packets: &[Vec<u8>]) {
        let mut decoder = Decoder::new(RATE, Channels::Mono).expect("decoder");
        for packet in packets {
            let mut pcm = [0.0_f32; FRAME_SAMPLES];
            assert_eq!(
                decoder
                    .decode_float(packet, &mut pcm, false)
                    .expect("decode"),
                FRAME_SAMPLES
            );
        }
    }

    #[test]
    fn screen_audio_uses_explicit_music_profile() {
        let mut framer = Framer::new().expect("framer");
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
    fn frames_48k_audio_in_20ms_packets() {
        let mut framer = Framer::new().expect("framer");
        assert!(framer.push(&tone(RATE, FRAME_SAMPLES - 1)).is_empty());
        let packets = framer.push(&tone(RATE, 1));
        assert_eq!(packets.len(), 1);
        let packets = framer.push(&tone(RATE, FRAME_SAMPLES * 2));
        assert_eq!(packets.len(), 2);
        assert_decodes(&packets);
    }

    #[test]
    fn resamples_system_audio_to_48k_frame_cadence() {
        let mut framer = Framer::new().expect("framer");
        let packets = framer.push(&tone(44_100, 44_100));
        assert!((49..=51).contains(&packets.len()), "{}", packets.len());
        assert_decodes(&packets);
    }

    #[test]
    fn rate_change_discards_partial_frame() {
        let mut framer = Framer::new().expect("framer");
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
