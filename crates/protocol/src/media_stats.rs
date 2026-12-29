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
    use super::{LegStats, ListenerQuality, ReceiverReportBlock, ntp_middle, report_rtt};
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
    fn observe_converts_system_time_to_ntp() {
        let now = UNIX_EPOCH + Duration::from_secs(5);
        let middle = ntp_middle(now);
        let mut stats = LegStats::default();
        stats.observe(report(middle.wrapping_sub(65_536), 0), now);
        assert_eq!(stats.rtt, Some(Duration::from_secs(1)));
    }
}
