use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use voice_protocol::media_stats::{LegStats, ReceiverReportBlock, audio_stats_enabled};
use webrtc::{
    Error,
    interceptor::Error as InterceptorError,
    rtcp::{packet::Packet as RtcpPacket, receiver_report::ReceiverReport},
    rtp_transceiver::{rtp_receiver::RTCRtpReceiver, rtp_sender::RTCRtpSender},
    srtp::Error as SrtpError,
};

use super::PACKET_BUFFER;

pub(super) type SharedStats = Arc<Mutex<LegStats>>;
const LOG_INTERVAL: Duration = Duration::from_secs(5);

pub(super) fn new_stats() -> SharedStats {
    Arc::new(Mutex::new(LegStats::default()))
}

pub(super) fn reset_stats(stats: &SharedStats) {
    *stats.lock().unwrap() = LegStats::default();
}

pub(super) async fn drain_rtcp(sender: Arc<RTCRtpSender>, stats: SharedStats) {
    let expected_ssrc = sender
        .get_parameters()
        .await
        .encodings
        .first()
        .map(|encoding| encoding.ssrc)
        .filter(|ssrc| *ssrc != 0);
    let mut buffer = [0; PACKET_BUFFER];
    let mut last_log: Option<Instant> = None;
    loop {
        match sender.read(&mut buffer).await {
            Ok((packets, _)) => {
                let observed =
                    observe_receiver_reports(&packets, expected_ssrc, &stats, SystemTime::now());
                if observed
                    && audio_stats_enabled()
                    && last_log.is_none_or(|last| last.elapsed() >= LOG_INTERVAL)
                {
                    eprintln!("voice audio listener stats {:?}", stats.lock().unwrap());
                    last_log = Some(Instant::now());
                }
            }
            Err(error) if malformed_rtcp(&error) => continue,
            Err(_) => return,
        }
    }
}

pub(super) fn observe_receiver_reports(
    packets: &[Box<dyn RtcpPacket + Send + Sync>],
    expected_ssrc: Option<u32>,
    stats: &Mutex<LegStats>,
    now: SystemTime,
) -> bool {
    let mut observed = false;
    let mut stats = stats.lock().unwrap();
    for packet in packets {
        let Some(report) = packet.as_any().downcast_ref::<ReceiverReport>() else {
            continue;
        };
        for block in &report.reports {
            if expected_ssrc.is_some_and(|ssrc| block.ssrc != ssrc) {
                continue;
            }
            stats.observe(
                ReceiverReportBlock {
                    fraction_lost: block.fraction_lost,
                    total_lost: block.total_lost,
                    jitter: block.jitter,
                    last_sender_report: block.last_sender_report,
                    delay: block.delay,
                },
                now,
            );
            observed = true;
        }
    }
    observed
}

pub(super) async fn drain_receiver_rtcp(receiver: Arc<RTCRtpReceiver>) {
    let mut buffer = [0; PACKET_BUFFER];
    loop {
        match receiver.read(&mut buffer).await {
            Ok(_) => {}
            Err(error) if malformed_rtcp(&error) => continue,
            Err(_) => return,
        }
    }
}

pub(super) fn malformed_rtcp(error: &Error) -> bool {
    match error {
        Error::Rtcp(_) | Error::Interceptor(InterceptorError::Rtcp(_)) => true,
        Error::Srtp(SrtpError::Rtcp(_))
        | Error::Interceptor(InterceptorError::Srtp(SrtpError::Rtcp(_))) => true,
        Error::Util(error) | Error::Interceptor(InterceptorError::Util(error)) => {
            error.downcast_ref::<Error>().is_some_and(malformed_rtcp)
        }
        Error::Srtp(SrtpError::Util(error))
        | Error::Interceptor(InterceptorError::Srtp(SrtpError::Util(error))) => {
            error.downcast_ref::<Error>().is_some_and(malformed_rtcp)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::Mutex,
        time::{Duration, SystemTime},
    };

    use voice_protocol::media_stats::{LegStats, ntp_middle};
    use webrtc::rtcp::{
        packet::Packet as RtcpPacket, receiver_report::ReceiverReport,
        reception_report::ReceptionReport,
    };

    use super::{malformed_rtcp, observe_receiver_reports};

    #[test]
    fn receiver_report_blocks_update_server_leg_stats() {
        let now = SystemTime::UNIX_EPOCH + Duration::from_secs(10);
        let now_middle = ntp_middle(now);
        let report: Box<dyn RtcpPacket + Send + Sync> = Box::new(ReceiverReport {
            ssrc: 8,
            reports: vec![ReceptionReport {
                ssrc: 42,
                fraction_lost: 64,
                total_lost: 9,
                last_sequence_number: 100,
                jitter: 320,
                last_sender_report: now_middle.wrapping_sub(65_536),
                delay: 16_384,
            }],
            ..Default::default()
        });
        let stats = Mutex::new(LegStats::default());
        assert!(observe_receiver_reports(&[report], Some(42), &stats, now));
        let observed = stats.lock().unwrap();
        assert_eq!(observed.reports, 1);
        assert_eq!(observed.fraction_lost, 64);
        assert_eq!(observed.cumulative_lost, 9);
        assert_eq!(observed.jitter, 320);
        assert_eq!(observed.rtt, Some(Duration::from_millis(750)));
    }

    #[test]
    fn unrelated_report_blocks_are_ignored() {
        let report: Box<dyn RtcpPacket + Send + Sync> = Box::new(ReceiverReport {
            ssrc: 8,
            reports: vec![ReceptionReport {
                ssrc: 99,
                ..Default::default()
            }],
            ..Default::default()
        });
        let stats = Mutex::new(LegStats::default());
        assert!(!observe_receiver_reports(
            &[report],
            Some(42),
            &stats,
            SystemTime::UNIX_EPOCH
        ));
        assert_eq!(stats.lock().unwrap().reports, 0);
    }

    #[test]
    fn malformed_rtcp_errors_keep_the_drain_loop_alive() {
        use webrtc::Error;

        assert!(!malformed_rtcp(&Error::ErrClosedPipe));
        assert!(!malformed_rtcp(&Error::Srtp(
            webrtc::srtp::Error::SessionEof
        )));
        let closed = Error::Srtp(webrtc::srtp::Error::Util(
            webrtc::util::Error::ErrBufferClosed,
        ));
        let wrapped = Error::Interceptor(webrtc::interceptor::Error::Util(
            webrtc::util::Error::from_std(closed),
        ));
        assert!(!malformed_rtcp(&wrapped));
    }
}
