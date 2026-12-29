use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use voice_protocol::impairment::{Arrival, Impairment, ImpairmentProfile, Packet as WirePacket};

use super::{
    FRAME_SAMPLES, Inbox, MAX_TARGET_DELAY, MIN_TARGET_DELAY, Mixer, OPUS_RATE, SourceStats,
};
use crate::audio::frame_rms;

const TONE_HZ: f32 = 400.0;
const TICK: Duration = Duration::from_millis(20);
const AUDIBLE_RMS: f32 = 0.01;

fn encode_tone(frames: usize) -> Vec<Vec<u8>> {
    let mut encoder = crate::audio::voice_encoder().expect("voice encoder");
    (0..frames)
        .map(|frame| {
            let mut pcm = [0.0_f32; FRAME_SAMPLES];
            for (index, sample) in pcm.iter_mut().enumerate() {
                let t = (frame * FRAME_SAMPLES + index) as f32 / OPUS_RATE as f32;
                *sample = (2.0 * std::f32::consts::PI * TONE_HZ * t).sin() * 0.4;
            }
            let mut packet = [0_u8; 1500];
            let len = encoder.encode_float(&pcm, &mut packet).expect("encode");
            packet[..len].to_vec()
        })
        .collect()
}

fn wire_packets(payloads: &[Vec<u8>]) -> Vec<WirePacket> {
    payloads
        .iter()
        .enumerate()
        .map(|(index, payload)| WirePacket {
            sequence: (index + 1) as u16,
            timestamp: index as u32 * FRAME_SAMPLES as u32,
            marker: false,
            payload: payload.clone(),
        })
        .collect()
}

#[derive(Debug)]
struct Simulation {
    first_audio_tick: Option<usize>,
    last_audio_tick: Option<usize>,
    audible_ticks: usize,
    non_silent_ticks: usize,
    arrival_count: usize,
    arrival_last: Duration,
    max_network_delay: Duration,
    source: SourceStats,
    peak_queue: usize,
    target_delay: Duration,
    max_target_delay: Duration,
    peak_buffer_delay: Duration,
    concealment_frames: usize,
    concealment_non_silent: usize,
    min_concealment_rms: Option<f32>,
    tone_ratio: f32,
    first_audio_latency: Option<Duration>,
    stopped_at_end: bool,
}

impl Simulation {
    fn audible_span(&self) -> usize {
        match (self.first_audio_tick, self.last_audio_tick) {
            (Some(first), Some(last)) => last - first + 1,
            _ => 0,
        }
    }
}

fn tone_energy_ratio(frames: &[[f32; FRAME_SAMPLES]], frequency: f32) -> f32 {
    let mut total_energy = 0.0_f64;
    let mut tone_power = 0.0_f64;
    let omega = 2.0 * std::f64::consts::PI * f64::from(frequency) / f64::from(OPUS_RATE);
    for frame in frames {
        let mut frame_energy = 0.0_f64;
        let mut real = 0.0_f64;
        let mut imaginary = 0.0_f64;
        for (index, sample) in frame.iter().enumerate() {
            let value = f64::from(*sample);
            frame_energy += value * value;
            let phase = omega * index as f64;
            real += value * phase.cos();
            imaginary += value * phase.sin();
        }
        total_energy += frame_energy;
        tone_power += 2.0 * (real * real + imaginary * imaginary) / FRAME_SAMPLES as f64;
    }
    if total_energy == 0.0 {
        0.0
    } else {
        (tone_power / total_energy) as f32
    }
}

fn simulate(payloads: &[Vec<u8>], profile: ImpairmentProfile, extra_ticks: usize) -> Simulation {
    let arrivals = Impairment::new(profile).run(&wire_packets(payloads));
    simulate_arrivals(payloads.len(), arrivals, extra_ticks, |_, _, _| {})
}

fn simulate_arrivals(
    packet_count: usize,
    arrivals: Vec<Arrival>,
    extra_ticks: usize,
    mut observe: impl FnMut(usize, f32, &super::Source),
) -> Simulation {
    let arrival_first = arrivals.first().map_or(Duration::ZERO, |a| a.at);
    let arrival_last = arrivals.last().map_or(Duration::ZERO, |a| a.at);
    let max_network_delay = arrivals
        .iter()
        .filter_map(|arrival| {
            let index = u32::from(arrival.packet.sequence).checked_sub(1)?;
            Some(arrival.at.saturating_sub(TICK * index))
        })
        .max()
        .unwrap_or(Duration::ZERO);
    let max_ticks =
        ((arrival_last.as_nanos() + TICK.as_nanos() - 1) / TICK.as_nanos()) as usize + extra_ticks;
    let expected_end = (packet_count as u16).wrapping_add(1);
    let base = Instant::now();
    let gains: super::GainTable = Arc::new(Mutex::new(HashMap::new()));
    let mut inbox = Inbox::default();
    let mut mixer = Mixer::default();
    let mut frames = Vec::with_capacity(packet_count + 4);
    let mut first_audio_tick = None;
    let mut last_audio_tick = None;
    let mut audible_ticks = 0;
    let mut non_silent_ticks = 0;
    let mut next_arrival = 0;
    let mut first_audio_latency = None;
    let mut peak_queue = 0;
    let mut max_target_delay = Duration::ZERO;
    let mut peak_buffer_delay = Duration::ZERO;
    let mut concealment_frames = 0;
    let mut concealment_non_silent = 0;
    let mut min_concealment_rms: Option<f32> = None;
    let mut stopped_at_end = false;
    for tick in 0..max_ticks {
        let at = TICK * tick as u32;
        while next_arrival < arrivals.len() && arrivals[next_arrival].at <= at {
            let arrival = &arrivals[next_arrival];
            inbox.push_at(
                1,
                "ann",
                arrival.packet.sequence,
                arrival.packet.payload.clone(),
                base + arrival.at,
            );
            next_arrival += 1;
        }
        mixer.receive(&mut inbox);
        let (fec_before, plc_before, queue_before) =
            mixer.sources.get(&1).map_or((0, 0, 0), |source| {
                (
                    source.stats.fec_recoveries,
                    source.stats.plc_concealments,
                    source.packets.len(),
                )
            });
        peak_queue = peak_queue.max(queue_before);
        let mut output = [0.0_f32; FRAME_SAMPLES];
        let audible = mixer
            .mix_at(base + at, &mut output, &gains, "scope")
            .expect("mix");
        let rms = frame_rms(&output);
        let silent = rms < AUDIBLE_RMS;
        if audible {
            audible_ticks += 1;
            first_audio_tick.get_or_insert(tick);
            last_audio_tick = Some(tick);
            first_audio_latency.get_or_insert(at.saturating_sub(arrival_first));
            if !silent {
                non_silent_ticks += 1;
            }
        }
        if let Some(source) = mixer.sources.get(&1) {
            observe(tick, rms, source);
            peak_queue = peak_queue.max(source.packets.len());
            max_target_delay = max_target_delay.max(source.target_delay);
            peak_buffer_delay = peak_buffer_delay.max(source.stats.buffer_delay);
            if source.stats.fec_recoveries > fec_before
                || source.stats.plc_concealments > plc_before
            {
                concealment_frames += 1;
                min_concealment_rms = Some(min_concealment_rms.map_or(rms, |min| min.min(rms)));
                if !silent {
                    concealment_non_silent += 1;
                }
            }
            if next_arrival == arrivals.len()
                && source.started
                && source.packets.is_empty()
                && source.next == Some(expected_end)
            {
                stopped_at_end = true;
                frames.push(output);
                break;
            }
        }
        frames.push(output);
    }
    let source = mixer.sources.get(&1);
    let source_stats = source.map_or_else(SourceStats::default, |source| source.stats);
    let queued_packets = source.map_or(0, |source| source.packets.len());
    peak_queue = peak_queue.max(queued_packets);
    let target_delay = source.map_or(Duration::ZERO, |source| source.target_delay);
    max_target_delay = max_target_delay.max(target_delay);
    let tone_ratio = tone_energy_ratio(&frames, TONE_HZ);
    Simulation {
        first_audio_tick,
        last_audio_tick,
        audible_ticks,
        non_silent_ticks,
        arrival_count: arrivals.len(),
        arrival_last,
        max_network_delay,
        source: source_stats,
        peak_queue,
        target_delay,
        max_target_delay,
        peak_buffer_delay,
        concealment_frames,
        concealment_non_silent,
        min_concealment_rms,
        tone_ratio,
        first_audio_latency,
        stopped_at_end,
    }
}

fn profile() -> ImpairmentProfile {
    ImpairmentProfile {
        latency: Duration::from_millis(12),
        ..Default::default()
    }
}

#[test]
fn jitter_reorder_and_duplicates_stay_continuous_and_adaptive() {
    let payloads = encode_tone(100);
    let sim = simulate(
        &payloads,
        ImpairmentProfile {
            latency: Duration::from_millis(15),
            jitter: Duration::from_millis(12),
            reorder_every: Some(11),
            reorder_delay: Duration::from_millis(25),
            duplicate_every: Some(13),
            duplicate_delay: Duration::from_millis(25),
            seed: 42,
            ..Default::default()
        },
        20,
    );
    assert!(sim.stopped_at_end, "{sim:?}");
    assert_eq!(sim.source.resets, 0, "{sim:?}");
    assert_eq!(sim.audible_ticks, sim.audible_span(), "{sim:?}");
    assert!(sim.non_silent_ticks >= 99, "{sim:?}");
    assert!(sim.tone_ratio > 0.7, "{sim:?}");
    assert!(
        sim.max_target_delay <= Duration::from_millis(140),
        "{sim:?}"
    );
    assert!(sim.peak_queue <= 10, "{sim:?}");
    assert!(
        sim.first_audio_latency
            .is_some_and(|latency| latency <= Duration::from_millis(140)),
        "{sim:?}"
    );
}

#[test]
fn mid_call_jitter_builds_real_cushion_and_releases_it_slowly() {
    let payloads = encode_tone(500);
    let mut arrivals = Impairment::new(profile()).run(&wire_packets(&payloads));
    for arrival in &mut arrivals[40..120] {
        if arrival.packet.sequence % 2 == 1 {
            arrival.at += Duration::from_millis(18);
        }
    }
    // This step changes arrival spacing without dropping or reordering any packets.
    let windows = [20..35, 85..105, 135..155, 465..485];
    let mut buffered = [Duration::ZERO; 4];
    let sim = simulate_arrivals(payloads.len(), arrivals, 25, |tick, rms, source| {
        for (window, delay) in windows.iter().zip(&mut buffered) {
            if window.contains(&tick) {
                assert!(rms >= AUDIBLE_RMS, "inaudible at tick {tick}: {rms}");
                *delay += source.stats.buffer_delay;
            }
        }
    });
    let [clean, raised, recovering, settled] =
        std::array::from_fn(|i| buffered[i] / windows[i].len() as u32);
    assert!(sim.stopped_at_end, "{sim:?}");
    assert_eq!(sim.source.resets, 0, "{sim:?}");
    assert_eq!(
        sim.source.plc_concealments + sim.source.fec_recoveries,
        0,
        "{sim:?}"
    );
    assert_eq!(sim.audible_ticks, sim.audible_span(), "{sim:?}");
    assert!(sim.non_silent_ticks + 1 >= sim.audible_ticks, "{sim:?}");
    assert!(sim.tone_ratio > 0.7, "{sim:?}");
    assert_eq!(clean, Duration::from_millis(28), "{sim:?}");
    assert!(
        raised >= clean + TICK,
        "cushion did not grow promptly: {raised:?}; {sim:?}"
    );
    assert!(
        recovering >= clean + TICK,
        "cushion vanished too soon: {recovering:?}; {sim:?}"
    );
    assert!(
        settled <= clean + TICK && settled + TICK <= recovering,
        "cushion did not recover toward {clean:?}: {recovering:?} -> {settled:?}; {sim:?}"
    );
}

#[test]
fn single_packet_loss_recovers_with_fec() {
    let payloads = encode_tone(75);
    let sim = simulate(
        &payloads,
        ImpairmentProfile {
            latency: Duration::from_millis(12),
            loss_every: Some(15),
            loss_offset: 14,
            loss_burst: 1,
            ..Default::default()
        },
        20,
    );
    assert!(sim.stopped_at_end, "{sim:?}");
    assert_eq!(sim.arrival_count, 70, "{sim:?}");
    assert_eq!(sim.source.resets, 0, "{sim:?}");
    // Only packets that actually carry LBRR can recover; the rest use PLC.
    assert!(sim.source.fec_recoveries >= 1, "{sim:?}");
    assert!(sim.source.plc_concealments >= 1, "{sim:?}");
    assert!(sim.concealment_frames >= 5, "{sim:?}");
    assert_eq!(
        sim.concealment_non_silent, sim.concealment_frames,
        "concealed frames must not be silent: {sim:?}"
    );
    assert!(
        sim.min_concealment_rms
            .is_some_and(|rms| rms >= AUDIBLE_RMS),
        "FEC/PLC frames must carry audio energy: {sim:?}"
    );
    assert!(sim.non_silent_ticks >= 74, "{sim:?}");
    assert!(sim.tone_ratio > 0.6, "{sim:?}");
    assert!(sim.max_target_delay <= MIN_TARGET_DELAY + TICK, "{sim:?}");
    assert!(
        sim.peak_buffer_delay <= MIN_TARGET_DELAY + 2 * TICK,
        "{sim:?}"
    );
}

#[test]
fn burst_loss_conceals_and_resyncs_without_reset() {
    let payloads = encode_tone(75);
    let sim = simulate(
        &payloads,
        ImpairmentProfile {
            latency: Duration::from_millis(12),
            loss_every: Some(40),
            loss_offset: 20,
            loss_burst: 3,
            ..Default::default()
        },
        20,
    );
    assert!(sim.stopped_at_end, "{sim:?}");
    assert_eq!(sim.arrival_count, 69, "{sim:?}");
    assert_eq!(sim.source.resets, 0, "{sim:?}");
    assert!(sim.source.plc_concealments >= 2, "{sim:?}");
    assert!(sim.concealment_frames >= 6, "{sim:?}");
    assert!(
        sim.concealment_non_silent >= sim.concealment_frames - 1,
        "concealed frames must remain audible: {sim:?}"
    );
    assert!(
        sim.min_concealment_rms
            .is_some_and(|rms| rms >= AUDIBLE_RMS / 10.0),
        "burst concealment must carry audio energy: {sim:?}"
    );
    assert!(sim.non_silent_ticks >= 73, "{sim:?}");
    assert!(sim.tone_ratio > 0.4, "{sim:?}");
    assert!(sim.max_target_delay <= MIN_TARGET_DELAY + TICK, "{sim:?}");
}

#[test]
fn bandwidth_cap_delays_packets_within_bounds_and_remains_audible() {
    let payloads = encode_tone(60);
    let baseline = simulate(
        &payloads,
        ImpairmentProfile {
            latency: Duration::from_millis(10),
            ..Default::default()
        },
        30,
    );
    // Size the cap from the largest encoded packet with 10% headroom so every
    // packet serializes just under a frame interval regardless of the libopus
    // build's VBR sizes.
    let max_wire_bits_per_frame = payloads
        .iter()
        .map(|payload| (payload.len() + 12) as u64 * 8)
        .max()
        .unwrap_or(0);
    let bandwidth_bps = (max_wire_bits_per_frame * 50 * 110 / 100) as u32;
    let sim = simulate(
        &payloads,
        ImpairmentProfile {
            latency: Duration::from_millis(10),
            bandwidth_bps: Some(bandwidth_bps),
            ..Default::default()
        },
        30,
    );
    assert!(sim.stopped_at_end, "{sim:?}");
    assert_eq!(sim.arrival_count, 60, "{sim:?}");
    assert_eq!(sim.source.resets, 0, "{sim:?}");
    assert_eq!(sim.source.plc_concealments, 0, "{sim:?}");
    assert!(
        sim.max_network_delay > Duration::from_millis(10) + TICK / 2,
        "bandwidth cap must serialize packets on the virtual link: {sim:?}"
    );
    assert!(
        sim.max_network_delay <= Duration::from_millis(10) + TICK,
        "bandwidth cap should keep serialization within one frame: {sim:?}"
    );
    assert!(
        sim.arrival_last > baseline.arrival_last,
        "bandwidth cap must delay the tail beyond a no-cap link: capped={sim:?} baseline={baseline:?}"
    );
    assert!(sim.audible_ticks >= 59, "{sim:?}");
    assert!(sim.non_silent_ticks >= 59, "{sim:?}");
    assert!(sim.tone_ratio > 0.7, "{sim:?}");
    assert!(
        sim.max_target_delay <= Duration::from_millis(100),
        "{sim:?}"
    );
    assert!(sim.peak_queue <= 8, "{sim:?}");
    assert!(sim.target_delay <= MAX_TARGET_DELAY, "{sim:?}");
    assert!(
        sim.first_audio_latency
            .is_some_and(|latency| latency <= MAX_TARGET_DELAY + 2 * TICK),
        "{sim:?}"
    );
}

#[test]
fn latency_profile_is_bounded_and_has_no_gaps() {
    let payloads = encode_tone(50);
    let sim = simulate(
        &payloads,
        ImpairmentProfile {
            latency: Duration::from_millis(80),
            ..profile()
        },
        20,
    );
    assert!(sim.stopped_at_end, "{sim:?}");
    assert_eq!(sim.source.resets, 0, "{sim:?}");
    assert_eq!(sim.audible_ticks, sim.audible_span(), "{sim:?}");
    assert!(sim.non_silent_ticks >= 49, "{sim:?}");
    assert!(sim.tone_ratio > 0.7, "{sim:?}");
    assert!(sim.max_target_delay <= MIN_TARGET_DELAY + TICK, "{sim:?}");
    assert!(sim.peak_queue <= 3, "{sim:?}");
    assert!(
        sim.peak_buffer_delay <= MIN_TARGET_DELAY + 2 * TICK,
        "{sim:?}"
    );
    assert!(
        sim.first_audio_latency
            .is_some_and(|latency| latency <= MIN_TARGET_DELAY + 2 * TICK),
        "{sim:?}"
    );
}
