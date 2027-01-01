use std::{
    net::SocketAddr,
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::Context;
use tokio::{
    net::UdpSocket,
    sync::{broadcast, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use voice_protocol::{
    CAMERA_RTP_EXTENSION, CameraCapabilities, SCREEN_SHARE_RTP_EXTENSION, ScreenCapabilities,
};
use webrtc::{
    api::{
        API, APIBuilder,
        interceptor_registry::configure_rtcp_reports,
        media_engine::{MIME_TYPE_OPUS, MIME_TYPE_VP8, MediaEngine},
        setting_engine::SettingEngine,
    },
    ice::{
        mdns::MulticastDnsMode,
        network_type::NetworkType,
        udp_mux::{UDPMux, UDPMuxDefault, UDPMuxParams},
        udp_network::UDPNetwork,
    },
    ice_transport::ice_candidate_type::RTCIceCandidateType,
    interceptor::registry::Registry,
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        peer_connection_state::RTCPeerConnectionState, policy::bundle_policy::RTCBundlePolicy,
        sdp::session_description::RTCSessionDescription,
    },
    rtp::packet::Packet,
    rtp_transceiver::{
        RTCPFeedback, RTCRtpTransceiverInit, TYPE_RTCP_FB_NACK, TYPE_RTCP_FB_TRANSPORT_CC,
        rtp_codec::{
            RTCRtpCodecCapability, RTCRtpCodecParameters, RTCRtpHeaderExtensionCapability,
            RTPCodecType,
        },
        rtp_sender::RTCRtpSender,
        rtp_transceiver_direction::RTCRtpTransceiverDirection,
    },
    sdp::extmap::TRANSPORT_CC_URI,
    track::{
        track_local::{TrackLocalWriter, track_local_static_rtp::TrackLocalStaticRTP},
        track_remote::TrackRemote,
    },
};

use super::{
    MediaSettings,
    room::{Participation, Source},
};

mod audio_stats;
mod screen;
pub(super) use screen::ScreenMedia;

const PACKET_BUFFER: usize = 1500;
const VP8_PAYLOAD_TYPE: u8 = 96;
const AUDIO_FRAME_SAMPLES: u32 = 960;
const REPLACEMENT_GUARD_PACKETS: u32 = 64;

pub(super) struct Media {
    api: API,
    mux: Arc<UDPMuxDefault>,
}

impl Media {
    pub(super) async fn listen(settings: MediaSettings) -> anyhow::Result<Self> {
        let mut codecs = MediaEngine::default();
        codecs.register_codec(
            RTCRtpCodecParameters {
                capability: opus(),
                payload_type: 111,
                ..Default::default()
            },
            RTPCodecType::Audio,
        )?;
        // Registering the codec does not add a video m-line to an audio-only peer.
        codecs.register_codec(
            RTCRtpCodecParameters {
                capability: vp8(),
                payload_type: VP8_PAYLOAD_TYPE,
                ..Default::default()
            },
            RTPCodecType::Video,
        )?;
        codecs.register_header_extension(
            RTCRtpHeaderExtensionCapability {
                uri: SCREEN_SHARE_RTP_EXTENSION.into(),
            },
            RTPCodecType::Video,
            None,
        )?;
        codecs.register_header_extension(
            RTCRtpHeaderExtensionCapability {
                uri: CAMERA_RTP_EXTENSION.into(),
            },
            RTPCodecType::Video,
            None,
        )?;
        codecs.register_header_extension(
            RTCRtpHeaderExtensionCapability {
                uri: TRANSPORT_CC_URI.into(),
            },
            RTPCodecType::Audio,
            None,
        )?;
        // Same-SSRC NACK retransmission and TWCC for both audio and video.
        let interceptors = audio_interceptors();
        let socket = UdpSocket::bind(settings.listen)
            .await
            .with_context(|| format!("Could not bind {} (VOICE_MEDIA_LISTEN)", settings.listen))?;
        let address = socket.local_addr()?;
        let mux = UDPMuxDefault::new(UDPMuxParams::new(socket));
        let mut ice = SettingEngine::default();
        ice.set_udp_network(UDPNetwork::Muxed(mux.clone()));
        ice.set_network_types(vec![if address.is_ipv4() {
            NetworkType::Udp4
        } else {
            NetworkType::Udp6
        }]);
        ice.set_ice_multicast_dns_mode(MulticastDnsMode::Disabled);
        ice.set_include_loopback_candidate(true);
        if let Some(ip) = settings.advertise {
            let base_ip = if address.ip().is_unspecified() {
                // A route lookup without sending packets selects one local interface for NAT.
                let probe = std::net::UdpSocket::bind(SocketAddr::new(address.ip(), 0))?;
                probe.connect(if address.is_ipv4() {
                    "192.0.2.1:9"
                } else {
                    "[2001:db8::1]:9"
                })?;
                probe.local_addr()?.ip()
            } else {
                address.ip()
            };
            // Multiple base candidates would all map to the same UDP socket and advertised pair.
            ice.set_ip_filter(Box::new(move |candidate| candidate == base_ip));
            ice.set_nat_1to1_ips(vec![ip.to_string()], RTCIceCandidateType::Host);
        } else if !address.ip().is_unspecified() {
            ice.set_ip_filter(Box::new(move |candidate| candidate == address.ip()));
        }
        let api = APIBuilder::new()
            .with_setting_engine(ice)
            .with_media_engine(codecs)
            .with_interceptor_registry(interceptors)
            .build();
        eprintln!("Voice media listening on {address}/udp");
        Ok(Self { api, mux })
    }

    pub(super) async fn peer(&self) -> webrtc::error::Result<Peer> {
        let connection = self
            .api
            .new_peer_connection(RTCConfiguration {
                bundle_policy: RTCBundlePolicy::MaxBundle,
                ..Default::default()
            })
            .await?;
        Ok(Peer(Arc::new(connection)))
    }
}

impl Drop for Media {
    fn drop(&mut self) {
        let mux = Arc::clone(&self.mux);
        tokio::spawn(async move {
            let _ = mux.close().await;
        });
    }
}

pub(super) struct Peer(Arc<RTCPeerConnection>);

pub(super) struct Uplink {
    pub(super) state: watch::Receiver<RTCPeerConnectionState>,
    pub(super) lost: CancellationToken,
}

impl Peer {
    #[cfg(test)]
    fn connection(&self) -> &RTCPeerConnection {
        &self.0
    }

    pub(super) async fn uplink(
        &self,
        source: Arc<Source>,
        caps: ScreenCapabilities,
        camera_caps: CameraCapabilities,
    ) -> webrtc::error::Result<(Uplink, ScreenMedia)> {
        let uplink = self
            .0
            .add_transceiver_from_kind(
                RTPCodecType::Audio,
                Some(transceiver_init(RTCRtpTransceiverDirection::Recvonly)),
            )
            .await?;
        let receiver = uplink.receiver().await;
        tokio::spawn(audio_stats::drain_receiver_rtcp(receiver));
        let uplink = Arc::downgrade(&uplink);
        let (screen, mut screen_input, mut camera_input, mut screen_audio_input) =
            ScreenMedia::new(&self.0, &source, caps, camera_caps).await?;
        let (notify, state) = watch::channel(self.0.connection_state());
        self.0
            .on_peer_connection_state_change(Box::new(move |state| {
                notify.send_replace(state);
                Box::pin(async {})
            }));
        let lost = CancellationToken::new();
        let track_lost = lost.clone();
        self.0.on_track(Box::new(move |track, _, transceiver| {
            if uplink.as_ptr() == Arc::as_ptr(&transceiver) {
                let source = Arc::clone(&source);
                let lost = track_lost.clone();
                // webrtc serializes on_track callbacks; audio must not hold up video.
                tokio::spawn(async move {
                    tokio::select! {
                        biased;
                        _ = source.stopped.cancelled() => {}
                        _ = receive_audio(&source, &track) => lost.cancel(),
                    }
                });
            } else if screen_input
                .as_ref()
                .is_some_and(|(video, _)| video.as_ptr() == Arc::as_ptr(&transceiver))
                && let Some((_, incoming)) = screen_input.take()
            {
                let _ = incoming.try_send(track);
            } else if camera_input
                .as_ref()
                .is_some_and(|(video, _)| video.as_ptr() == Arc::as_ptr(&transceiver))
                && let Some((_, incoming)) = camera_input.take()
            {
                let _ = incoming.try_send(track);
            } else if screen_audio_input
                .as_ref()
                .is_some_and(|(audio, _)| audio.as_ptr() == Arc::as_ptr(&transceiver))
                && let Some((_, incoming)) = screen_audio_input.take()
            {
                let _ = incoming.try_send(track);
            }
            Box::pin(async {})
        }));
        Ok((Uplink { state, lost }, screen))
    }

    pub(super) async fn set_answer(
        &self,
        mut answer: RTCSessionDescription,
    ) -> webrtc::error::Result<()> {
        if answer.sdp.lines().any(|line| line.starts_with("m=video ")) {
            screen::normalize_rejected_video(&mut answer, &self.0.get_transceivers().await)?;
        }
        self.0.set_remote_description(answer).await
    }

    pub(super) async fn offer(&self) -> anyhow::Result<String> {
        let offer = self.0.create_offer(None).await?;
        let mut gathered = self.0.gathering_complete_promise().await;
        self.0.set_local_description(offer).await?;
        gathered.recv().await;
        let local = self
            .0
            .local_description()
            .await
            .context("No local voice offer")?;
        anyhow::ensure!(
            local
                .sdp
                .lines()
                .any(|line| line.starts_with("a=candidate:")),
            "No voice media candidate"
        );
        Ok(local.sdp)
    }
}

impl Drop for Peer {
    fn drop(&mut self) {
        let peer = Arc::clone(&self.0);
        tokio::spawn(async move {
            let _ = peer.close().await;
        });
    }
}

#[derive(Default)]
pub(super) struct ForwardTracks {
    slots: Vec<ForwardSlot>,
    listener_id: u64,
    transport: audio_stats::SharedTransport,
}

struct ForwardSlot {
    member_id: Uuid,
    sender: Arc<RTCRtpSender>,
    track: Arc<TrackLocalStaticRTP>,
    timeline: Arc<Mutex<Timeline>>,
    stats: audio_stats::SharedStats,
    rtcp: JoinHandle<()>,
    active: Option<ForwardSource>,
}

struct ForwardSource {
    id: u64,
    source: Arc<Source>,
    stopped: CancellationToken,
    relay: JoinHandle<()>,
}

impl Drop for ForwardTracks {
    fn drop(&mut self) {
        for slot in &self.slots {
            if let Some(active) = &slot.active {
                active.source.remove_listener_quality(self.listener_id);
            }
        }
    }
}

impl Drop for ForwardSlot {
    fn drop(&mut self) {
        self.rtcp.abort();
        if let Some(active) = &self.active {
            active.relay.abort();
        }
    }
}

impl ForwardTracks {
    pub(super) fn new(listener_id: u64) -> Self {
        Self {
            slots: Vec::new(),
            listener_id,
            transport: Arc::new(Mutex::new(voice_protocol::media_stats::LegStats::default())),
        }
    }

    pub(super) fn sync_feedback(&self) {
        let transport = self.transport.lock().unwrap().clone();
        for slot in &self.slots {
            if let Some(active) = &slot.active {
                let mut stats = slot.stats.lock().unwrap().clone();
                stats.reports = stats.reports.saturating_add(transport.reports);
                stats.fraction_lost = stats.fraction_lost.max(transport.fraction_lost);
                stats.jitter = stats.jitter.max(transport.jitter);
                active
                    .source
                    .update_listener_quality(self.listener_id, &stats);
            }
        }
    }

    pub(super) async fn update(
        &mut self,
        peer: &Peer,
        room: &Participation<'_>,
    ) -> webrtc::error::Result<bool> {
        for slot in &mut self.slots {
            if slot
                .active
                .as_ref()
                .is_some_and(|source| source.stopped.is_cancelled())
                && let Some(source) = slot.active.take()
            {
                source.source.remove_listener_quality(self.listener_id);
                source.relay.abort();
                let _ = source.relay.await;
            }
        }
        let mut changed = false;
        for (id, source) in room.new_sources(|id| {
            self.slots
                .iter()
                .any(|slot| slot.active.as_ref().is_some_and(|source| source.id == id))
        }) {
            let existing = self
                .slots
                .iter()
                .position(|slot| slot.active.is_none() && slot.member_id == source.member_id);
            let slot = if let Some(index) = existing {
                &mut self.slots[index]
            } else {
                // Reuse negotiated senders across rejoins, but keep each
                // member's track id stable so listeners can map RTP to a member.
                let track = Arc::new(TrackLocalStaticRTP::new(
                    opus(),
                    source.member_id.to_string(),
                    "voice".into(),
                ));
                let transceiver = peer
                    .0
                    .add_transceiver_from_track(
                        track.clone(),
                        Some(transceiver_init(RTCRtpTransceiverDirection::Sendonly)),
                    )
                    .await?;
                let sender = transceiver.sender().await;
                let rtcp_sender = Arc::clone(&sender);
                let stats = audio_stats::new_stats();
                let transport = Arc::clone(&self.transport);
                self.slots.push(ForwardSlot {
                    member_id: source.member_id,
                    sender,
                    track,
                    timeline: Arc::new(Mutex::new(Timeline::default())),
                    stats: Arc::clone(&stats),
                    rtcp: tokio::spawn(audio_stats::drain_rtcp(
                        rtcp_sender,
                        stats,
                        Some(transport),
                    )),
                    active: None,
                });
                changed = true;
                self.slots.last_mut().expect("slot just added")
            };
            if existing.is_some() {
                audio_stats::reset_stats(&slot.stats);
            }
            slot.active = Some(ForwardSource {
                id,
                source: Arc::clone(&source),
                stopped: source.stopped.clone(),
                relay: tokio::spawn(relay(
                    source,
                    room.source.stopped.clone(),
                    Arc::clone(&slot.sender),
                    Arc::clone(&slot.track),
                    Arc::clone(&slot.timeline),
                )),
            });
        }
        Ok(changed)
    }
}

async fn receive_audio(source: &Source, track: &TrackRemote) {
    source.ready.cancelled().await;
    let mut buffer = [0; PACKET_BUFFER];
    while let Ok((packet, _)) = track.read(&mut buffer).await {
        let _ = source.packets.send(packet);
    }
}

async fn relay(
    source: Arc<Source>,
    recipient_stop: CancellationToken,
    sender: Arc<RTCRtpSender>,
    track: Arc<TrackLocalStaticRTP>,
    timeline: Arc<Mutex<Timeline>>,
) {
    tokio::select! {
        biased;
        _ = source.stopped.cancelled() => {}
        _ = recipient_stop.cancelled() => {}
        _ = forward_audio(&source, &sender, &track, &timeline) => {}
    }
}

async fn forward_audio(
    source: &Source,
    sender: &RTCRtpSender,
    track: &TrackLocalStaticRTP,
    timeline: &Mutex<Timeline>,
) {
    let mut packets = source.packets.subscribe();
    sender.wait_for_send().await;
    let mut started = false;
    loop {
        match packets.recv().await {
            Ok(mut packet) => {
                if started {
                    if !timeline.lock().unwrap().map_packet(&mut packet) {
                        continue;
                    }
                } else {
                    timeline.lock().unwrap().start_source(&mut packet);
                    started = true;
                }
                packet.header.version = 2;
                // Voice media negotiates no end-to-end RTP header extensions;
                // transport-cc is hop-by-hop and must not leak between legs.
                packet.header.extension = false;
                packet.header.extension_profile = 0;
                packet.header.extensions.clear();
                packet.header.extensions_padding = 0;
                let _ = track.write_rtp(&packet).await;
            }
            Err(broadcast::error::RecvError::Lagged(_)) => packets = source.packets.subscribe(),
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

#[derive(Default)]
struct Timeline {
    sequence_offset: u16,
    timestamp_offset: u32,
    last_sequence: Option<u16>,
    last_timestamp: u32,
    replacement_floor: Option<u16>,
    replacement_packets: u32,
}

impl Timeline {
    fn start_source(&mut self, packet: &mut Packet) {
        let sender_sequence = packet.header.sequence_number;
        let sender_timestamp = packet.header.timestamp;
        if let Some(last_sequence) = self.last_sequence {
            self.replacement_floor = Some(last_sequence);
            self.replacement_packets = 0;
            self.sequence_offset = last_sequence.wrapping_add(1).wrapping_sub(sender_sequence);
            self.timestamp_offset = self
                .last_timestamp
                .wrapping_add(AUDIO_FRAME_SAMPLES)
                .wrapping_sub(sender_timestamp);
        } else {
            self.replacement_floor = None;
            self.replacement_packets = 0;
            self.sequence_offset = 0;
            self.timestamp_offset = 0;
        }
        self.apply(packet, true);
    }

    fn map_packet(&mut self, packet: &mut Packet) -> bool {
        self.apply(packet, false)
    }

    fn apply(&mut self, packet: &mut Packet, first: bool) -> bool {
        let sequence = packet
            .header
            .sequence_number
            .wrapping_add(self.sequence_offset);
        let timestamp = packet.header.timestamp.wrapping_add(self.timestamp_offset);
        if let Some(floor) = self.replacement_floor
            && (sequence.wrapping_sub(floor) as i16) <= 0
        {
            return false;
        }
        if self.replacement_floor.is_some() {
            self.replacement_packets = self.replacement_packets.saturating_add(1);
            if self.replacement_packets >= REPLACEMENT_GUARD_PACKETS {
                self.replacement_floor = None;
                self.replacement_packets = 0;
            }
        }
        packet.header.sequence_number = sequence;
        packet.header.timestamp = timestamp;
        let newer = self.last_sequence.is_none_or(|last| {
            let distance = sequence.wrapping_sub(last) as i16;
            distance > 0
        });
        if first || newer {
            self.last_sequence = Some(sequence);
            self.last_timestamp = timestamp;
        }
        true
    }
}

fn opus() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_OPUS.into(),
        clock_rate: 48_000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
        rtcp_feedback: vec![
            RTCPFeedback {
                typ: TYPE_RTCP_FB_NACK.into(),
                parameter: String::new(),
            },
            RTCPFeedback {
                typ: TYPE_RTCP_FB_TRANSPORT_CC.into(),
                parameter: String::new(),
            },
        ],
        ..Default::default()
    }
}

fn audio_interceptors() -> Registry {
    let mut registry = configure_rtcp_reports(Registry::new());
    // TWCC sender runs before the NACK responder so retransmissions get a
    // fresh transport-wide sequence number.
    registry.add(Box::new(
        webrtc::interceptor::twcc::sender::Sender::builder(),
    ));
    registry.add(Box::new(
        webrtc::interceptor::nack::responder::Responder::builder().with_log2_size(8),
    ));
    registry.add(Box::new(
        webrtc::interceptor::nack::generator::Generator::builder()
            .with_log2_size_minus_6(3)
            .with_skip_last_n(2)
            .with_interval(Duration::from_millis(40)),
    ));
    registry.add(Box::new(
        webrtc::interceptor::twcc::receiver::Receiver::builder(),
    ));
    registry
}

fn vp8() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_VP8.into(),
        clock_rate: 90_000,
        rtcp_feedback: vec![
            RTCPFeedback {
                typ: "nack".into(),
                parameter: String::new(),
            },
            RTCPFeedback {
                typ: "nack".into(),
                parameter: "pli".into(),
            },
        ],
        ..Default::default()
    }
}

fn transceiver_init(direction: RTCRtpTransceiverDirection) -> RTCRtpTransceiverInit {
    RTCRtpTransceiverInit {
        direction,
        send_encodings: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
