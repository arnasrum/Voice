use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use opus::Channels;

use super::{
    FRAME_SAMPLES, GainTable, OPUS_RATE, STEREO_SAMPLES, clamp_gain, gain_key, limiter::Limiter,
    opus_ext::Decoder, stats::SourceStats,
};

const QUEUE_PACKETS: usize = 20;
const START_PACKETS: usize = 2;
const START_DELAY: Duration = Duration::from_millis(40);
const MIN_TARGET_DELAY: Duration = Duration::from_millis(40);
const MAX_TARGET_DELAY: Duration = Duration::from_millis(200);
const TARGET_DECREASE_STEP: Duration = Duration::from_millis(2);
const JITTER_MULTIPLIER: u32 = 4;
const MAX_JITTER_SAMPLE: Duration = Duration::from_millis(40);
const JITTER_GROWTH_MIN_SPEED: f32 = 0.90;
const JITTER_GROWTH_GAIN: f32 = 3.0;
const PAUSE_DELAY: Duration = Duration::from_millis(240);
const MAX_PACKET_AGE: Duration = Duration::from_millis(500);
const MAX_PAYLOAD_BYTES: usize = 1500;
const FRAME_DURATION: Duration = Duration::from_millis(20);
const DISCONTINUITY_PACKETS: i16 = 12;
const DRIFT_WARMUP_FRAMES: u32 = 8;
const DRIFT_MIN_SPEED: f32 = 0.98;
const DRIFT_MAX_SPEED: f32 = 1.02;
const DRIFT_DEADBAND: Duration = Duration::from_millis(10);
const DRIFT_GAIN: f32 = 0.5;
const DRIFT_SMOOTHING: f32 = 0.1;
const RESAMPLE_HALF_TAPS: usize = 8;
const RESAMPLE_TAPS: usize = RESAMPLE_HALF_TAPS * 2;
const RESAMPLE_HISTORY: usize = RESAMPLE_TAPS - 2;
const RESAMPLE_FUTURE: usize = 2;
const RESAMPLE_PHASES: usize = 512;
const RESAMPLE_CUTOFF: f64 = 0.9;

#[derive(Default)]
pub(super) struct Inbox {
    sources: HashMap<u32, Pending>,
    revision: u64,
}

impl Inbox {
    #[cfg(test)]
    pub(super) fn push(&mut self, stream: u32, member_id: &str, sequence: u16, opus: Vec<u8>) {
        self.push_with_channels(stream, member_id, sequence, opus, 1);
    }

    pub(super) fn push_with_channels(
        &mut self,
        stream: u32,
        member_id: &str,
        sequence: u16,
        opus: Vec<u8>,
        channels: usize,
    ) {
        self.insert(stream, member_id, sequence, opus, Instant::now(), channels);
    }

    #[cfg(test)]
    pub(super) fn push_at(
        &mut self,
        stream: u32,
        member_id: &str,
        sequence: u16,
        opus: Vec<u8>,
        received: Instant,
    ) {
        self.insert(stream, member_id, sequence, opus, received, 1);
    }

    fn insert(
        &mut self,
        stream: u32,
        member_id: &str,
        sequence: u16,
        opus: Vec<u8>,
        received: Instant,
        channels: usize,
    ) {
        if opus.is_empty() || opus.len() > MAX_PAYLOAD_BYTES {
            return;
        }
        let revision = &mut self.revision;
        let source = self.sources.entry(stream).or_insert_with(|| {
            *revision = revision.wrapping_add(1);
            Pending {
                revision: *revision,
                member_id: member_id.to_owned(),
                channels: channels.clamp(1, 2),
                packets: VecDeque::with_capacity(QUEUE_PACKETS),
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
        if source.packets.len() >= QUEUE_PACKETS {
            source.packets.pop_front();
        }
        source.packets.push_back(Packet {
            sequence,
            opus,
            received,
        });
    }

    pub(super) fn remove(&mut self, stream: u32) {
        self.sources.remove(&stream);
    }
}

struct Pending {
    revision: u64,
    member_id: String,
    channels: usize,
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

    pub(super) fn max_target_delay_ms(&self) -> u32 {
        self.sources
            .values()
            .map(|source| source.target_delay)
            .max()
            .unwrap_or(MIN_TARGET_DELAY)
            .as_millis()
            .try_into()
            .unwrap_or(u32::MAX)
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
                let source = self.sources.entry(id).or_insert_with(|| {
                    Source::new(
                        pending.revision,
                        pending.member_id.clone(),
                        pending.channels,
                    )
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

    #[cfg(test)]
    pub(super) fn mix(
        &mut self,
        output: &mut [f32; FRAME_SAMPLES],
        gains: &GainTable,
        gain_origin: &str,
    ) -> Result<bool, String> {
        self.mix_at(Instant::now(), output, gains, gain_origin)
    }

    #[cfg(test)]
    fn mix_at(
        &mut self,
        now: Instant,
        output: &mut [f32; FRAME_SAMPLES],
        gains: &GainTable,
        gain_origin: &str,
    ) -> Result<bool, String> {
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

    pub(super) fn mix_stereo(
        &mut self,
        output: &mut [f32; STEREO_SAMPLES],
        gains: &GainTable,
        gain_origin: &str,
    ) -> Result<bool, String> {
        self.mix_stereo_at(Instant::now(), output, gains, gain_origin)
    }

    fn mix_stereo_at(
        &mut self,
        now: Instant,
        output: &mut [f32; STEREO_SAMPLES],
        gains: &GainTable,
        gain_origin: &str,
    ) -> Result<bool, String> {
        let mut pcm = [0.0; STEREO_SAMPLES];
        output.fill(0.0);
        let mut audible = false;
        let table = gains.lock().unwrap();
        for source in self.sources.values_mut() {
            let length = FRAME_SAMPLES * source.channels;
            if source.decode(now, &mut pcm[..length])? {
                let gain = table
                    .get(&gain_key(gain_origin, &source.member_id))
                    .copied()
                    .map_or(1.0, clamp_gain);
                if source.channels == 1 {
                    for (frame, sample) in output.chunks_exact_mut(2).zip(&pcm[..FRAME_SAMPLES]) {
                        let sample = sample * gain;
                        frame[0] += sample;
                        frame[1] += sample;
                    }
                } else {
                    for (mixed, sample) in output.iter_mut().zip(&pcm[..length]) {
                        *mixed += sample * gain;
                    }
                }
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
    channels: usize,
    packets: VecDeque<Packet>,
    decoder: Option<Decoder>,
    next: Option<u16>,
    last_playout: Option<Instant>,
    started: bool,
    pcm: VecDeque<f32>,
    history: [[f32; RESAMPLE_HISTORY]; 2],
    phase: f32,
    drift_speed: f32,
    playout_frames: u32,
    jitter: Duration,
    target_delay: Duration,
    last_arrival: Option<(u16, Instant)>,
    last_received: Option<Instant>,
    empty_concealed: Option<u16>,
    high_water: Option<u16>,
    dred_for: Option<u16>,
    dred_available: i32,
    stats: SourceStats,
}

impl Source {
    fn new(revision: u64, member_id: String, channels: usize) -> Self {
        Self {
            revision,
            member_id,
            channels,
            packets: VecDeque::with_capacity(QUEUE_PACKETS),
            decoder: None,
            next: None,
            last_playout: None,
            started: false,
            pcm: VecDeque::with_capacity(STEREO_SAMPLES + RESAMPLE_TAPS * channels),
            history: [[0.0; RESAMPLE_HISTORY]; 2],
            phase: 0.0,
            drift_speed: 1.0,
            playout_frames: 0,
            jitter: Duration::ZERO,
            target_delay: MIN_TARGET_DELAY,
            last_arrival: None,
            last_received: None,
            empty_concealed: None,
            high_water: None,
            dred_for: None,
            dred_available: 0,
            stats: SourceStats::default(),
        }
    }

    fn push(&mut self, packet: Packet) {
        let sequence = packet.sequence;
        if let Some(watermark) = self.high_water {
            let offset = distance(sequence, watermark);
            if offset < 0 {
                let concealed = self
                    .empty_concealed
                    .is_some_and(|first| distance(sequence, first) >= 0);
                if self.started
                    && self.packets.is_empty()
                    && concealed
                    && offset >= -DISCONTINUITY_PACKETS
                {
                    self.next = Some(sequence);
                    self.high_water = Some(sequence);
                    self.decoder = None;
                    self.dred_for = None;
                    self.dred_available = 0;
                    self.pcm.clear();
                    self.clear_history();
                    self.phase = 0.0;
                    self.empty_concealed = None;
                    self.stats.resets = self.stats.resets.saturating_add(1);
                } else {
                    return;
                }
            }
        }
        if self.started
            && let Some(next) = self.next
            && distance(sequence, next) >= DISCONTINUITY_PACKETS
        {
            self.packets.clear();
            self.rebuffer();
            self.high_water = Some(sequence);
        }
        let position = self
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
        self.observe_arrival(sequence, packet.received);
        self.last_received = Some(match self.last_received {
            Some(last) if last > packet.received => last,
            _ => packet.received,
        });
        if self.packets.len() >= QUEUE_PACKETS {
            self.packets.pop_front();
        }
        let position = self
            .packets
            .iter()
            .position(|queued| distance(queued.sequence, sequence) >= 0)
            .unwrap_or(self.packets.len());
        self.packets.insert(position, packet);
        self.refresh_target();
    }

    fn observe_arrival(&mut self, sequence: u16, received: Instant) {
        if let Some((last_sequence, last_received)) = self.last_arrival {
            let delta = distance(sequence, last_sequence);
            let steps = delta.unsigned_abs();
            if steps > 0 && steps <= QUEUE_PACKETS as u16 {
                let expected = FRAME_DURATION * u32::from(steps);
                let actual = received.saturating_duration_since(last_received);
                // An isolated delayed arrival can disturb two samples, not warrant a new cushion.
                let deviation = if delta > 0 {
                    actual.abs_diff(expected)
                } else {
                    actual.saturating_add(expected)
                }
                .min(MAX_JITTER_SAMPLE);
                if deviation > self.jitter {
                    self.jitter += (deviation - self.jitter) / 16;
                } else {
                    self.jitter -= (self.jitter - deviation) / 32;
                }
            }
        }
        self.last_arrival = Some((sequence, received));
    }

    fn refresh_target(&mut self) {
        let raw = MIN_TARGET_DELAY
            .saturating_add(self.jitter * JITTER_MULTIPLIER)
            .min(MAX_TARGET_DELAY);
        if raw > self.target_delay {
            self.target_delay = raw;
        } else if self.target_delay > raw {
            self.target_delay = self
                .target_delay
                .saturating_sub(TARGET_DECREASE_STEP)
                .max(raw);
        }
    }

    fn rebuffer(&mut self) {
        self.decoder = None;
        self.dred_for = None;
        self.dred_available = 0;
        self.next = None;
        self.started = false;
        self.pcm.clear();
        self.clear_history();
        self.phase = 0.0;
        self.drift_speed = 1.0;
        self.playout_frames = 0;
        self.jitter = Duration::ZERO;
        self.target_delay = MIN_TARGET_DELAY;
        self.last_arrival = None;
        self.last_received = None;
        self.empty_concealed = None;
        self.stats.resets = self.stats.resets.saturating_add(1);
    }

    fn update_drift(&mut self) {
        if self.playout_frames < DRIFT_WARMUP_FRAMES {
            return;
        }
        // Counting resampler lookahead for clock drift would hide a draining packet queue.
        let buffered = FRAME_DURATION * self.packets.len() as u32;
        let error = buffered.abs_diff(self.target_delay);
        let mut desired = if error <= DRIFT_DEADBAND {
            1.0
        } else {
            let correction = ((error - DRIFT_DEADBAND).as_secs_f32() * DRIFT_GAIN)
                .clamp(DRIFT_MIN_SPEED - 1.0, DRIFT_MAX_SPEED - 1.0);
            if buffered > self.target_delay {
                1.0 + correction
            } else {
                1.0 - correction
            }
        };
        if self.target_delay > MIN_TARGET_DELAY + FRAME_DURATION {
            // Build cushion without replaying speech or advancing the decoder through a hold.
            let staged = FRAME_DURATION
                .mul_f32((self.pcm.len() / self.channels) as f32 / FRAME_SAMPLES as f32);
            let deficit = self
                .target_delay
                .saturating_sub(buffered + staged + FRAME_DURATION);
            let speed =
                (1.0 - deficit.as_secs_f32() * JITTER_GROWTH_GAIN).max(JITTER_GROWTH_MIN_SPEED);
            desired = desired.min(speed);
        }
        self.drift_speed += (desired - self.drift_speed) * DRIFT_SMOOTHING;
        if (self.drift_speed - 1.0).abs() < 0.0001 {
            self.drift_speed = 1.0;
        }
    }

    fn decode(&mut self, now: Instant, output: &mut [f32]) -> Result<bool, String> {
        let frame_samples = FRAME_SAMPLES * self.channels;
        if output.len() != frame_samples {
            return Err("Playback output frame has the wrong channel count.".to_owned());
        }
        // A delayed worker must not catch up by playing old speech.
        let before = self.packets.len();
        self.packets
            .retain(|packet| now.saturating_duration_since(packet.received) <= MAX_PACKET_AGE);
        let stale = self.packets.len() != before;
        let paused = (self.started || !self.packets.is_empty())
            && self
                .last_playout
                .is_some_and(|last| now.saturating_duration_since(last) >= PAUSE_DELAY);
        if stale {
            self.rebuffer();
            self.packets.clear();
            self.last_playout = None;
            return Ok(false);
        }
        if paused {
            self.rebuffer();
            self.packets
                .retain(|packet| now.saturating_duration_since(packet.received) < PAUSE_DELAY);
            self.last_playout = if self.packets.is_empty() {
                None
            } else {
                Some(now)
            };
        }
        if !self.started {
            let Some(first) = self.packets.front() else {
                return Ok(false);
            };
            if self.packets.len() < START_PACKETS
                && now.saturating_duration_since(first.received) < START_DELAY
            {
                return Ok(false);
            }
            self.started = true;
            self.next = Some(first.sequence);
            self.high_water = Some(first.sequence);
            self.playout_frames = 0;
            self.drift_speed = 1.0;
            self.phase = 0.0;
            self.empty_concealed = None;
            self.pcm.clear();
            self.clear_history();
        }
        if self.packets.is_empty()
            && self
                .last_received
                .is_some_and(|last| now.saturating_duration_since(last) >= PAUSE_DELAY)
        {
            self.rebuffer();
            self.last_playout = None;
            return Ok(false);
        }
        self.update_drift();
        let speed = self.drift_speed;
        if (speed - 1.0).abs() < f32::EPSILON && self.phase.abs() < 1e-6 && self.pcm.is_empty() {
            let mut frame = [0.0; STEREO_SAMPLES];
            if !self.produce_frame(now, &mut frame[..frame_samples])? {
                self.rebuffer();
                return Ok(false);
            }
            output.copy_from_slice(&frame[..frame_samples]);
            for channel in 0..self.channels {
                for index in 0..RESAMPLE_HISTORY {
                    self.history[channel][index] =
                        frame[(FRAME_SAMPLES - RESAMPLE_HISTORY + index) * self.channels + channel];
                }
            }
        } else {
            let table = resample_table();
            for frame in output.chunks_exact_mut(self.channels) {
                while self.pcm.len() < RESAMPLE_FUTURE * self.channels {
                    let mut decoded = [0.0; STEREO_SAMPLES];
                    if !self.produce_frame(now, &mut decoded[..frame_samples])? {
                        self.rebuffer();
                        return Ok(false);
                    }
                    self.pcm.extend(&decoded[..frame_samples]);
                }
                self.resample_frame(table, speed, frame);
            }
        }
        self.last_playout = Some(now);
        self.playout_frames = self.playout_frames.saturating_add(1);
        Ok(true)
    }

    fn clear_history(&mut self) {
        for history in &mut self.history {
            history.fill(0.0);
        }
    }

    #[cfg(test)]
    fn resample(&mut self, table: &[[f32; RESAMPLE_TAPS]], speed: f32) -> f32 {
        let mut output = [0.0];
        self.resample_frame(table, speed, &mut output);
        output[0]
    }

    fn resample_frame(&mut self, table: &[[f32; RESAMPLE_TAPS]], speed: f32, output: &mut [f32]) {
        let channels = self.channels;
        let index = ((self.phase * RESAMPLE_PHASES as f32) as usize).min(RESAMPLE_PHASES - 1);
        let kernel = &table[index];
        // Kernel is delayed by RESAMPLE_HALF_TAPS - 1 samples so it only needs
        // two pcm samples, matching the linear path's decoder lookahead.
        for (channel, out) in output.iter_mut().enumerate().take(channels) {
            let mut value = 0.0_f32;
            for (tap, prior) in kernel[..RESAMPLE_HISTORY]
                .iter()
                .zip(&self.history[channel])
            {
                value += tap * prior;
            }
            for (step, tap) in kernel[RESAMPLE_HISTORY..].iter().enumerate() {
                value += tap * self.pcm[step * channels + channel];
            }
            *out = value;
        }
        self.phase += speed;
        while self.phase >= 1.0 {
            self.phase -= 1.0;
            for channel in 0..channels {
                if let Some(sample) = self.pcm.pop_front() {
                    self.history[channel].copy_within(1.., 0);
                    self.history[channel][RESAMPLE_HISTORY - 1] = sample;
                }
            }
        }
    }

    fn produce_frame(&mut self, now: Instant, pcm: &mut [f32]) -> Result<bool, String> {
        let channels = self.channels;
        if pcm.len() != FRAME_SAMPLES * channels {
            return Err("Playback decoder frame has the wrong channel count.".to_owned());
        }
        let opus_channels = if channels == 2 {
            Channels::Stereo
        } else {
            Channels::Mono
        };
        let Some(next) = self.next else {
            return Ok(false);
        };
        let first_sequence = self.packets.front().map(|packet| packet.sequence);
        let sequence = match first_sequence {
            Some(first) if distance(first, next) < DISCONTINUITY_PACKETS => next,
            Some(first) => {
                self.decoder = None;
                self.dred_for = None;
                self.dred_available = 0;
                self.stats.resets = self.stats.resets.saturating_add(1);
                first
            }
            None => next,
        };
        self.next = Some(sequence.wrapping_add(1));
        self.high_water = self.next;

        if first_sequence == Some(sequence) {
            self.empty_concealed = None;
            self.dred_for = None;
            self.dred_available = 0;
            let packet = self.packets.pop_front().expect("front packet exists");
            self.stats.buffer_delay = now.saturating_duration_since(packet.received);
            // Empty input requests loss concealment for a gap before a queued packet.
            let payload = frame_payload(&packet.opus);
            let decoder = match &mut self.decoder {
                Some(decoder) => decoder,
                slot => slot.insert(
                    Decoder::new(OPUS_RATE, opus_channels)
                        .map_err(|error| format!("Could not start an Opus decoder: {error}"))?,
                ),
            };
            let decoded = decoder.decode_float(payload, pcm, false).ok() == Some(FRAME_SAMPLES);
            if decoded && payload.is_empty() {
                self.stats.plc_concealments = self.stats.plc_concealments.saturating_add(1);
            }
            return Ok(decoded);
        }

        // A one-frame gap can be recovered from the LBRR data carried by the
        // next packet; DRED covers multi-frame and non-LBRR gaps, then PLC.
        let fec = first_sequence
            .filter(|first| distance(*first, sequence) == 1)
            .and_then(|_| self.packets.front())
            .map(|packet| frame_payload(&packet.opus))
            .filter(|payload| !payload.is_empty() && packet_supports_fec(payload));
        let decoder = match &mut self.decoder {
            Some(decoder) => decoder,
            slot => slot.insert(
                Decoder::new(OPUS_RATE, opus_channels)
                    .map_err(|error| format!("Could not start an Opus decoder: {error}"))?,
            ),
        };
        if let Some(payload) = fec
            && decoder.decode_float(payload, pcm, true).ok() == Some(FRAME_SAMPLES)
        {
            self.stats.fec_recoveries = self.stats.fec_recoveries.saturating_add(1);
            return Ok(true);
        }
        if let (Some(first), Some(front)) = (first_sequence, self.packets.front()) {
            let gap = distance(first, sequence);
            let offset = i32::from(gap) * FRAME_SAMPLES as i32;
            if gap > 0 && gap <= 104 {
                if self.dred_for != Some(first) {
                    self.dred_for = Some(first);
                    self.dred_available = decoder
                        .parse_dred(&front.opus, (104 * FRAME_SAMPLES) as i32, OPUS_RATE as i32)
                        .unwrap_or(0);
                }
                if self.dred_available >= offset
                    && decoder.decode_dred(offset, pcm, FRAME_SAMPLES).ok() == Some(FRAME_SAMPLES)
                {
                    self.stats.dred_recoveries = self.stats.dred_recoveries.saturating_add(1);
                    return Ok(true);
                }
            }
        }
        let concealed = decoder.decode_float(&[], pcm, false).ok() == Some(FRAME_SAMPLES);
        if concealed {
            self.stats.plc_concealments = self.stats.plc_concealments.saturating_add(1);
            if first_sequence.is_none() && self.empty_concealed.is_none() {
                self.empty_concealed = Some(sequence);
            }
        }
        Ok(concealed)
    }
}

fn resample_table() -> &'static [[f32; RESAMPLE_TAPS]] {
    static TABLE: LazyLock<Vec<[f32; RESAMPLE_TAPS]>> = LazyLock::new(|| {
        const EDGE: f64 = 0.35875 - 0.48829 + 0.14128 - 0.01168;
        (0..RESAMPLE_PHASES)
            .map(|phase| {
                let fraction = phase as f64 / RESAMPLE_PHASES as f64;
                let mut taps = [0.0_f32; RESAMPLE_TAPS];
                let mut sum = 0.0_f64;
                for (index, tap) in taps.iter_mut().enumerate() {
                    let offset = fraction - (index as f64 - (RESAMPLE_HALF_TAPS - 1) as f64);
                    // Leave transition room below Nyquist so images stay attenuated.
                    let x = std::f64::consts::PI * RESAMPLE_CUTOFF * offset;
                    let sinc = if x.abs() < 1e-9 { 1.0 } else { x.sin() / x };
                    let window = std::f64::consts::PI * offset / RESAMPLE_HALF_TAPS as f64;
                    let value = sinc
                        * (0.35875
                            + 0.48829 * window.cos()
                            + 0.14128 * (2.0 * window).cos()
                            + 0.01168 * (3.0 * window).cos()
                            - EDGE);
                    *tap = value as f32;
                    sum += value;
                }
                for tap in &mut taps {
                    *tap /= sum as f32;
                }
                taps
            })
            .collect()
    });
    &TABLE
}

fn packet_supports_fec(payload: &[u8]) -> bool {
    if payload.is_empty() || payload.len() > i32::MAX as usize {
        return false;
    }
    // SAFETY: `payload` is valid for `len` bytes and libopus only reads them.
    unsafe { opusic_sys::opus_packet_has_lbrr(payload.as_ptr(), payload.len() as i32) > 0 }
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

#[cfg(test)]
fn add_scaled(output: &mut [f32], pcm: &[f32], gain: f32) {
    for (mixed, sample) in output.iter_mut().zip(pcm) {
        *mixed += *sample * gain;
    }
}

fn distance(sequence: u16, anchor: u16) -> i16 {
    sequence.wrapping_sub(anchor) as i16
}

#[cfg(test)]
mod harness;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::frame_rms;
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
        let mut source = Source::new(1, "ann".to_owned(), 1);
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
    fn adaptive_target_rises_with_jitter_and_lowers_gradually() {
        let now = Instant::now();
        let mut source = Source::new(1, "ann".to_owned(), 1);
        for index in 0..20u64 {
            let arrival = now
                + Duration::from_millis(index * 20)
                + Duration::from_millis(if index % 2 == 0 { 0 } else { 20 });
            source.push(Packet {
                sequence: (index + 1) as u16,
                opus: vec![0xF8],
                received: arrival,
            });
        }
        let raised = source.target_delay;
        assert!(raised > MIN_TARGET_DELAY, "jitter should raise target");
        assert!(raised <= MAX_TARGET_DELAY);

        let mut before = source.target_delay;
        let mut max_step = Duration::ZERO;
        let mut arrival = now + Duration::from_millis(20);
        for sequence in 21..=60u16 {
            arrival += Duration::from_millis(20);
            source.push(Packet {
                sequence,
                opus: vec![0xF8],
                received: arrival,
            });
            let step = before.saturating_sub(source.target_delay);
            max_step = max_step.max(step);
            before = source.target_delay;
        }
        assert!(
            max_step <= TARGET_DECREASE_STEP,
            "target decrease must be gradual, moved {max_step:?}"
        );
        let lowered = source.target_delay;
        assert!(lowered < raised, "steady arrivals should lower target");
        assert!(lowered >= MIN_TARGET_DELAY);
    }

    #[test]
    fn reordered_duplicated_packets_play_once_in_sequence_order() {
        let mut encoder = crate::audio::voice_encoder().expect("voice encoder");
        let frames = (0..6)
            .map(|index| {
                let frequency = 300.0 + index as f32 * 100.0;
                let mut input = [0.0_f32; FRAME_SAMPLES];
                for (i, sample) in input.iter_mut().enumerate() {
                    let t = (index * FRAME_SAMPLES + i) as f32 / OPUS_RATE as f32;
                    *sample = (2.0 * std::f32::consts::PI * frequency * t).sin() * 0.4;
                }
                let mut packet = [0_u8; 1500];
                let len = encoder.encode_float(&input, &mut packet).expect("encode");
                packet[..len].to_vec()
            })
            .collect::<Vec<_>>();
        let mut source = Source::new(1, "ann".to_owned(), 1);
        let now = Instant::now();
        for (sequence, received_ms) in [
            (1u16, 0u64),
            (3, 40),
            (2, 50),
            (4, 60),
            (4, 70),
            (5, 80),
            (6, 90),
        ] {
            source.push(Packet {
                sequence,
                opus: frames[usize::from(sequence - 1)].clone(),
                received: now + Duration::from_millis(received_ms),
            });
        }
        let mut decoder = Decoder::new(OPUS_RATE, Channels::Mono).unwrap();
        let mut expected = vec![[0.0; FRAME_SAMPLES]; 6];
        for (index, packet) in frames.iter().enumerate() {
            let mut pcm = [0.0; FRAME_SAMPLES];
            assert_eq!(
                decoder
                    .decode_float(packet, &mut pcm, false)
                    .expect("reference decode"),
                FRAME_SAMPLES
            );
            expected[index] = pcm;
        }
        let mut play_time = now + Duration::from_millis(100);
        for frame in &expected {
            let mut pcm = [0.0; FRAME_SAMPLES];
            assert!(source.decode(play_time, &mut pcm).expect("decode"));
            assert_eq!(&pcm, frame);
            play_time += Duration::from_millis(20);
        }
        assert_eq!(source.packets.len(), 0);
        assert_eq!(source.stats.resets, 0);
    }

    #[test]
    fn packets_arriving_during_pause_do_not_replay_stale_speech() {
        let frames = encode_voice_tone(440.0, 40);
        let base = Instant::now();
        let mut source = Source::new(1, "ann".to_owned(), 1);
        for sequence in 1..=2u16 {
            source.push(Packet {
                sequence,
                opus: frames[usize::from(sequence - 1)].clone(),
                received: base,
            });
        }
        let mut pcm = [0.0; FRAME_SAMPLES];
        assert!(source.decode(base, &mut pcm).expect("first"));
        assert!(
            source
                .decode(base + Duration::from_millis(20), &mut pcm)
                .expect("second")
        );

        for sequence in 3..=18u16 {
            source.push(Packet {
                sequence,
                opus: frames[usize::from(sequence - 1)].clone(),
                received: base + Duration::from_millis(u64::from(sequence) * 20),
            });
        }
        assert!(!source.started);
        assert!(
            source.packets.front().expect("queued packet").sequence >= 15,
            "discontinuity reset should discard packets older than the fresh window"
        );
        let resume = base + Duration::from_millis(380);
        assert!(source.decode(resume, &mut pcm).expect("resume"));
        assert_eq!(source.next, Some(16));
        assert_eq!(source.packets.len(), 3);
    }

    #[test]
    fn late_duplicates_after_pause_or_discontinuity_reset_are_rejected() {
        let frames = encode_voice_tone(440.0, 40);
        let base = Instant::now();
        let mut source = Source::new(1, "ann".to_owned(), 1);
        for sequence in 1..=5u16 {
            source.push(Packet {
                sequence,
                opus: frames[usize::from(sequence - 1)].clone(),
                received: base,
            });
        }
        let mut pcm = [0.0; FRAME_SAMPLES];
        for index in 0..5u64 {
            assert!(
                source
                    .decode(base + Duration::from_millis(index * 20), &mut pcm)
                    .expect("frame")
            );
        }
        let paused = base + Duration::from_millis(80 + 300);
        assert!(!source.decode(paused, &mut pcm).expect("pause"));
        assert_eq!(source.stats.resets, 1);
        source.push(Packet {
            sequence: 2,
            opus: frames[1].clone(),
            received: paused,
        });
        assert!(source.packets.is_empty());
        assert_eq!(source.stats.resets, 1);

        for sequence in [10u16, 11] {
            source.push(Packet {
                sequence,
                opus: frames[usize::from(sequence - 1)].clone(),
                received: paused,
            });
        }
        assert!(
            source
                .decode(paused + Duration::from_millis(20), &mut pcm)
                .expect("fresh start")
        );
        source.push(Packet {
            sequence: 30,
            opus: frames[29].clone(),
            received: paused + Duration::from_millis(40),
        });
        assert!(!source.started);
        assert_eq!(source.stats.resets, 2);
        source.push(Packet {
            sequence: 20,
            opus: frames[19].clone(),
            received: paused + Duration::from_millis(40),
        });
        source.push(Packet {
            sequence: 8,
            opus: frames[7].clone(),
            received: paused + Duration::from_millis(40),
        });
        assert_eq!(source.packets.len(), 1);
        assert_eq!(source.packets.front().expect("fresh packet").sequence, 30);
    }

    #[test]
    fn idle_source_does_not_reset_every_pause_interval() {
        let frames = encode_voice_tone(440.0, 2);
        let now = Instant::now();
        let kept = [(1u16, frames[0].as_slice()), (2, frames[1].as_slice())];
        let mut source = source_from(&kept, now);
        let mut pcm = [0.0; FRAME_SAMPLES];
        assert!(source.decode(now, &mut pcm).expect("first"));
        assert!(
            source
                .decode(now + Duration::from_millis(20), &mut pcm)
                .expect("second")
        );
        for step in 1..=5u64 {
            assert!(
                !source
                    .decode(now + Duration::from_millis(320 * step), &mut pcm)
                    .expect("idle")
            );
        }
        assert_eq!(source.stats.resets, 1);
    }

    #[test]
    fn late_duplicate_after_empty_queue_is_not_replayed() {
        let frames = encode_voice_tone(440.0, 4);
        let now = Instant::now();
        let mut source = Source::new(1, "ann".to_owned(), 1);
        for sequence in 1..=2u16 {
            source.push(Packet {
                sequence,
                opus: frames[usize::from(sequence - 1)].clone(),
                received: now,
            });
        }
        let mut pcm = [0.0; FRAME_SAMPLES];
        assert!(source.decode(now, &mut pcm).expect("first"));
        assert!(
            source
                .decode(now + Duration::from_millis(20), &mut pcm)
                .expect("second")
        );
        assert!(
            source
                .decode(now + Duration::from_millis(40), &mut pcm)
                .expect("conceal")
        );

        source.push(Packet {
            sequence: 2,
            opus: frames[1].clone(),
            received: now + Duration::from_millis(50),
        });
        assert_eq!(source.stats.resets, 0);
        assert_eq!(source.next, Some(4));
        assert!(!source.packets.iter().any(|packet| packet.sequence == 2));
        assert!(
            source
                .decode(now + Duration::from_millis(60), &mut pcm)
                .expect("next gap")
        );
    }

    #[test]
    fn long_pause_after_resampling_clears_queued_packets_and_resumes() {
        let frames = encode_voice_tone(440.0, 20);
        let mut source = Source::new(1, "ann".to_owned(), 1);
        let now = Instant::now();
        for index in 0..14u16 {
            source.push(Packet {
                sequence: index + 1,
                opus: frames[usize::from(index)].clone(),
                received: now,
            });
        }
        let mut pcm = [0.0; FRAME_SAMPLES];
        let mut play = now;
        for _ in 0..10 {
            assert!(source.decode(play, &mut pcm).expect("decode"));
            play += Duration::from_millis(20);
        }
        assert!(source.playout_frames >= DRIFT_WARMUP_FRAMES);
        assert!(!source.packets.is_empty());
        let paused = now + Duration::from_millis(180 + 300);
        assert!(!source.decode(paused, &mut pcm).expect("pause"));
        assert_eq!(source.stats.resets, 1);
        assert!(!source.started);
        assert!(source.packets.is_empty());

        source.push(Packet {
            sequence: 30,
            opus: frames[0].clone(),
            received: paused,
        });
        source.push(Packet {
            sequence: 31,
            opus: frames[1].clone(),
            received: paused,
        });
        assert!(
            source
                .decode(paused + Duration::from_millis(20), &mut pcm)
                .expect("resume")
        );
        assert_eq!(source.stats.resets, 1);
        assert!(frame_rms(&pcm) > 0.05);
    }

    #[test]
    fn long_pause_resets_decoder_and_resumes_from_fresh_packet() {
        let frames = encode_voice_tone(440.0, 4);
        let now = Instant::now();
        let kept = [(1u16, frames[0].as_slice()), (2, frames[1].as_slice())];
        let mut source = source_from(&kept, now);
        let mut pcm = [0.0; FRAME_SAMPLES];
        assert!(source.decode(now, &mut pcm).expect("first frame"));
        assert!(
            source
                .decode(now + Duration::from_millis(20), &mut pcm)
                .expect("second frame")
        );
        assert_eq!(source.stats.resets, 0);

        let resumed = now + PAUSE_DELAY + Duration::from_millis(20);
        source.push(Packet {
            sequence: 3,
            opus: frames[2].clone(),
            received: resumed,
        });
        assert!(
            source
                .decode(resumed + Duration::from_millis(40), &mut pcm)
                .expect("resumed frame")
        );
        assert_eq!(source.stats.resets, 1);
    }

    #[test]
    fn drift_resampler_preserves_high_frequency_tone_without_linear_aliasing() {
        const TONE_HZ: f32 = 10_000.0;
        const AMPLITUDE: f32 = 0.4;
        const OUTPUT_SAMPLES: usize = 9_600;
        let tone = |index: i32| -> f32 {
            let phase = 2.0 * std::f64::consts::PI * f64::from(TONE_HZ) * f64::from(index)
                / f64::from(OPUS_RATE);
            (phase.sin() * f64::from(AMPLITUDE)) as f32
        };
        let input: Vec<f32> = (0..12_000).map(tone).collect();
        let measure = |frames: &[f32], frequency: f32| -> (f32, f32) {
            let omega = 2.0 * std::f64::consts::PI * f64::from(frequency) / f64::from(OPUS_RATE);
            let mut real = 0.0_f64;
            let mut imaginary = 0.0_f64;
            let mut total = 0.0_f64;
            for (index, sample) in frames.iter().enumerate() {
                let value = f64::from(*sample);
                total += value * value;
                let phase = omega * index as f64;
                real += value * phase.cos();
                imaginary += value * phase.sin();
            }
            let amplitude =
                2.0 * (real * real + imaginary * imaginary).sqrt() / frames.len() as f64;
            let tone = amplitude * amplitude / 2.0 * frames.len() as f64;
            (amplitude as f32, ((total - tone) / total) as f32)
        };
        for speed in [0.98_f32, 1.02_f32] {
            let mut source = Source::new(1, "ann".to_owned(), 1);
            for (index, slot) in source.history[0].iter_mut().enumerate() {
                *slot = tone(index as i32 - RESAMPLE_HISTORY as i32);
            }
            source.pcm.extend(input.iter().copied());
            source.phase = 0.0;
            let table = resample_table();
            let resampled: Vec<f32> = (0..OUTPUT_SAMPLES)
                .map(|_| source.resample(table, speed))
                .collect();

            let mut linear = Vec::with_capacity(OUTPUT_SAMPLES);
            let mut phase = 0.0_f32;
            let mut position = 0_usize;
            for _ in 0..OUTPUT_SAMPLES {
                let a = input[position];
                let b = input[position + 1];
                linear.push(a + (b - a) * phase);
                phase += speed;
                while phase >= 1.0 {
                    phase -= 1.0;
                    position += 1;
                }
            }

            let frequency = TONE_HZ * speed;
            let (resampled_amplitude, resampled_aliasing) = measure(&resampled, frequency);
            let (linear_amplitude, linear_aliasing) = measure(&linear, frequency);
            assert!(
                (resampled_amplitude - AMPLITUDE).abs() < AMPLITUDE * 0.01,
                "band-limited drift must preserve tone level at speed {speed}: {resampled_amplitude} vs {AMPLITUDE}"
            );
            assert!(
                resampled_aliasing < 1e-4,
                "band-limited drift must suppress interpolation images at speed {speed}: {resampled_aliasing}"
            );
            assert!(
                resampled_aliasing < linear_aliasing / 100.0,
                "band-limited drift must beat linear interpolation at speed {speed}: {resampled_aliasing} vs {linear_aliasing}"
            );
            assert!(
                linear_amplitude < AMPLITUDE * 0.97,
                "linear interpolation baseline must show audible loss at speed {speed}: {linear_amplitude}"
            );
        }
    }

    #[test]
    fn clock_drift_is_absorbed_without_queue_growth_or_resets() {
        let frames = encode_voice_tone(440.0, 900);
        let expected_end = (frames.len() + 1) as u16;
        for period_ns in [19_900_000_u64, 20_100_000_u64] {
            let faster_sender = period_ns < 20_000_000;
            let base = Instant::now();
            let gains: GainTable = Arc::new(Mutex::new(HashMap::new()));
            let mut inbox = Inbox::default();
            let mut mixer = Mixer::default();
            let mut next = 0_usize;
            let mut non_silent = 0_usize;
            let mut max_queue = 0_usize;
            let mut min_speed = 1.0_f32;
            let mut max_speed = 1.0_f32;
            for tick in 0..1100_u64 {
                let at = Duration::from_millis(tick * 20);
                while next < frames.len() {
                    let arrival = Duration::from_nanos(next as u64 * period_ns);
                    if arrival > at {
                        break;
                    }
                    inbox.push_at(
                        1,
                        "ann",
                        (next + 1) as u16,
                        frames[next].clone(),
                        base + arrival,
                    );
                    next += 1;
                }
                mixer.receive(&mut inbox);
                let mut output = [0.0; FRAME_SAMPLES];
                if mixer
                    .mix_at(base + at, &mut output, &gains, "scope")
                    .expect("mix")
                    && frame_rms(&output) > 0.01
                {
                    non_silent += 1;
                }
                if let Some(source) = mixer.sources.get(&1) {
                    max_queue = max_queue.max(source.packets.len());
                    min_speed = min_speed.min(source.drift_speed);
                    max_speed = max_speed.max(source.drift_speed);
                    if next == frames.len()
                        && source.packets.is_empty()
                        && source.next == Some(expected_end)
                    {
                        break;
                    }
                }
            }
            let source = mixer.sources.get(&1).expect("source");
            assert_eq!(
                source.stats.resets, 0,
                "clock drift must not force decoder resets (period {period_ns}ns)"
            );
            assert_eq!(
                source.stats.plc_concealments, 0,
                "clock drift must not run out of buffered audio (period {period_ns}ns)"
            );
            assert!(max_queue <= 8, "peak queue {max_queue} for {period_ns}ns");
            assert!(
                max_queue > 0,
                "stream must remain queued during drift, period {period_ns}ns"
            );
            if faster_sender {
                assert!(
                    max_speed > 1.0,
                    "faster sender must speed up playout (period {period_ns}ns)"
                );
            } else {
                assert!(
                    min_speed < 1.0,
                    "slower sender must slow playout (period {period_ns}ns)"
                );
            }
            assert!(source.drift_speed >= DRIFT_MIN_SPEED);
            assert!(source.drift_speed <= DRIFT_MAX_SPEED);
            assert!(
                non_silent >= frames.len() - 5,
                "expected continuous tone under drift, got {non_silent} frames (period {period_ns}ns)"
            );
        }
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

    #[test]
    fn stereo_screen_source_mixes_with_distinct_channels() {
        use opus::{Application, Encoder};

        let mut encoder =
            Encoder::new(OPUS_RATE, Channels::Stereo, Application::Audio).expect("encoder");
        let mut packets = Vec::new();
        for frame in 0..2 {
            let mut pcm = [0.0_f32; STEREO_SAMPLES];
            for index in 0..FRAME_SAMPLES {
                let t = (frame * FRAME_SAMPLES + index) as f32 / OPUS_RATE as f32;
                pcm[index * 2] = (std::f32::consts::TAU * 440.0 * t).sin() * 0.4;
                pcm[index * 2 + 1] = (std::f32::consts::TAU * 660.0 * t).sin() * 0.4;
            }
            let mut packet = [0_u8; 1500];
            let len = encoder.encode_float(&pcm, &mut packet).expect("encode");
            packets.push(packet[..len].to_vec());
        }
        let now = Instant::now();
        let mut inbox = Inbox::default();
        for (index, packet) in packets.into_iter().enumerate() {
            inbox.push_with_channels(1, "screen-audio", (index + 1) as u16, packet, 2);
        }
        let gains: GainTable = Arc::new(Mutex::new(HashMap::new()));
        let mut mixer = Mixer::default();
        mixer.receive(&mut inbox);
        let mut output = [0.0_f32; STEREO_SAMPLES];
        assert!(
            mixer
                .mix_stereo_at(now, &mut output, &gains, "scope")
                .expect("mix")
        );
        let difference = output
            .chunks_exact(2)
            .map(|pair| (pair[0] - pair[1]).powi(2))
            .sum::<f32>();
        assert!(difference > 10.0, "stereo mix collapsed to mono");
    }

    #[test]
    fn dred_recovers_multi_frame_gap_from_following_packet() {
        use super::super::{
            EMERGENCY_ENCODER_PROFILE, PROTECTED_ENCODER_PROFILE, configure_encoder, voice_encoder,
        };

        for (profile, skip_last) in [
            (PROTECTED_ENCODER_PROFILE, 9_u16),
            (EMERGENCY_ENCODER_PROFILE, 8_u16),
        ] {
            let mut encoder = voice_encoder().expect("encoder");
            configure_encoder(&mut encoder, profile).expect("DRED profile");
            let mut packets = Vec::new();
            for frame in 0..20 {
                let mut pcm = [0.0_f32; FRAME_SAMPLES];
                for (index, sample) in pcm.iter_mut().enumerate() {
                    let t = (frame * FRAME_SAMPLES + index) as f32 / OPUS_RATE as f32;
                    *sample = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.4;
                }
                let mut packet = [0_u8; 1500];
                let len = encoder.encode_float(&pcm, &mut packet).expect("encode");
                packets.push(packet[..len].to_vec());
            }

            let base = Instant::now();
            let mut source = Source::new(1, "ann".to_owned(), 1);
            for (index, packet) in packets.into_iter().enumerate() {
                let sequence = (index + 1) as u16;
                if (7..=skip_last).contains(&sequence) {
                    continue;
                }
                source.push(Packet {
                    sequence,
                    opus: packet,
                    received: base + Duration::from_millis(u64::from(sequence) * 20),
                });
            }
            let mut pcm = [0.0_f32; FRAME_SAMPLES];
            for step in 1..=14_u16 {
                let at = base + Duration::from_millis(u64::from(step) * 20);
                assert!(
                    source.decode(at, &mut pcm).expect("decode"),
                    "decode step {step} failed for {profile:?}"
                );
            }
            let gap = u64::from(skip_last - 6);
            assert_eq!(
                source.stats.dred_recoveries + source.stats.plc_concealments,
                gap,
                "gap accounting differs for {profile:?}, stats: {:?}",
                source.stats
            );
            assert!(
                source.stats.dred_recoveries >= gap.saturating_sub(1),
                "expected most of the gap recovered by DRED for {profile:?}, stats: {:?}",
                source.stats
            );
            assert_eq!(
                source.stats.fec_recoveries, 0,
                "loss profiles should use DRED, not LBRR FEC, for {profile:?}"
            );
        }
    }

    #[test]
    fn dred_recovers_an_isolated_single_frame_gap() {
        use super::super::{
            EMERGENCY_ENCODER_PROFILE, PROTECTED_ENCODER_PROFILE, configure_encoder, voice_encoder,
        };

        for profile in [PROTECTED_ENCODER_PROFILE, EMERGENCY_ENCODER_PROFILE] {
            let mut encoder = voice_encoder().expect("encoder");
            configure_encoder(&mut encoder, profile).expect("DRED profile");
            let mut packets = Vec::new();
            for frame in 0..20 {
                let mut pcm = [0.0_f32; FRAME_SAMPLES];
                for (index, sample) in pcm.iter_mut().enumerate() {
                    let t = (frame * FRAME_SAMPLES + index) as f32 / OPUS_RATE as f32;
                    *sample = (2.0 * std::f32::consts::PI * 440.0 * t).sin() * 0.4;
                }
                let mut packet = [0_u8; 1500];
                let len = encoder.encode_float(&pcm, &mut packet).expect("encode");
                packets.push(packet[..len].to_vec());
            }
            let base = Instant::now();
            let mut source = Source::new(1, "ann".to_owned(), 1);
            for (index, packet) in packets.into_iter().enumerate() {
                let sequence = (index + 1) as u16;
                if sequence == 8 {
                    continue;
                }
                source.push(Packet {
                    sequence,
                    opus: packet,
                    received: base + Duration::from_millis(u64::from(sequence) * 20),
                });
            }
            let mut pcm = [0.0_f32; FRAME_SAMPLES];
            for step in 1..=12_u16 {
                let at = base + Duration::from_millis(u64::from(step) * 20);
                assert!(
                    source.decode(at, &mut pcm).expect("decode"),
                    "decode step {step} failed for {profile:?}"
                );
            }
            assert_eq!(
                source.stats.dred_recoveries, 1,
                "isolated loss should use DRED for {profile:?}, stats: {:?}",
                source.stats
            );
            assert_eq!(
                source.stats.plc_concealments, 0,
                "isolated DRED recovery should not need PLC for {profile:?}, stats: {:?}",
                source.stats
            );
        }
    }
}
