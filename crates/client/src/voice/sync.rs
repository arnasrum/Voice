//! Cross-stream A/V scheduling from RTCP Sender Report mappings and the
//! receiver's audio playout delay.
//!
//! The relay stamps every forwarded RTP stream with its own timestamp, but the
//! webrtc-rs sender-report interceptor maps each stream's timestamps to the
//! server wall clock. Both audio and video Sender Reports therefore share one
//! NTP timeline. We estimate the local-to-server offset from arriving audio
//! packets, add the jitter buffer's target delay, and present video frames when
//! the corresponding audio sample is due.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use voice_protocol::media_stats::ntp_middle;

/// Output ring cushion and resampler latency not included in the jitter
/// buffer's target delay. `device.rs` keeps 20 ms queued in the output ring.
const OUTPUT_CUSHION: Duration = Duration::from_millis(20);
/// Bound a correction so a stale or malformed SR cannot stall video.
const MAX_SYNC_DELAY: Duration = Duration::from_millis(500);
/// Keep enough observations to ignore isolated late audio packets.
const OFFSET_WINDOW: Duration = Duration::from_secs(5);

/// Mapping from one RTP stream's timestamps to the server NTP clock, learned
/// from RTCP Sender Reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NtpMap {
    ntp: u32,
    rtp: u32,
    clock: u32,
}

impl NtpMap {
    fn from_report(ntp: u32, rtp: u32, clock: u32) -> Option<Self> {
        (clock != 0).then_some(Self { ntp, rtp, clock })
    }

    /// Estimated NTP-middle timestamp for an RTP timestamp.
    fn ntp_for(self, rtp: u32) -> u32 {
        let delta = rtp.wrapping_sub(self.rtp) as i32;
        let ntp_delta = ((i128::from(delta) << 16) / i128::from(self.clock)) as i32;
        self.ntp.wrapping_add(ntp_delta as u32)
    }
}

/// Signed difference `a - b` in seconds between two NTP-middle timestamps.
fn ntp_delta_seconds(a: u32, b: u32) -> f64 {
    (a.wrapping_sub(b) as i32) as f64 / 65_536.0
}

fn secs_to_ntp(seconds: f64) -> i128 {
    (seconds * 65_536.0).round() as i128
}

#[derive(Default)]
struct OffsetWindow {
    samples: VecDeque<(Instant, f64)>,
}

impl OffsetWindow {
    fn observe(&mut self, now: Instant, offset: f64) {
        self.samples.push_back((now, offset));
        while self
            .samples
            .front()
            .is_some_and(|(at, _)| now.saturating_duration_since(*at) > OFFSET_WINDOW)
        {
            self.samples.pop_front();
        }
    }

    /// The earliest observed arrival-offset is least polluted by network delay.
    fn best(&self) -> Option<f64> {
        self.samples
            .iter()
            .map(|(_, offset)| *offset)
            .min_by(f64::total_cmp)
    }
}

pub(in crate::voice) struct MediaSync {
    maps: Mutex<HashMap<u32, NtpMap>>,
    audio_offsets: Mutex<HashMap<String, OffsetWindow>>,
    playback_delay_ms: AtomicU32,
}

impl MediaSync {
    pub(in crate::voice) fn new() -> Self {
        Self {
            maps: Mutex::new(HashMap::new()),
            audio_offsets: Mutex::new(HashMap::new()),
            playback_delay_ms: AtomicU32::new(40),
        }
    }

    pub(in crate::voice) fn observe_sender_report(
        &self,
        ssrc: u32,
        ntp: u32,
        rtp: u32,
        clock: u32,
    ) {
        if let Some(map) = NtpMap::from_report(ntp, rtp, clock) {
            self.maps.lock().unwrap().insert(ssrc, map);
        }
    }

    /// Record an audio packet's arrival against its server send timestamp.
    pub(in crate::voice) fn observe_audio(
        &self,
        source: &str,
        ssrc: u32,
        rtp: u32,
        local: SystemTime,
        monotonic: Instant,
    ) {
        let map = self.maps.lock().unwrap().get(&ssrc).copied();
        let Some(map) = map else {
            return;
        };
        let offset = ntp_delta_seconds(ntp_middle(local), map.ntp_for(rtp));
        self.audio_offsets
            .lock()
            .unwrap()
            .entry(source.to_owned())
            .or_default()
            .observe(monotonic, offset);
    }

    pub(in crate::voice) fn set_playback_delay(&self, delay: Duration) {
        let millis = delay.as_millis().min(u128::from(u32::MAX)) as u32;
        self.playback_delay_ms.store(millis, Ordering::Relaxed);
    }

    /// How long from `now` until a video frame with `rtp` from `video_ssrc`
    /// should be presented to line up with audio from `source`. `None` means
    /// no reliable mapping yet: present immediately as before.
    pub(in crate::voice) fn present_delay(
        &self,
        source: &str,
        video_ssrc: u32,
        video_rtp: u32,
        now_local_ntp: u32,
    ) -> Option<Duration> {
        let video = *self.maps.lock().unwrap().get(&video_ssrc)?;
        let offsets = self.audio_offsets.lock().unwrap();
        let offset = offsets
            .get(source)
            .and_then(OffsetWindow::best)
            .or_else(|| {
                offsets
                    .values()
                    .filter_map(OffsetWindow::best)
                    .min_by(f64::total_cmp)
            })?;
        let audio_delay =
            Duration::from_millis(u64::from(self.playback_delay_ms.load(Ordering::Relaxed)))
                + OUTPUT_CUSHION;
        let delay = secs_to_ntp(offset) + i128::from(video.ntp_for(video_rtp))
            - i128::from(now_local_ntp)
            + (audio_delay.as_secs_f64() * 65_536.0).round() as i128;
        let seconds = delay.max(0) as f64 / 65_536.0;
        Some(Duration::from_secs_f64(seconds).min(MAX_SYNC_DELAY))
    }

    pub(in crate::voice) fn present_delay_now(
        &self,
        source: &str,
        video_ssrc: u32,
        video_rtp: u32,
    ) -> Option<Duration> {
        self.present_delay(source, video_ssrc, video_rtp, ntp_middle(SystemTime::now()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUDIO_SSRC: u32 = 11;
    const VIDEO_SSRC: u32 = 22;
    const AUDIO_CLOCK: u32 = 48_000;
    const VIDEO_CLOCK: u32 = 90_000;

    fn local_ntp() -> u32 {
        ntp_middle(SystemTime::UNIX_EPOCH + Duration::from_secs(500))
    }

    fn sync_with_maps() -> MediaSync {
        let sync = MediaSync::new();
        let base_ntp = local_ntp();
        // Server sent audio and video at the same wall-clock instant, but each
        // stream has its own RTP epoch.
        sync.observe_sender_report(AUDIO_SSRC, base_ntp, 10_000, AUDIO_CLOCK);
        sync.observe_sender_report(VIDEO_SSRC, base_ntp, 50_000, VIDEO_CLOCK);
        sync
    }

    #[test]
    fn sender_report_maps_rtp_video_time_to_ntp_with_clock_rates() {
        let sync = sync_with_maps();
        let base = local_ntp();
        // 9000 video ticks at 90 kHz is 100 ms after the report.
        let at_100ms = ((9_000_i128 << 16) / 90_000) as u32;
        assert_eq!(
            sync.maps.lock().unwrap()[&VIDEO_SSRC].ntp_for(59_000),
            base.wrapping_add(at_100ms)
        );
        // 4800 audio ticks at 48 kHz is also 100 ms after the report.
        assert_eq!(
            sync.maps.lock().unwrap()[&AUDIO_SSRC].ntp_for(14_800),
            base.wrapping_add(at_100ms)
        );
    }

    #[test]
    fn audio_offset_ignores_late_packets_and_uses_the_earliest_arrival() {
        let sync = MediaSync::new();
        let base = local_ntp();
        sync.observe_sender_report(AUDIO_SSRC, base, 10_000, AUDIO_CLOCK);
        let local = SystemTime::UNIX_EPOCH + Duration::from_secs(500) + Duration::from_millis(50);
        let mono = Instant::now();
        sync.observe_audio("member", AUDIO_SSRC, 10_000, local, mono);
        // A later packet delayed by 100 ms must not move the baseline.
        sync.observe_audio(
            "member",
            AUDIO_SSRC,
            10_480,
            local + Duration::from_millis(110),
            mono + Duration::from_millis(60),
        );
        let window = sync.audio_offsets.lock().unwrap();
        let best = window["member"].best().unwrap();
        assert!((best - 0.050).abs() < 0.001, "best offset: {best}");
    }

    #[test]
    fn present_delay_waits_for_the_audio_jitter_buffer_and_reports_when_due() {
        let sync = sync_with_maps();
        let base = local_ntp();
        let local = SystemTime::UNIX_EPOCH + Duration::from_secs(500) + Duration::from_millis(50);
        let mono = Instant::now();
        sync.observe_audio("member", AUDIO_SSRC, 10_000, local, mono);
        sync.set_playback_delay(Duration::from_millis(60));
        // Video at the same media instant as the observed audio packet: the
        // frame is due after the audio buffer (60 ms) + output cushion (20 ms).
        // The packet arrived 50 ms after its server send time and now is
        // that send instant: 50 ms transport + 60 ms buffer + 20 ms output.
        let delay = sync
            .present_delay("member", VIDEO_SSRC, 50_000, base)
            .unwrap();
        assert!(
            delay >= Duration::from_millis(129) && delay <= Duration::from_millis(131),
            "delay: {delay:?}"
        );
        // A video frame 100 ms in the future waits an extra 100 ms.
        let future = sync
            .present_delay("member", VIDEO_SSRC, 50_000 + 9_000, base)
            .unwrap();
        assert!(
            future >= Duration::from_millis(229) && future <= Duration::from_millis(231),
            "future delay: {future:?}"
        );
        // A frame whose time already passed presents immediately.
        let past = sync
            .present_delay(
                "member",
                VIDEO_SSRC,
                50_000u32.wrapping_sub(9_000 * 10),
                base,
            )
            .unwrap();
        assert_eq!(past, Duration::ZERO);
    }

    #[test]
    fn present_delay_falls_back_to_any_audio_stream_until_owner_audio_arrives() {
        let sync = sync_with_maps();
        let base = local_ntp();
        let local = SystemTime::UNIX_EPOCH + Duration::from_secs(500);
        sync.observe_audio("other", AUDIO_SSRC, 10_000, local, Instant::now());
        assert!(
            sync.present_delay("member", VIDEO_SSRC, 50_000, base)
                .is_some()
        );
    }

    #[test]
    fn unknown_video_mapping_or_audio_means_immediate_presentation() {
        let sync = MediaSync::new();
        assert!(
            sync.present_delay("member", VIDEO_SSRC, 50_000, local_ntp())
                .is_none()
        );
        sync.observe_sender_report(VIDEO_SSRC, local_ntp(), 50_000, VIDEO_CLOCK);
        assert!(
            sync.present_delay("member", VIDEO_SSRC, 50_000, local_ntp())
                .is_none()
        );
    }

    #[test]
    fn simulated_ten_minute_link_holds_offset_under_clock_skew_and_jitter() {
        let sync = MediaSync::new();
        let playback = Duration::from_millis(60);
        sync.set_playback_delay(playback);
        let expected = playback + OUTPUT_CUSHION;
        let base_unix = SystemTime::UNIX_EPOCH + Duration::from_secs(10_000);
        let base_server_ntp = ntp_middle(base_unix);
        let base_mono = Instant::now();
        // 100 ppm local clock skew and deterministic transport jitter.
        let skew = 100e-6_f64;
        let transport = 0.050_f64;
        let mut worst = Duration::ZERO;
        let mut sum = Duration::ZERO;
        let mut samples = 0_u32;
        for tick in 0..30_000_u32 {
            let server_time = f64::from(tick) * 0.020;
            let local_elapsed = server_time * (1.0 + skew);
            let local_unix = base_unix + Duration::from_secs_f64(local_elapsed);
            let local_ntp = ntp_middle(local_unix);
            let server_ntp = base_server_ntp.wrapping_add((server_time * 65_536.0).round() as u32);
            let audio_rtp = (10_000_u32).wrapping_add((server_time * 48_000.0) as u32);
            let video_rtp = (50_000_u32).wrapping_add((server_time * 90_000.0) as u32);
            if tick % 50 == 0 {
                sync.observe_sender_report(AUDIO_SSRC, server_ntp, audio_rtp, AUDIO_CLOCK);
                sync.observe_sender_report(VIDEO_SSRC, server_ntp, video_rtp, VIDEO_CLOCK);
            }
            // The audio packet sent 50 ms ago arrives now, with an occasional
            // late packet that the minimum filter should ignore.
            let sent_time = server_time - transport;
            let late = if tick % 37 == 0 { 0.040 } else { 0.0 };
            let audio_sent_rtp = (10_000_u32).wrapping_add((sent_time.max(0.0) * 48_000.0) as u32);
            let arrival_unix = base_unix + Duration::from_secs_f64(local_elapsed + late);
            sync.observe_audio(
                "member",
                AUDIO_SSRC,
                audio_sent_rtp,
                arrival_unix,
                base_mono + Duration::from_secs_f64(server_time + late),
            );
            let video_sent_rtp = (50_000_u32).wrapping_add((sent_time.max(0.0) * 90_000.0) as u32);
            let delay = sync
                .present_delay("member", VIDEO_SSRC, video_sent_rtp, local_ntp)
                .expect("mapped video");
            // Ignore the first few ticks while the sender-report map settles.
            if tick > 200 {
                worst = worst.max(delay);
                sum += delay;
                samples += 1;
            }
        }
        let mean = sum / samples;
        eprintln!(
            "10-minute simulation: mean={:?} worst={:?} expected={:?}",
            mean, worst, expected
        );
        assert!(
            mean.abs_diff(expected) < Duration::from_millis(5),
            "mean sync delay drifted: {mean:?} vs {expected:?}"
        );
        assert!(
            worst <= Duration::from_millis(140),
            "late audio packets moved worst-case delay to {worst:?}"
        );
    }

    #[test]
    fn delay_is_clamped_to_a_bounded_sync_window() {
        let sync = sync_with_maps();
        let base = local_ntp();
        let local = SystemTime::UNIX_EPOCH + Duration::from_secs(500);
        sync.observe_audio("member", AUDIO_SSRC, 10_000, local, Instant::now());
        // 10 seconds in the future must clamp to MAX_SYNC_DELAY.
        let far = sync
            .present_delay("member", VIDEO_SSRC, 50_000 + 10 * 90_000, base)
            .unwrap();
        assert_eq!(far, MAX_SYNC_DELAY);
    }
}
