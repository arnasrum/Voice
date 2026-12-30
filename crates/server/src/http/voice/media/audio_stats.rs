use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

use voice_protocol::media_stats::{
    LegStats, ReceiverReportBlock, audio_stats_enabled, summarize_transport_feedback,
};
use webrtc::{
    Error,
    interceptor::Error as InterceptorError,
    rtcp::{
        packet::Packet as RtcpPacket,
        receiver_report::ReceiverReport,
        transport_feedbacks::transport_layer_cc::{
            PacketStatusChunk, SymbolTypeTcc, TransportLayerCc,
        },
    },
    rtp_transceiver::{rtp_receiver::RTCRtpReceiver, rtp_sender::RTCRtpSender},
    srtp::Error as SrtpError,
};

use super::PACKET_BUFFER;

pub(super) type SharedStats = Arc<Mutex<LegStats>>;
pub(super) type SharedTransport = Arc<Mutex<LegStats>>;
const LOG_INTERVAL: Duration = Duration::from_secs(5);

pub(super) fn new_stats() -> SharedStats {
    Arc::new(Mutex::new(LegStats::default()))
}

pub(super) fn reset_stats(stats: &SharedStats) {
    *stats.lock().unwrap() = LegStats::default();
}

pub(super) async fn drain_rtcp(
    sender: Arc<RTCRtpSender>,
    stats: SharedStats,
    transport: Option<SharedTransport>,
) {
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
                let observed = match &transport {
                    Some(transport) => observe_transport_feedback(&packets, transport),
                    None => observe_transport_feedback(&packets, &stats),
                } || observed;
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

pub(super) fn observe_transport_feedback(
    packets: &[Box<dyn RtcpPacket + Send + Sync>],
    stats: &Mutex<LegStats>,
) -> bool {
    let mut observed = false;
    for packet in packets {
        let Some(report) = packet.as_any().downcast_ref::<TransportLayerCc>() else {
            continue;
        };
        let mut symbols = Vec::new();
        for chunk in &report.packet_chunks {
            match chunk {
                PacketStatusChunk::RunLengthChunk(run) => {
                    symbols.extend(std::iter::repeat_n(
                        run.packet_status_symbol,
                        usize::from(run.run_length),
                    ));
                }
                PacketStatusChunk::StatusVectorChunk(vector) => {
                    symbols.extend(vector.symbol_list.iter().copied());
                }
            }
        }
        symbols.truncate(usize::from(report.packet_status_count));
        let mut deltas = report.recv_deltas.iter();
        let mut received = Vec::with_capacity(symbols.len());
        let mut aligned = Vec::with_capacity(symbols.len());
        for symbol in symbols {
            match symbol {
                SymbolTypeTcc::PacketNotReceived => {
                    received.push(false);
                    aligned.push(None);
                }
                SymbolTypeTcc::PacketReceivedSmallDelta
                | SymbolTypeTcc::PacketReceivedLargeDelta => {
                    received.push(true);
                    aligned.push(deltas.next().map(|delta| delta.delta));
                }
                SymbolTypeTcc::PacketReceivedWithoutDelta => {
                    received.push(true);
                    aligned.push(None);
                }
            }
        }
        let feedback = summarize_transport_feedback(&received, &aligned, 20_000);
        stats.lock().unwrap().observe_transport(feedback);
        observed = true;
    }
    observed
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
        packet::Packet as RtcpPacket,
        receiver_report::ReceiverReport,
        reception_report::ReceptionReport,
        transport_feedbacks::transport_layer_cc::{
            PacketStatusChunk, RecvDelta, RunLengthChunk, SymbolTypeTcc, TransportLayerCc,
        },
    };

    use super::{malformed_rtcp, observe_receiver_reports, observe_transport_feedback};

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
    fn transport_feedback_updates_server_leg_stats() {
        let report: Box<dyn RtcpPacket + Send + Sync> = Box::new(TransportLayerCc {
            sender_ssrc: 8,
            media_ssrc: 42,
            base_sequence_number: 10,
            packet_status_count: 4,
            packet_chunks: vec![PacketStatusChunk::RunLengthChunk(RunLengthChunk {
                packet_status_symbol: SymbolTypeTcc::PacketReceivedSmallDelta,
                run_length: 4,
                ..Default::default()
            })],
            recv_deltas: vec![20_000, 20_000, 30_000, 20_000]
                .into_iter()
                .map(|delta| RecvDelta {
                    type_tcc_packet: SymbolTypeTcc::PacketReceivedSmallDelta,
                    delta,
                })
                .collect(),
            ..Default::default()
        });
        let stats = Mutex::new(LegStats::default());
        assert!(observe_transport_feedback(&[report], &stats));
        let observed = stats.lock().unwrap();
        assert_eq!(observed.reports, 1);
        assert_eq!(observed.fraction_lost, 0);
        assert_eq!(observed.jitter, 120);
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
