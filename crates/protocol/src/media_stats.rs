use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Set this environment variable to emit periodic voice quality stats lines.
pub const AUDIO_STATS_ENV: &str = "VOICE_AUDIO_STATS";

pub fn audio_stats_enabled() -> bool {
    std::env::var_os(AUDIO_STATS_ENV).is_some()
}

/// Seconds between the NTP epoch (1900) and the Unix epoch (1970).
const NTP_UNIX_OFFSET_SECS: u64 = 2_208_988_800;
/// Relative RTT above this is treated as a stale/mismatched SR reference.
const MAX_RTT_FIXED: i32 = 60 * 65_536;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TransportFeedback {
    pub packets: u32,
    pub received: u32,
    pub jitter: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReceiverReportBlock {
    pub fraction_lost: u8,
    pub total_lost: u32,
    pub jitter: u32,
    pub last_sender_report: u32,
    pub delay: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListenerQuality {
    /// Distinct receiver reports observed across listeners (monotonic per listener).
    #[serde(default)]
    pub reports: u64,
    #[serde(default)]
    pub listeners: u32,
    #[serde(default)]
    pub fraction_lost: u8,
    #[serde(default)]
    pub jitter: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LegStats {
    pub reports: u64,
    pub fraction_lost: u8,
    pub cumulative_lost: u32,
    pub jitter: u32,
    pub rtt: Option<Duration>,
}

impl LegStats {
    pub fn observe(&mut self, report: ReceiverReportBlock, now: SystemTime) {
        self.observe_ntp(report, ntp_middle(now));
    }

    pub fn observe_ntp(&mut self, report: ReceiverReportBlock, now_ntp_middle: u32) {
        self.reports = self.reports.saturating_add(1);
        self.fraction_lost = report.fraction_lost;
        self.cumulative_lost = report.total_lost;
        self.jitter = report.jitter;
        if let Some(rtt) = report_rtt(report.last_sender_report, report.delay, now_ntp_middle) {
            self.rtt = Some(rtt);
        }
    }

    pub fn observe_transport(&mut self, feedback: TransportFeedback) {
        if feedback.packets == 0 {
            return;
        }
        self.reports = self.reports.saturating_add(1);
        let lost = feedback.packets.saturating_sub(feedback.received);
        self.fraction_lost = ((u64::from(lost) * 256 + u64::from(feedback.packets) / 2)
            / u64::from(feedback.packets))
        .min(255) as u8;
        self.jitter = feedback.jitter;
    }
}

/// Summarize one transport-wide congestion feedback report. `received` marks
/// packet status in transport sequence order; `deltas_us` is aligned with that
/// order and carries `Some(arrival_delta)` for packets that reported a delta.
/// The nominal interval separates transport jitter from loss gaps so
/// consecutive lost packets do not look like timing noise.
pub fn summarize_transport_feedback(
    received: &[bool],
    deltas_us: &[Option<i64>],
    nominal_us: i64,
) -> TransportFeedback {
    let packets = received.len().min(u32::MAX as usize) as u32;
    let received_count = received.iter().filter(|&&value| value).count() as u32;
    let mut deviations = 0_u128;
    let mut observations = 0_u32;
    let mut lost_run = 0_i64;
    for (&is_received, delta) in received.iter().zip(deltas_us) {
        if is_received {
            if let Some(delta) = delta {
                let expected = nominal_us.saturating_mul(lost_run + 1);
                deviations += delta.abs_diff(expected) as u128;
                observations += 1;
            }
            lost_run = 0;
        } else {
            lost_run += 1;
        }
    }
    let jitter_us = if observations == 0 {
        0
    } else {
        deviations / u128::from(observations)
    };
    let jitter = (jitter_us * 48_000 / 1_000_000).min(u128::from(u32::MAX)) as u32;
    TransportFeedback {
        packets,
        received: received_count,
        jitter,
    }
}

/// Middle 32 bits of the current NTP timestamp, matching RTCP LSR units.
pub fn ntp_middle(time: SystemTime) -> u32 {
    let since_epoch = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let seconds = since_epoch.as_secs().wrapping_add(NTP_UNIX_OFFSET_SECS);
    let fraction = ((u128::from(since_epoch.subsec_nanos()) << 32) / 1_000_000_000) as u32;
    (((seconds << 32) | u64::from(fraction)) >> 16) as u32
}

/// Compute round-trip time from an RTCP receiver report's LSR/DLSR fields.
pub fn report_rtt(last_sender_report: u32, delay: u32, now_ntp_middle: u32) -> Option<Duration> {
    if last_sender_report == 0 {
        return None;
    }
    let fixed = now_ntp_middle
        .wrapping_sub(last_sender_report)
        .wrapping_sub(delay) as i32;
    if !(0..=MAX_RTT_FIXED).contains(&fixed) {
        return None;
    }
    let nanos = u128::from(fixed as u32) * 1_000_000_000 / 65_536;
    Some(Duration::from_nanos(nanos as u64))
}

#[cfg(test)]
mod tests {
    use super::{
        LegStats, ListenerQuality, ReceiverReportBlock, ntp_middle, report_rtt,
        summarize_transport_feedback,
    };
    use std::time::{Duration, UNIX_EPOCH};

    fn report(lsr: u32, delay: u32) -> ReceiverReportBlock {
        ReceiverReportBlock {
            fraction_lost: 25,
            total_lost: 7,
            jitter: 480,
            last_sender_report: lsr,
            delay,
        }
    }

    #[test]
    fn ntp_middle_matches_the_epoch_offset() {
        // Unix epoch is 1900-01-01 + 2208988800s = 0x83aa7e80; the middle
        // 32 bits keep the low 16 seconds bits and the top 16 fraction bits.
        assert_eq!(ntp_middle(UNIX_EPOCH), 0x7e80_0000);
        assert_eq!(
            ntp_middle(UNIX_EPOCH + Duration::from_millis(500)),
            0x7e80_8000
        );
    }

    #[test]
    fn rtt_uses_lsr_and_dlsr_and_rejects_missing_or_stale_reports() {
        let lsr: u32 = 0x1234_5678;
        let now = lsr.wrapping_add(2 * 65_536);
        assert_eq!(
            report_rtt(lsr, 32_768, now),
            Some(Duration::from_millis(1500))
        );
        assert_eq!(report_rtt(0, 32_768, now), None);
        assert_eq!(report_rtt(lsr, 3 * 65_536, now), None);
        assert_eq!(report_rtt(lsr, 0, lsr.wrapping_sub(1)), None);
        assert_eq!(report_rtt(lsr, 0, now.wrapping_add(120 * 65_536)), None);
    }

    #[test]
    fn leg_stats_accumulates_latest_report_values() {
        let mut stats = LegStats::default();
        let lsr = 100_000;
        let now = lsr + 65_536;
        stats.observe_ntp(report(lsr, 32_768), now);
        assert_eq!(stats.reports, 1);
        assert_eq!(stats.fraction_lost, 25);
        assert_eq!(stats.cumulative_lost, 7);
        assert_eq!(stats.jitter, 480);
        assert_eq!(stats.rtt, Some(Duration::from_millis(500)));

        // A report without an SR reference keeps the last measured RTT.
        stats.observe_ntp(report(0, 0), now + 65_536);
        assert_eq!(stats.reports, 2);
        assert_eq!(stats.rtt, Some(Duration::from_millis(500)));
    }

    #[test]
    fn listener_quality_roundtrips_with_defaults() {
        let quality = ListenerQuality {
            reports: 4,
            listeners: 2,
            fraction_lost: 64,
            jitter: 960,
            rtt_ms: Some(125),
        };
        let encoded = serde_json::to_string(&quality).unwrap();
        assert_eq!(
            serde_json::from_str::<ListenerQuality>(&encoded).unwrap(),
            quality
        );
        assert_eq!(
            serde_json::from_str::<ListenerQuality>("{}").unwrap(),
            ListenerQuality::default()
        );
    }

    #[test]
    fn transport_feedback_reports_loss_and_jitter() {
        let summary = summarize_transport_feedback(
            &[true, true, false, true, true],
            &[Some(20_000), Some(20_000), None, Some(40_000), Some(20_000)],
            20_000,
        );
        assert_eq!(summary.packets, 5);
        assert_eq!(summary.received, 4);
        assert_eq!(summary.jitter, 0);

        let summary = summarize_transport_feedback(
            &[true, true, true],
            &[Some(20_000), Some(30_000), Some(20_000)],
            20_000,
        );
        assert_eq!(summary.jitter, 159);

        let mut stats = LegStats::default();
        stats.observe_transport(summary);
        assert_eq!(stats.reports, 1);
        assert_eq!(stats.fraction_lost, 0);
        assert_eq!(stats.jitter, 159);

        let early = summarize_transport_feedback(
            &[true, false, false, true],
            &[Some(20_000), None, None, Some(20_000)],
            20_000,
        );
        assert_eq!(early.jitter, 960);
        let mut stats = LegStats::default();
        stats.observe_transport(early);
        assert_eq!(stats.fraction_lost, 128);

        let no_delta = summarize_transport_feedback(
            &[true, true, true, true],
            &[Some(20_000), None, None, None],
            20_000,
        );
        assert_eq!(no_delta.received, 4);
        assert_eq!(no_delta.jitter, 0);
    }

    #[test]
    fn observe_converts_system_time_to_ntp() {
        let now = UNIX_EPOCH + Duration::from_secs(5);
        let middle = ntp_middle(now);
        let mut stats = LegStats::default();
        stats.observe(report(middle.wrapping_sub(65_536), 0), now);
        assert_eq!(stats.rtt, Some(Duration::from_secs(1)));
    }
}
