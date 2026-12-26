use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use opus::{Channels, Decoder};

use super::{
    FRAME_SAMPLES, GainTable, OPUS_RATE, clamp_gain, gain_key, limiter::Limiter, stats::SourceStats,
};

const JITTER_PACKETS: usize = 6;
const START_PACKETS: usize = 3;
const START_DELAY: Duration = Duration::from_millis(45);
const PAUSE_DELAY: Duration = Duration::from_millis(80);
const MAX_PACKET_AGE: Duration = Duration::from_millis(140);
const MAX_PAYLOAD_BYTES: usize = 1500;

#[derive(Default)]
pub(super) struct Inbox {
    sources: HashMap<u32, Pending>,
    revision: u64,
}

impl Inbox {
    pub(super) fn push(&mut self, stream: u32, member_id: &str, sequence: u16, opus: Vec<u8>) {
        if opus.is_empty() || opus.len() > MAX_PAYLOAD_BYTES {
            return;
        }
        let revision = &mut self.revision;
        let source = self.sources.entry(stream).or_insert_with(|| {
            *revision = revision.wrapping_add(1);
            Pending {
                revision: *revision,
                member_id: member_id.to_owned(),
                packets: VecDeque::with_capacity(JITTER_PACKETS),
                received: 0,
                sequence_gaps: 0,
                expected_sequence: None,
            }
        });
        if source.member_id != member_id {
            source.member_id = member_id.to_owned();
        }
        source.received = source.received.saturating_add(1);
        match source.expected_sequence {
            None => source.expected_sequence = Some(sequence.wrapping_add(1)),
            Some(expected) => {
                let delta = distance(sequence, expected);
                if delta >= 0 {
                    source.sequence_gaps =
                        source.sequence_gaps.saturating_add(u64::from(delta as u16));
                    source.expected_sequence = Some(sequence.wrapping_add(1));
                }
            }
        }
        if source.packets.len() == JITTER_PACKETS {
            source.packets.pop_front();
        }
        source.packets.push_back(Packet {
            sequence,
            opus,
            received: Instant::now(),
        });
    }

    pub(super) fn remove(&mut self, stream: u32) {
        self.sources.remove(&stream);
    }
}

struct Pending {
    revision: u64,
    member_id: String,
    packets: VecDeque<Packet>,
    received: u64,
    sequence_gaps: u64,
    expected_sequence: Option<u16>,
}

struct Packet {
    sequence: u16,
    opus: Vec<u8>,
    received: Instant,
}

pub(super) struct Mixer {
    sources: HashMap<u32, Source>,
    limiter: Option<Limiter>,
    stats: Arc<Mutex<HashMap<u32, SourceStats>>>,
}

impl Default for Mixer {
    fn default() -> Self {
        Self {
            sources: HashMap::new(),
            limiter: None,
            stats: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl Mixer {
    #[cfg(test)]
    pub(super) fn with_limiter() -> Self {
        Self {
            limiter: Some(Limiter::default()),
            ..Self::default()
        }
    }

    pub(super) fn with_limiter_and_stats(stats: Arc<Mutex<HashMap<u32, SourceStats>>>) -> Self {
        Self {
            limiter: Some(Limiter::default()),
            stats,
            ..Self::default()
        }
    }

    fn publish_stats(&self) {
        let mut shared = self.stats.lock().unwrap();
        shared.retain(|id, _| self.sources.contains_key(id));
        for (&id, source) in &self.sources {
            shared.insert(id, source.stats);
        }
    }

    #[cfg(test)]
    fn stats_snapshot(&self) -> HashMap<u32, SourceStats> {
        self.stats.lock().unwrap().clone()
    }

    pub(super) fn reset_limiter(&mut self) {
        if let Some(limiter) = &mut self.limiter {
            limiter.reset();
        }
    }

    pub(super) fn receive(&mut self, inbox: &mut Inbox) {
        self.sources.retain(|id, source| {
            inbox
                .sources
                .get(id)
                .is_some_and(|pending| source.revision == pending.revision)
        });
        for (&id, pending) in &mut inbox.sources {
            if !pending.packets.is_empty() {
                let source = self.sources.entry(id).or_insert_with(|| Source {
                    revision: pending.revision,
                    member_id: pending.member_id.clone(),
                    packets: VecDeque::with_capacity(JITTER_PACKETS),
                    decoder: None,
                    next: None,
                    last_playout: None,
                    stats: SourceStats::default(),
                });
                if source.member_id != pending.member_id {
                    source.member_id = pending.member_id.clone();
                }
                for packet in pending.packets.drain(..) {
                    source.push(packet);
                }
                source.stats.packets_received = pending.received;
                source.stats.sequence_gaps = pending.sequence_gaps;
            }
        }
        self.publish_stats();
    }

    pub(super) fn mix(
        &mut self,
        output: &mut [f32; FRAME_SAMPLES],
        gains: &GainTable,
        gain_origin: &str,
    ) -> Result<bool, String> {
        let now = Instant::now();
        let mut pcm = [0.0; FRAME_SAMPLES];
        output.fill(0.0);
        let mut audible = false;
        let table = gains.lock().unwrap();
        for source in self.sources.values_mut() {
            if source.decode(now, &mut pcm)? {
                let gain = table
                    .get(&gain_key(gain_origin, &source.member_id))
                    .copied()
                    .map_or(1.0, clamp_gain);
                add_scaled(output, &pcm, gain);
                audible = true;
            }
        }
        if let Some(limiter) = &mut self.limiter {
            if audible {
                limiter.process(output);
            } else {
                limiter.reset();
            }
        }
        self.publish_stats();
        Ok(audible)
    }
}

struct Source {
    revision: u64,
    member_id: String,
    packets: VecDeque<Packet>,
    decoder: Option<Decoder>,
    next: Option<u16>,
    last_playout: Option<Instant>,
    stats: SourceStats,
}

impl Source {
    fn push(&mut self, packet: Packet) {
        let sequence = packet.sequence;
        if let Some(next) = self.next {
            let offset = distance(sequence, next);
            if offset < 0 {
                return;
            }
            if offset >= JITTER_PACKETS as i16 {
                self.packets.clear();
                self.next = None;
                self.rebuffer();
            }
        }
        let mut position = self
            .packets
            .iter()
            .position(|queued| distance(queued.sequence, sequence) >= 0)
            .unwrap_or(self.packets.len());
        if self
            .packets
            .get(position)
            .is_some_and(|queued| queued.sequence == sequence)
        {
            return;
        }
        if self.packets.len() == JITTER_PACKETS {
            // Skip ahead if the network or audio clock has accumulated backlog.
            let skip = JITTER_PACKETS - START_PACKETS;
            if position < skip {
                return;
            }
            self.packets.drain(..skip);
            self.rebuffer();
            position -= skip;
        }
        self.packets.insert(position, packet);
    }

    fn rebuffer(&mut self) {
        self.last_playout = None;
        self.decoder = None;
        self.stats.resets = self.stats.resets.saturating_add(1);
    }

    fn decode(&mut self, now: Instant, pcm: &mut [f32; FRAME_SAMPLES]) -> Result<bool, String> {
        // A delayed worker must not catch up by playing old speech.
        let before = self.packets.len();
        self.packets
            .retain(|packet| now.duration_since(packet.received) <= MAX_PACKET_AGE);
        if self.packets.len() != before
            || self
                .last_playout
                .is_some_and(|last| now.duration_since(last) >= PAUSE_DELAY)
        {
            self.rebuffer();
        }
        let Some(first) = self.packets.front() else {
            return Ok(false);
        };
        let first_sequence = first.sequence;
        let first_received = first.received;
        let sequence = if let Some(next) = self.next.filter(|_| self.last_playout.is_some()) {
            if distance(first_sequence, next) < JITTER_PACKETS as i16 {
                next
            } else {
                // Conceal brief gaps, not a long discontinuity.
                self.decoder = None;
                self.stats.resets = self.stats.resets.saturating_add(1);
                first_sequence
            }
        } else if self.packets.len() >= START_PACKETS
            || now.duration_since(first_received) >= START_DELAY
        {
            first_sequence
        } else {
            return Ok(false);
        };
        self.next = Some(sequence.wrapping_add(1));

        if first_sequence == sequence {
            self.last_playout = Some(now);
            let packet = self.packets.pop_front().expect("front packet exists");
            self.stats.buffer_delay = now.saturating_duration_since(packet.received);
            // Empty input requests loss concealment for a gap before a queued packet.
            let payload = frame_payload(&packet.opus);
            let decoder = match &mut self.decoder {
                Some(decoder) => decoder,
                slot => slot.insert(
                    Decoder::new(OPUS_RATE, Channels::Mono)
                        .map_err(|error| format!("Could not start an Opus decoder: {error}"))?,
                ),
            };
            let decoded = decoder.decode_float(payload, pcm, false).ok() == Some(FRAME_SAMPLES);
            if decoded && payload.is_empty() {
                self.stats.plc_concealments = self.stats.plc_concealments.saturating_add(1);
            }
            return Ok(decoded);
        }

        // A one-frame gap can be recovered from the FEC data carried by the
        // next packet; larger gaps conceal with PLC until the gap closes.
        // shortcut: libopus does not expose LBRR presence, so a SILK/hybrid
        // packet without redundancy is still counted as FEC; upgrade if the
        // binding exposes opus_packet_has_lbrr.
        let fec = (distance(first_sequence, sequence) == 1)
            .then(|| self.packets.front())
            .flatten()
            .map(|packet| frame_payload(&packet.opus))
            .filter(|payload| !payload.is_empty() && packet_supports_fec(payload));
        let decoder = match &mut self.decoder {
            Some(decoder) => decoder,
            slot => slot.insert(
                Decoder::new(OPUS_RATE, Channels::Mono)
                    .map_err(|error| format!("Could not start an Opus decoder: {error}"))?,
            ),
        };
        if let Some(payload) = fec
            && decoder.decode_float(payload, pcm, true).ok() == Some(FRAME_SAMPLES)
        {
            self.stats.fec_recoveries = self.stats.fec_recoveries.saturating_add(1);
            return Ok(true);
        }
        let concealed = decoder.decode_float(&[], pcm, false).ok() == Some(FRAME_SAMPLES);
        if concealed {
            self.stats.plc_concealments = self.stats.plc_concealments.saturating_add(1);
        }
        Ok(concealed)
    }
}

fn packet_supports_fec(payload: &[u8]) -> bool {
    payload.first().is_some_and(|toc| (toc >> 3) < 16)
}

fn frame_payload(payload: &[u8]) -> &[u8] {
    if !payload.is_empty()
        && opus::packet::get_nb_samples(payload, OPUS_RATE).ok() != Some(FRAME_SAMPLES)
    {
        &[]
    } else {
        payload
    }
}

fn add_scaled(output: &mut [f32], pcm: &[f32], gain: f32) {
    for (mixed, sample) in output.iter_mut().zip(pcm) {
        *mixed += *sample * gain;
    }
}

fn distance(sequence: u16, anchor: u16) -> i16 {
    sequence.wrapping_sub(anchor) as i16
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, Mutex};

    #[test]
    fn gain_scales_and_zero_silences() {
        let pcm = [0.25, -0.5, 0.1];
        let mut output = [0.0; 3];
        add_scaled(&mut output, &pcm, 0.0);
        assert_eq!(output, [0.0, 0.0, 0.0]);
        add_scaled(&mut output, &pcm, 2.0);
        assert!((output[0] - 0.5).abs() < 1e-6);
        assert!((output[1] + 1.0).abs() < 1e-6);
        add_scaled(&mut output, &pcm, 1.0);
        assert!((output[0] - 0.75).abs() < 1e-6);
    }

    #[test]
    fn mixer_looks_up_gain_by_origin_and_member() {
        let gains: GainTable = Arc::new(Mutex::new(HashMap::from([
            (gain_key("https://a.example", "bob"), 0.0),
            (gain_key("https://a.example", "carol"), 2.0),
            (gain_key("https://a.example", "dave"), 9.0),
        ])));
        let table = gains.lock().unwrap();
        assert_eq!(
            table
                .get(&gain_key("https://a.example", "bob"))
                .copied()
                .map_or(1.0, clamp_gain),
            0.0
        );
        assert_eq!(
            table
                .get(&gain_key("https://a.example", "carol"))
                .copied()
                .map_or(1.0, clamp_gain),
            2.0
        );
        assert_eq!(
            table
                .get(&gain_key("https://a.example", "dave"))
                .copied()
                .map_or(1.0, clamp_gain),
            2.0
        );
        assert_eq!(
            table
                .get(&gain_key("https://b.example", "bob"))
                .copied()
                .map_or(1.0, clamp_gain),
            1.0
        );
    }

    fn encode_tone(frequency: f32, frames: usize) -> Vec<Vec<u8>> {
        use opus::{Application, Encoder};
        let mut encoder =
            Encoder::new(OPUS_RATE, Channels::Mono, Application::Voip).expect("encoder");
        let mut packets = Vec::new();
        for frame in 0..frames {
            let mut pcm = [0.0f32; FRAME_SAMPLES];
            for (i, sample) in pcm.iter_mut().enumerate() {
                let t = (frame * FRAME_SAMPLES + i) as f32 / OPUS_RATE as f32;
                *sample = (2.0 * std::f32::consts::PI * frequency * t).sin() * 0.4;
            }
            let mut packet = [0u8; 1500];
            let len = encoder.encode_float(&pcm, &mut packet).expect("encode");
            packets.push(packet[..len].to_vec());
        }
        packets
    }

    fn render_tracks_with(
        tracks: &[(&str, &[Vec<u8>])],
        gains: &GainTable,
        scope: &str,
        mut mixer: Mixer,
    ) -> Vec<[f32; FRAME_SAMPLES]> {
        let mut inbox = Inbox::default();
        for (offset, (member, packets)) in tracks.iter().enumerate() {
            for (index, packet) in packets.iter().enumerate() {
                inbox.push(
                    (offset + 1) as u32,
                    member,
                    (index + 1) as u16,
                    packet.clone(),
                );
            }
        }
        mixer.receive(&mut inbox);
        let mut frames = Vec::new();
        for _ in 0..tracks.iter().map(|(_, p)| p.len()).max().unwrap_or(0) {
            let mut output = [0.0; FRAME_SAMPLES];
            if !mixer.mix(&mut output, gains, scope).expect("mix") {
                break;
            }
            frames.push(output);
        }
        frames
    }

    fn render_tracks(
        tracks: &[(&str, &[Vec<u8>])],
        gains: &GainTable,
        scope: &str,
    ) -> Vec<[f32; FRAME_SAMPLES]> {
        render_tracks_with(tracks, gains, scope, Mixer::default())
    }

    fn max_difference(a: &[[f32; FRAME_SAMPLES]], b: &[[f32; FRAME_SAMPLES]]) -> f32 {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b)
            .flat_map(|(x, y)| x.iter().zip(y).map(|(s, t)| (s - t).abs()))
            .fold(0.0, f32::max)
    }

    fn rms(frames: &[[f32; FRAME_SAMPLES]]) -> f32 {
        let sum: f32 = frames
            .iter()
            .flat_map(|frame| frame.iter())
            .map(|sample| sample * sample)
            .sum();
        (sum / (frames.len() * FRAME_SAMPLES) as f32).sqrt()
    }

    fn table(entries: &[(&str, f32)]) -> GainTable {
        Arc::new(Mutex::new(
            entries
                .iter()
                .map(|(key, gain)| ((*key).to_owned(), *gain))
                .collect::<HashMap<_, _>>(),
        ))
    }

    #[test]
    fn two_member_streams_follow_per_member_gain_zero_two_and_reset() {
        let ann_packets = encode_tone(440.0, 4);
        let bob_packets = encode_tone(880.0, 4);
        let scope = "https://a.example";
        let ann_key = gain_key(scope, "ann");
        let bob_key = gain_key(scope, "bob");
        let both = [
            ("ann", ann_packets.as_slice()),
            ("bob", bob_packets.as_slice()),
        ];
        let ann_only = [("ann", ann_packets.as_slice())];
        let bob_only = [("bob", bob_packets.as_slice())];

        let default = table(&[]);
        let ann = render_tracks(&ann_only, &default, scope);
        let bob = render_tracks(&bob_only, &default, scope);
        let baseline = render_tracks(&both, &default, scope);
        assert_eq!(baseline.len(), 4);
        assert!(rms(&ann) > 0.05 && rms(&bob) > 0.05);
        let expected_sum: Vec<[f32; FRAME_SAMPLES]> = ann
            .iter()
            .zip(&bob)
            .map(|(a, b)| std::array::from_fn(|i| a[i] + b[i]))
            .collect();
        assert!(max_difference(&baseline, &expected_sum) < 1e-5);

        // Lower Ann to 0: only Bob remains audible.
        let ann_zero = table(&[(&ann_key, 0.0)]);
        let silenced = render_tracks(&both, &ann_zero, scope);
        assert!(max_difference(&silenced, &bob) < 1e-6);
        assert!(rms(&silenced) > 0.05);

        // Raise Ann to 2.0: Ann doubled, Bob unchanged, output louder overall.
        let ann_two = table(&[(&ann_key, 2.0)]);
        let boosted = render_tracks(&both, &ann_two, scope);
        let expected_boosted: Vec<[f32; FRAME_SAMPLES]> = ann
            .iter()
            .zip(&bob)
            .map(|(a, b)| std::array::from_fn(|i| a[i] * 2.0 + b[i]))
            .collect();
        assert!(max_difference(&boosted, &expected_boosted) < 1e-5);
        assert!(rms(&boosted) > rms(&baseline));

        // Reset Ann to 1.0 restores the baseline mix.
        let reset = table(&[(&ann_key, 1.0)]);
        assert!(max_difference(&render_tracks(&both, &reset, scope), &baseline) < 1e-6);

        // A different member's gain and another server's entry do not leak.
        let scoped = table(&[(&bob_key, 2.0), ("https://b.example|ann", 0.0)]);
        let scoped_mix = render_tracks(&both, &scoped, scope);
        let expected_scoped: Vec<[f32; FRAME_SAMPLES]> = ann
            .iter()
            .zip(&bob)
            .map(|(a, b)| std::array::from_fn(|i| a[i] + b[i] * 2.0))
            .collect();
        assert!(max_difference(&scoped_mix, &expected_scoped) < 1e-5);
    }

    #[test]
    fn boosted_members_stay_within_limiter_bounds() {
        let ann_packets = encode_tone(440.0, 4);
        let bob_packets = encode_tone(880.0, 4);
        let scope = "https://a.example";
        let gains = table(&[
            (&gain_key(scope, "ann"), 2.0),
            (&gain_key(scope, "bob"), 2.0),
        ]);
        let both = [
            ("ann", ann_packets.as_slice()),
            ("bob", bob_packets.as_slice()),
        ];
        let raw = render_tracks(&both, &gains, scope);
        assert!(
            raw.iter()
                .flat_map(|frame| frame.iter())
                .any(|sample| sample.abs() > 0.9)
        );
        let limited = render_tracks_with(&both, &gains, scope, Mixer::with_limiter());
        assert_eq!(limited.len(), raw.len());
        assert!(
            limited
                .iter()
                .flat_map(|frame| frame.iter())
                .all(|sample| sample.is_finite() && sample.abs() <= 0.891_251 + 1e-6)
        );
    }

    #[test]
    fn persisted_gains_apply_after_restart_and_other_server_defaults() {
        use crate::profile::Profile;

        let dir = tempfile::tempdir().unwrap();
        let mut profile = Profile::new(dir.path().to_owned());
        profile.load().ok().expect("profile load");
        let scope = "https://a.example";
        let ann_key = gain_key(scope, "ann");
        let bob_key = gain_key(scope, "bob");
        profile
            .save_member_gains(&HashMap::from([
                (ann_key.clone(), 0.0),
                (bob_key.clone(), 2.0),
            ]))
            .unwrap();
        drop(profile);

        // Reopen the profile as on restart/rejoin and load into a fresh table.
        let reopened = Profile::new(dir.path().to_owned());
        let loaded = reopened
            .load_member_gains()
            .ok()
            .expect("load persisted gains");
        let gains: GainTable = Arc::new(Mutex::new(loaded));

        let ann_packets = encode_tone(440.0, 4);
        let bob_packets = encode_tone(880.0, 4);
        let both = [
            ("ann", ann_packets.as_slice()),
            ("bob", bob_packets.as_slice()),
        ];
        let bob_only = [("bob", bob_packets.as_slice())];
        let default = table(&[]);
        let bob = render_tracks(&bob_only, &default, scope);
        let expected_bob_twice: Vec<[f32; FRAME_SAMPLES]> = bob
            .iter()
            .map(|frame| std::array::from_fn(|i| frame[i] * 2.0))
            .collect();
        let mix = render_tracks(&both, &gains, scope);
        assert!(max_difference(&mix, &expected_bob_twice) < 1e-5);

        // Same member ids on another server use defaults until given their own gains.
        let other = "https://b.example";
        let ann_other = render_tracks(&both, &gains, other);
        let expected_other: Vec<[f32; FRAME_SAMPLES]> = render_tracks(
            &[
                ("ann", ann_packets.as_slice()),
                ("bob", bob_packets.as_slice()),
            ],
            &default,
            other,
        );
        assert!(max_difference(&ann_other, &expected_other) < 1e-5);
    }

    fn encode_voice_tone(frequency: f32, frames: usize) -> Vec<Vec<u8>> {
        let mut encoder = crate::audio::voice_encoder().expect("voice encoder");
        let mut packets = Vec::new();
        for frame in 0..frames {
            let mut pcm = [0.0_f32; FRAME_SAMPLES];
            for (index, sample) in pcm.iter_mut().enumerate() {
                let t = (frame * FRAME_SAMPLES + index) as f32 / OPUS_RATE as f32;
                *sample = (2.0 * std::f32::consts::PI * frequency * t).sin() * 0.4;
            }
            let mut packet = [0_u8; 1500];
            let len = encoder.encode_float(&pcm, &mut packet).expect("encode");
            packets.push(packet[..len].to_vec());
        }
        packets
    }

    fn source_from(kept: &[(u16, &[u8])], now: Instant) -> Source {
        let mut source = Source {
            revision: 1,
            member_id: "ann".to_owned(),
            packets: VecDeque::new(),
            decoder: None,
            next: None,
            last_playout: None,
            stats: SourceStats::default(),
        };
        for (sequence, opus) in kept {
            source.push(Packet {
                sequence: *sequence,
                opus: opus.to_vec(),
                received: now,
            });
        }
        source
    }

    #[test]
    fn fec_recovers_one_missing_frame_without_consuming_the_next() {
        let frames = encode_voice_tone(440.0, 5);
        let now = Instant::now();
        let kept = [
            (1_u16, frames[0].as_slice()),
            (3, frames[2].as_slice()),
            (4, frames[3].as_slice()),
            (5, frames[4].as_slice()),
        ];
        let mut source = source_from(&kept, now);
        let mut pcm = [0.0; FRAME_SAMPLES];
        assert!(source.decode(now, &mut pcm).unwrap());
        assert_eq!(source.next, Some(2));

        let mut recovered = [0.0; FRAME_SAMPLES];
        assert!(source.decode(now, &mut recovered).unwrap());
        assert_eq!(source.next, Some(3));
        assert_eq!(source.packets.front().unwrap().sequence, 3);

        let mut reference = Decoder::new(OPUS_RATE, Channels::Mono).unwrap();
        let mut discard = [0.0; FRAME_SAMPLES];
        assert_eq!(
            reference
                .decode_float(&frames[0], &mut discard, false)
                .unwrap(),
            FRAME_SAMPLES
        );
        let mut expected = [0.0; FRAME_SAMPLES];
        assert_eq!(
            reference
                .decode_float(&frames[2], &mut expected, true)
                .unwrap(),
            FRAME_SAMPLES
        );
        assert_eq!(recovered, expected);
        let recovered_rms = (recovered.iter().map(|sample| sample * sample).sum::<f32>()
            / FRAME_SAMPLES as f32)
            .sqrt();
        assert!(recovered_rms > 0.05, "FEC recovery must not be silent");

        let mut plc_reference = Decoder::new(OPUS_RATE, Channels::Mono).unwrap();
        let mut plc = [0.0; FRAME_SAMPLES];
        assert_eq!(
            plc_reference
                .decode_float(&frames[0], &mut plc, false)
                .unwrap(),
            FRAME_SAMPLES
        );
        assert_eq!(
            plc_reference.decode_float(&[], &mut plc, false).unwrap(),
            FRAME_SAMPLES
        );
        assert_ne!(recovered, plc, "voice profile must carry and use FEC");

        // The following packet is still consumed on the next frame.
        assert!(source.decode(now, &mut pcm).unwrap());
        assert_eq!(source.next, Some(4));
        assert_eq!(source.packets.front().unwrap().sequence, 4);
    }

    #[test]
    fn multi_frame_gap_conceals_then_uses_fec_before_resync() {
        let frames = encode_voice_tone(660.0, 6);
        let now = Instant::now();
        let kept = [
            (1_u16, frames[0].as_slice()),
            (4, frames[3].as_slice()),
            (5, frames[4].as_slice()),
            (6, frames[5].as_slice()),
        ];
        let mut source = source_from(&kept, now);
        let mut pcm = [0.0; FRAME_SAMPLES];
        assert!(source.decode(now, &mut pcm).unwrap());
        assert_eq!(source.next, Some(2));
        assert!(source.decode(now, &mut pcm).unwrap());
        assert_eq!(source.next, Some(3));
        assert_eq!(source.packets.front().unwrap().sequence, 4);

        let mut reference = Decoder::new(OPUS_RATE, Channels::Mono).unwrap();
        let mut discard = [0.0; FRAME_SAMPLES];
        reference
            .decode_float(&frames[0], &mut discard, false)
            .unwrap();
        let mut expected_plc = [0.0; FRAME_SAMPLES];
        reference
            .decode_float(&[], &mut expected_plc, false)
            .unwrap();
        assert_eq!(pcm, expected_plc, "a two-frame gap starts with PLC");

        assert!(source.decode(now, &mut pcm).unwrap());
        assert_eq!(source.next, Some(4));
        assert_eq!(source.packets.front().unwrap().sequence, 4);
        let mut expected_fec = [0.0; FRAME_SAMPLES];
        reference
            .decode_float(&frames[3], &mut expected_fec, true)
            .unwrap();
        assert_eq!(pcm, expected_fec);

        assert!(source.decode(now, &mut pcm).unwrap());
        assert_eq!(source.next, Some(5));
        assert_eq!(source.packets.front().unwrap().sequence, 5);
    }

    #[test]
    fn source_stats_count_fec_and_buffer_delay() {
        let frames = encode_voice_tone(440.0, 5);
        let received = Instant::now();
        let kept = [
            (1_u16, frames[0].as_slice()),
            (3, frames[2].as_slice()),
            (4, frames[3].as_slice()),
            (5, frames[4].as_slice()),
        ];
        let mut source = source_from(&kept, received);
        let mut pcm = [0.0; FRAME_SAMPLES];
        let play = received + Duration::from_millis(10);
        assert!(source.decode(play, &mut pcm).unwrap());
        assert_eq!(source.stats.buffer_delay, Duration::from_millis(10));

        let play_fec = play + Duration::from_millis(20);
        assert!(source.decode(play_fec, &mut pcm).unwrap());
        assert_eq!(source.stats.fec_recoveries, 1);
        assert_eq!(source.stats.plc_concealments, 0);

        let play_real = play_fec + Duration::from_millis(20);
        assert!(source.decode(play_real, &mut pcm).unwrap());
        assert_eq!(source.stats.fec_recoveries, 1);
        assert_eq!(source.stats.plc_concealments, 0);
        assert_eq!(source.stats.resets, 0);
        assert_eq!(source.stats.buffer_delay, Duration::from_millis(50));
    }

    #[test]
    fn source_stats_count_plc_and_resets() {
        let frames = encode_voice_tone(660.0, 6);
        let received = Instant::now();
        let kept = [
            (1_u16, frames[0].as_slice()),
            (4, frames[3].as_slice()),
            (5, frames[4].as_slice()),
            (6, frames[5].as_slice()),
        ];
        let mut source = source_from(&kept, received);
        let mut pcm = [0.0; FRAME_SAMPLES];
        let play = received + Duration::from_millis(10);
        assert!(source.decode(play, &mut pcm).unwrap());
        assert!(
            source
                .decode(play + Duration::from_millis(20), &mut pcm)
                .unwrap()
        );
        assert_eq!(source.stats.plc_concealments, 1);
        assert!(
            source
                .decode(play + Duration::from_millis(40), &mut pcm)
                .unwrap()
        );
        assert_eq!(source.stats.fec_recoveries, 1);
        assert!(
            source
                .decode(play + Duration::from_millis(60), &mut pcm)
                .unwrap()
        );
        assert_eq!(source.stats.resets, 0);

        source.push(Packet {
            sequence: 20,
            opus: frames[1].clone(),
            received,
        });
        assert_eq!(source.stats.resets, 1);
    }

    #[test]
    fn celt_only_packets_count_as_plc_not_fec() {
        use opus::{Application, Encoder};

        let mut encoder =
            Encoder::new(OPUS_RATE, Channels::Mono, Application::LowDelay).expect("encoder");
        let mut packet = [0_u8; 1500];
        let len = encoder
            .encode_float(&[0.1; FRAME_SAMPLES], &mut packet)
            .expect("encode");
        let celt = packet[..len].to_vec();
        assert!(!packet_supports_fec(&celt));

        let received = Instant::now();
        let kept = [
            (1_u16, celt.as_slice()),
            (3, celt.as_slice()),
            (4, celt.as_slice()),
            (5, celt.as_slice()),
        ];
        let mut source = source_from(&kept, received);
        let mut pcm = [0.0; FRAME_SAMPLES];
        let play = received + Duration::from_millis(10);
        assert!(source.decode(play, &mut pcm).unwrap());
        assert!(
            source
                .decode(play + Duration::from_millis(20), &mut pcm)
                .unwrap()
        );
        assert_eq!(source.stats.fec_recoveries, 0);
        assert_eq!(source.stats.plc_concealments, 1);
    }

    #[test]
    fn mixer_publishes_receipt_stats_per_stream() {
        let packets = encode_tone(440.0, 3);
        let mut inbox = Inbox::default();
        inbox.push(7, "ann", 1, packets[0].clone());
        inbox.push(7, "ann", 3, packets[1].clone());
        inbox.push(7, "ann", 4, packets[2].clone());
        let mut mixer = Mixer::with_limiter();
        mixer.receive(&mut inbox);
        let gains: GainTable = Arc::new(Mutex::new(HashMap::new()));
        let mut output = [0.0; FRAME_SAMPLES];
        assert!(mixer.mix(&mut output, &gains, "scope").expect("mix"));
        let stats = mixer.stats_snapshot();
        let ann = stats.get(&7).expect("ann stats");
        assert_eq!(ann.packets_received, 3);
        assert_eq!(ann.sequence_gaps, 1);
        assert!(!stats.contains_key(&8));
    }

    #[test]
    fn inbox_gaps_ignore_late_and_locally_dropped_packets() {
        let mut inbox = Inbox::default();
        for sequence in [1_u16, 2, 3, 5, 4, 6, 7, 8] {
            inbox.push(7, "ann", sequence, vec![0xF8]);
        }
        let mut mixer = Mixer::default();
        mixer.receive(&mut inbox);
        let stats = mixer.stats_snapshot();
        let ann = stats.get(&7).expect("ann stats");
        assert_eq!(ann.packets_received, 8);
        assert_eq!(ann.sequence_gaps, 1);
    }

    #[test]
    fn unexpected_sample_count_falls_back_to_plc_and_resyncs() {
        use opus::{Application, Encoder};

        let frames = encode_voice_tone(880.0, 4);
        let mut ten_ms = Encoder::new(OPUS_RATE, Channels::Mono, Application::Voip).unwrap();
        let mut packet = [0_u8; 1500];
        let len = ten_ms
            .encode_float(&[0.2; 480], &mut packet)
            .expect("10 ms encode");
        let short = packet[..len].to_vec();
        assert!(frame_payload(&short).is_empty());

        let now = Instant::now();
        let kept = [
            (1_u16, frames[0].as_slice()),
            (3, short.as_slice()),
            (4, frames[1].as_slice()),
            (5, frames[2].as_slice()),
        ];
        let mut source = source_from(&kept, now);
        let mut pcm = [0.0; FRAME_SAMPLES];
        assert!(source.decode(now, &mut pcm).unwrap());
        assert!(source.decode(now, &mut pcm).unwrap());
        assert_eq!(source.next, Some(3));
        assert_eq!(source.packets.front().unwrap().sequence, 3);
        assert!(source.decode(now, &mut pcm).unwrap());
        assert_eq!(source.next, Some(4));
        assert!(source.decode(now, &mut pcm).unwrap());
        assert_eq!(source.next, Some(5));
        assert_eq!(source.packets.front().unwrap().sequence, 5);
    }
}
