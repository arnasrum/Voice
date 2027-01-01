use std::time::Duration;

use tokio::time::Instant;
use webrtc::rtcp::reception_report::ReceptionReport;

use crate::screen_capture::ScreenQuality;

const MIN_VIDEO_KBPS: u32 = 100;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Rate {
    pub(crate) kbps: u32,
    pub(crate) fps: u32,
}

pub(crate) struct CongestionControl {
    ceiling: Rate,
    kbps: u32,
    last_sequence: Option<u32>,
    clean: u8,
}

impl CongestionControl {
    pub(super) fn new(quality: ScreenQuality) -> Self {
        Self::with_limit(quality.bitrate_kbps(), quality.fps())
    }

    pub(crate) fn with_limit(kbps: u32, fps: u32) -> Self {
        let ceiling = Rate { kbps, fps };
        Self {
            ceiling,
            kbps: ceiling.kbps,
            last_sequence: None,
            clean: 0,
        }
    }

    pub(crate) fn rate(&self) -> Rate {
        Rate {
            kbps: self.kbps,
            fps: (self.ceiling.fps * self.kbps / self.ceiling.kbps).max(5),
        }
    }

    pub(crate) fn observe(&mut self, ssrc: u32, report: &ReceptionReport) {
        let sequence = report.last_sequence_number;
        if report.ssrc != ssrc
            || self.last_sequence.is_some_and(|last| {
                let distance = sequence.wrapping_sub(last);
                distance == 0 || distance >= 0x8000_0000
            })
        {
            return;
        }
        self.last_sequence = Some(sequence);
        self.adjust(report.fraction_lost);
    }

    /// Worst viewer loss fraction (units of 1/256) aggregated by the relay.
    pub(crate) fn observe_viewer(&mut self, fraction_lost: u8) {
        self.adjust(fraction_lost);
    }

    fn adjust(&mut self, loss: u8) {
        // RTCP encodes the interval loss fraction in units of 1/256.
        match loss {
            loss @ 13.. => {
                self.clean = 0;
                let reduced = if loss >= 32 {
                    self.kbps / 2
                } else {
                    self.kbps * 3 / 4
                };
                self.kbps = reduced.max(MIN_VIDEO_KBPS);
            }
            0..=2 => {
                self.clean = (self.clean + 1).min(3);
                if self.clean == 3 {
                    self.kbps = (self.kbps + (self.kbps / 10).max(25)).min(self.ceiling.kbps);
                }
            }
            _ => self.clean = 0,
        }
    }
}

// Credit is in kbps·ns: 1 kbps takes 8 million ns to send a byte.
const BYTE_CREDIT: u64 = 8_000_000;
// Only about two MTU-sized packets may go out together, even after an idle share.
const BURST_CREDIT: u64 = 2600 * BYTE_CREDIT;

pub(crate) struct Pacer {
    budget: u64,
    last: Instant,
    kbps: u32,
}

impl Pacer {
    pub(crate) fn new(now: Instant, kbps: u32) -> Self {
        Self {
            budget: BURST_CREDIT,
            last: now,
            kbps,
        }
    }

    /// Returns when to retry, or charges the packet to the current budget.
    pub(crate) fn reserve(&mut self, bytes: usize, now: Instant, kbps: u32) -> Option<Instant> {
        let cost = bytes as u64 * BYTE_CREDIT;
        debug_assert!(cost <= BURST_CREDIT);
        self.budget = (u128::from(self.budget)
            + (now - self.last).as_nanos() * u128::from(self.kbps))
        .min(u128::from(BURST_CREDIT)) as u64;
        self.last = now;
        self.kbps = kbps;
        if self.budget >= cost {
            self.budget -= cost;
            None
        } else {
            let nanos = (cost - self.budget).div_ceil(u64::from(kbps));
            Some(now + Duration::from_nanos(nanos))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screen_capture::ScreenFps;

    #[test]
    fn loss_lowers_video_bitrate_and_fps_until_fresh_reports_show_recovery() {
        let mut controller =
            CongestionControl::new(ScreenQuality::default().with_fps(ScreenFps::Fps30));
        let initial = controller.rate();
        let mut report = ReceptionReport {
            ssrc: 8,
            fraction_lost: 32,
            last_sequence_number: 100,
            ..Default::default()
        };
        controller.observe(9, &report);
        assert_eq!(controller.rate().kbps, initial.kbps);
        report.ssrc = 9;
        controller.observe(9, &report);
        assert_eq!(controller.rate().kbps, initial.kbps / 2);
        assert_eq!(controller.rate().fps, initial.fps / 2);

        report.fraction_lost = 0;
        for sequence in [100, 99, 101, 101, 102] {
            report.last_sequence_number = sequence;
            controller.observe(9, &report);
        }
        assert_eq!(controller.rate().kbps, initial.kbps / 2);
        for sequence in 103..=120 {
            report.last_sequence_number = sequence;
            controller.observe(9, &report);
            assert!(controller.rate().kbps <= initial.kbps);
        }
        assert_eq!(controller.rate().fps, initial.fps);

        report.fraction_lost = 32;
        for sequence in 121..=130 {
            report.last_sequence_number = sequence;
            controller.observe(9, &report);
        }
        assert_eq!(controller.rate().kbps, MIN_VIDEO_KBPS);
        assert_eq!(controller.rate().fps, 5);
    }

    #[test]
    fn viewer_loss_lowers_video_bitrate_and_clean_reports_recover() {
        let mut controller =
            CongestionControl::new(ScreenQuality::default().with_fps(ScreenFps::Fps30));
        let initial = controller.rate().kbps;
        controller.observe_viewer(0);
        controller.observe_viewer(1);
        controller.observe_viewer(2);
        assert_eq!(controller.rate().kbps, initial);
        controller.observe_viewer(40);
        assert_eq!(controller.rate().kbps, initial / 2);
        let lowered = controller.rate().kbps;
        controller.observe_viewer(20);
        assert!(controller.rate().kbps < lowered);
        for _ in 0..9 {
            controller.observe_viewer(0);
        }
        assert!(controller.rate().kbps > lowered);
        assert!(controller.rate().kbps <= initial);
    }

    #[test]
    fn pacing_limits_keyframe_bursts_and_slows_the_next_packet_on_loss() {
        let start = Instant::now();
        let mut pacer = Pacer::new(start, 1600);
        for _ in 0..2 {
            assert_eq!(pacer.reserve(1300, start, 1600), None);
        }
        assert_eq!(
            pacer.reserve(1300, start, 1600),
            Some(start + Duration::from_micros(6500))
        );
        let slower = start + Duration::from_micros(13_000);
        assert_eq!(pacer.reserve(1300, start, 800), Some(slower));
        assert_eq!(pacer.reserve(1300, slower, 800), None);
        assert!(pacer.reserve(1300, slower, 800).is_some());

        let resumed = slower + Duration::from_secs(2);
        assert_eq!(pacer.reserve(1300, resumed, 800), None);
        assert_eq!(pacer.reserve(1300, resumed, 800), None);
        assert!(pacer.reserve(1300, resumed, 800).is_some());
    }
}
