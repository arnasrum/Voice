use std::{net::SocketAddr, sync::Arc, time::Duration};

use anyhow::Context;
use tokio::{
    net::UdpSocket,
    sync::{broadcast, watch},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
use voice_protocol::{SCREEN_SHARE_RTP_EXTENSION, ScreenCapabilities};
use webrtc::{
    api::{
        API, APIBuilder,
        interceptor_registry::{configure_rtcp_reports, configure_twcc_receiver_only},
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
    media::Sample,
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        peer_connection_state::RTCPeerConnectionState, policy::bundle_policy::RTCBundlePolicy,
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::{
        RTCPFeedback, RTCRtpTransceiverInit,
        rtp_codec::{
            RTCRtpCodecCapability, RTCRtpCodecParameters, RTCRtpHeaderExtensionCapability,
            RTPCodecType,
        },
        rtp_sender::RTCRtpSender,
        rtp_transceiver_direction::RTCRtpTransceiverDirection,
    },
    track::{
        track_local::track_local_static_sample::TrackLocalStaticSample, track_remote::TrackRemote,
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
        // A NACK responder could retransmit a stopped share from its packet cache.
        let interceptors =
            configure_twcc_receiver_only(configure_rtcp_reports(Registry::new()), &mut codecs)?;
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
        let (screen, mut screen_input) = ScreenMedia::new(&self.0, &source, caps).await?;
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
}

struct ForwardSlot {
    member_id: Uuid,
    sender: Arc<RTCRtpSender>,
    track: Arc<TrackLocalStaticSample>,
    stats: audio_stats::SharedStats,
    rtcp: JoinHandle<()>,
    active: Option<ForwardSource>,
}

struct ForwardSource {
    id: u64,
    stopped: CancellationToken,
    relay: JoinHandle<()>,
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
                let track = Arc::new(TrackLocalStaticSample::new(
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
                self.slots.push(ForwardSlot {
                    member_id: source.member_id,
                    sender,
                    track,
                    stats: Arc::clone(&stats),
                    rtcp: tokio::spawn(audio_stats::drain_rtcp(rtcp_sender, stats)),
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
                stopped: source.stopped.clone(),
                relay: tokio::spawn(relay(
                    source,
                    room.source.stopped.clone(),
                    Arc::clone(&slot.sender),
                    Arc::clone(&slot.track),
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
        let _ = source.packets.send(packet.payload);
    }
}

async fn relay(
    source: Arc<Source>,
    recipient_stop: CancellationToken,
    sender: Arc<RTCRtpSender>,
    track: Arc<TrackLocalStaticSample>,
) {
    tokio::select! {
        biased;
        _ = source.stopped.cancelled() => {}
        _ = recipient_stop.cancelled() => {}
        _ = forward_audio(&source, &sender, &track) => {}
    }
}

async fn forward_audio(source: &Source, sender: &RTCRtpSender, track: &TrackLocalStaticSample) {
    sender.wait_for_send().await;
    let mut packets = source.packets.subscribe();
    loop {
        match packets.recv().await {
            Ok(data) => {
                let sample = Sample {
                    data,
                    duration: Duration::from_millis(20),
                    ..Default::default()
                };
                let _ = track.write_sample(&sample).await;
            }
            Err(broadcast::error::RecvError::Lagged(_)) => packets = source.packets.subscribe(),
            Err(broadcast::error::RecvError::Closed) => break,
        }
    }
}

fn opus() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_OPUS.into(),
        clock_rate: 48_000,
        channels: 2,
        sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
        ..Default::default()
    }
}

fn vp8() -> RTCRtpCodecCapability {
    RTCRtpCodecCapability {
        mime_type: MIME_TYPE_VP8.into(),
        clock_rate: 90_000,
        rtcp_feedback: vec![RTCPFeedback {
            typ: "nack".into(),
            parameter: "pli".into(),
        }],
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
