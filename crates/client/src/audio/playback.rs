use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use opus::{Channels, Decoder};

use super::{FRAME_SAMPLES, GainTable, OPUS_RATE, clamp_gain, gain_key};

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
            }
        });
        if source.member_id != member_id {
            source.member_id = member_id.to_owned();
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
}

struct Packet {
    sequence: u16,
    opus: Vec<u8>,
    received: Instant,
}

#[derive(Default)]
pub(super) struct Mixer {
    sources: HashMap<u32, Source>,
}

impl Mixer {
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
                });
                if source.member_id != pending.member_id {
                    source.member_id = pending.member_id.clone();
                }
                for packet in pending.packets.drain(..) {
                    source.push(packet);
                }
            }
        }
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
        let sequence = if let Some(next) = self.next.filter(|_| self.last_playout.is_some()) {
            if distance(first.sequence, next) < JITTER_PACKETS as i16 {
                next
            } else {
                // Conceal brief gaps, not a long discontinuity.
                self.decoder = None;
                first.sequence
            }
        } else if self.packets.len() >= START_PACKETS
            || now.duration_since(first.received) >= START_DELAY
        {
            first.sequence
        } else {
            return Ok(false);
        };
        self.next = Some(sequence.wrapping_add(1));

        let packet = if first.sequence == sequence {
            self.last_playout = Some(now);
            self.packets.pop_front()
        } else {
            None
        };
        let payload = packet
            .as_ref()
            .map_or(&[][..], |packet| packet.opus.as_slice());
        // Empty input requests loss concealment for a gap before a queued packet.
        let payload = if !payload.is_empty()
            && opus::packet::get_nb_samples(payload, OPUS_RATE).ok() != Some(FRAME_SAMPLES)
        {
            &[]
        } else {
            payload
        };
        let decoder = match &mut self.decoder {
            Some(decoder) => decoder,
            slot => slot.insert(
                Decoder::new(OPUS_RATE, Channels::Mono)
                    .map_err(|error| format!("Could not start an Opus decoder: {error}"))?,
            ),
        };
        Ok(decoder.decode_float(payload, pcm, false).ok() == Some(FRAME_SAMPLES))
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
    use std::collections::HashMap;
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
}
