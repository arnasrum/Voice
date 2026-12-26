//! Deterministic network impairment harness for voice media tests.
//!
//! Profiles are intentionally deterministic: loss follows an explicit packet
//! pattern, jitter comes from a seeded hash, and bandwidth caps serialize on a
//! virtual link. No sockets, clocks, or external tools are used.

use std::time::Duration;

pub const FRAME_INTERVAL: Duration = Duration::from_millis(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packet {
    pub sequence: u16,
    pub timestamp: u32,
    pub marker: bool,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub at: Duration,
    pub packet: Packet,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImpairmentProfile {
    /// One-way propagation delay added to every arrival.
    pub latency: Duration,
    /// Maximum extra deterministic delay added per packet.
    pub jitter: Duration,
    /// Drop `loss_burst` packets every `loss_every` packets starting at
    /// `loss_offset` (all indices are zero-based).
    pub loss_every: Option<u32>,
    pub loss_burst: u32,
    pub loss_offset: u32,
    /// Duplicate every Nth packet (counting from 1) after `duplicate_delay`.
    pub duplicate_every: Option<u32>,
    pub duplicate_delay: Duration,
    /// Delay every Nth packet (counting from 1) by `reorder_delay`.
    pub reorder_every: Option<u32>,
    pub reorder_delay: Duration,
    /// Serialization capacity of the virtual link in bits per second.
    pub bandwidth_bps: Option<u32>,
    /// Seed for deterministic jitter.
    pub seed: u64,
}

impl Default for ImpairmentProfile {
    fn default() -> Self {
        Self {
            latency: Duration::ZERO,
            jitter: Duration::ZERO,
            loss_every: None,
            loss_burst: 1,
            loss_offset: 0,
            duplicate_every: None,
            duplicate_delay: Duration::ZERO,
            reorder_every: None,
            reorder_delay: Duration::ZERO,
            bandwidth_bps: None,
            seed: 0,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Impairment {
    profile: ImpairmentProfile,
}

impl Impairment {
    pub fn new(profile: ImpairmentProfile) -> Self {
        Self { profile }
    }

    /// Apply the profile to packets sent one frame (20 ms) apart.
    pub fn run(&self, packets: &[Packet]) -> Vec<Arrival> {
        let mut link_free = Duration::ZERO;
        let mut scheduled = Vec::new();
        let jitter_ns = self.profile.jitter.as_nanos().min(u64::MAX as u128);
        for (index, packet) in packets.iter().enumerate() {
            if self.dropped(index as u32) {
                continue;
            }
            let sent = FRAME_INTERVAL * index as u32;
            let serialized_at = match self.profile.bandwidth_bps.filter(|rate| *rate > 0) {
                Some(bits_per_second) => {
                    let wire_bits = (packet.payload.len() as u64 + 12) * 8;
                    let serialization = Duration::from_nanos(
                        wire_bits.saturating_mul(1_000_000_000) / u64::from(bits_per_second),
                    );
                    let start = sent.max(link_free);
                    link_free = start.saturating_add(serialization);
                    link_free
                }
                None => sent,
            };
            let jitter = if jitter_ns == 0 {
                Duration::ZERO
            } else {
                let span = (jitter_ns + 1).min(u64::MAX as u128);
                Duration::from_nanos(
                    (u128::from(splitmix64(self.profile.seed ^ index as u64)) % span) as u64,
                )
            };
            let reorder = if ordered_every(self.profile.reorder_every, index) {
                self.profile.reorder_delay
            } else {
                Duration::ZERO
            };
            let at = serialized_at
                .saturating_add(self.profile.latency)
                .saturating_add(jitter)
                .saturating_add(reorder);
            scheduled.push((at, index as u64 * 2, packet.clone()));
            if ordered_every(self.profile.duplicate_every, index) {
                scheduled.push((
                    at.saturating_add(self.profile.duplicate_delay),
                    index as u64 * 2 + 1,
                    packet.clone(),
                ));
            }
        }
        scheduled.sort_by_key(|(at, order, _)| (*at, *order));
        scheduled
            .into_iter()
            .map(|(at, _, packet)| Arrival { at, packet })
            .collect()
    }

    fn dropped(&self, index: u32) -> bool {
        let Some(period) = self.profile.loss_every.filter(|period| *period > 0) else {
            return false;
        };
        let burst = self.profile.loss_burst.max(1);
        index >= self.profile.loss_offset && (index - self.profile.loss_offset) % period < burst
    }
}

fn ordered_every(every: Option<u32>, index: usize) -> bool {
    every.is_some_and(|every| every > 0 && (index as u32 + 1) % every == 0)
}

fn splitmix64(mut value: u64) -> u64 {
    value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut mixed = value;
    mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    mixed ^ (mixed >> 31)
}

#[cfg(test)]
mod tests {
    use super::{Arrival, FRAME_INTERVAL, Impairment, ImpairmentProfile, Packet};
    use std::time::Duration;

    fn packets(count: u16) -> Vec<Packet> {
        (1..=count)
            .map(|sequence| Packet {
                sequence,
                timestamp: u32::from(sequence - 1) * 960,
                marker: false,
                payload: vec![sequence as u8; 100],
            })
            .collect()
    }

    fn sequences(arrivals: &[Arrival]) -> Vec<u16> {
        arrivals
            .iter()
            .map(|arrival| arrival.packet.sequence)
            .collect()
    }

    #[test]
    fn loss_profile_covers_single_and_burst_losses() {
        let input = packets(10);
        let single = Impairment::new(ImpairmentProfile {
            loss_every: Some(4),
            loss_offset: 1,
            loss_burst: 1,
            ..Default::default()
        })
        .run(&input);
        assert_eq!(sequences(&single), [1, 3, 4, 5, 7, 8, 9]);

        let burst = Impairment::new(ImpairmentProfile {
            loss_every: Some(10),
            loss_offset: 2,
            loss_burst: 3,
            ..Default::default()
        })
        .run(&input);
        assert_eq!(sequences(&burst), [1, 2, 6, 7, 8, 9, 10]);
    }

    #[test]
    fn latency_and_jitter_are_bounded_and_seeded() {
        let input = packets(20);
        let profile = ImpairmentProfile {
            latency: Duration::from_millis(25),
            jitter: Duration::from_millis(15),
            seed: 7,
            ..Default::default()
        };
        let first = Impairment::new(profile.clone()).run(&input);
        let second = Impairment::new(profile).run(&input);
        assert_eq!(first, second);
        assert_eq!(first.len(), input.len());
        for (index, arrival) in first.iter().enumerate() {
            let sent = FRAME_INTERVAL * index as u32;
            assert!(arrival.at >= sent + Duration::from_millis(25));
            assert!(arrival.at <= sent + Duration::from_millis(40));
        }
        assert!(
            first.iter().enumerate().any(|(index, arrival)| {
                arrival.at > FRAME_INTERVAL * index as u32 + Duration::from_millis(25)
            }),
            "jitter should vary arrival times"
        );
    }

    #[test]
    fn reorder_and_duplicate_preserve_packet_contents() {
        let input = packets(6);
        let arrivals = Impairment::new(ImpairmentProfile {
            reorder_every: Some(3),
            reorder_delay: Duration::from_millis(30),
            duplicate_every: Some(2),
            duplicate_delay: Duration::from_millis(10),
            ..Default::default()
        })
        .run(&input);
        assert_eq!(sequences(&arrivals), [1, 2, 2, 4, 3, 4, 5, 6, 6]);
        assert_eq!(arrivals.len(), input.len() + 3);
        for arrival in &arrivals {
            let original = &input[usize::from(arrival.packet.sequence - 1)];
            assert_eq!(&arrival.packet, original);
        }
        let late = arrivals
            .iter()
            .find(|arrival| arrival.packet.sequence == 3)
            .expect("late packet");
        let next = arrivals
            .iter()
            .find(|arrival| arrival.packet.sequence == 4)
            .expect("next packet");
        assert!(late.at > next.at);
    }

    #[test]
    fn huge_jitter_does_not_overflow_modulo() {
        let input = packets(2);
        let arrivals = Impairment::new(ImpairmentProfile {
            jitter: Duration::MAX,
            seed: 1,
            ..Default::default()
        })
        .run(&input);
        assert_eq!(arrivals.len(), 2);
        assert_eq!(arrivals[0].packet.sequence, 1);
        assert_eq!(arrivals[1].packet.sequence, 2);
    }

    #[test]
    fn bandwidth_cap_serializes_packets_on_the_virtual_link() {
        let input = packets(3);
        let arrivals = Impairment::new(ImpairmentProfile {
            bandwidth_bps: Some(24_800),
            latency: Duration::from_millis(5),
            ..Default::default()
        })
        .run(&input);
        // (100 + 12) bytes * 8 = 896 bits; at 24.8 kbit/s that is ~28.9 ms
        // per packet, so the link queues the second and third packets.
        assert!(arrivals[1].at > arrivals[0].at);
        assert!(arrivals[2].at > arrivals[1].at);
        let gap_12 = arrivals[1].at - arrivals[0].at;
        let gap_23 = arrivals[2].at - arrivals[1].at;
        assert_eq!(gap_12, gap_23);
        assert_eq!(gap_12, Duration::from_nanos(896_000_000_000 / 24_800));
    }
}
