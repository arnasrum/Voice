mod denoise;
mod device;
mod limiter;
mod local;
pub(crate) mod pcm;
mod playback;
mod stats;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc as ready_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait};
use opus::{Application, Bitrate, Channels, Encoder, Signal};
use serde::{Deserialize, Serialize};
use tokio::sync::{
    mpsc::{Sender, UnboundedSender},
    watch,
};

use denoise::LiveSuppression;
use device::{Input, Output};
pub(crate) use local::{LocalPlayback, MicTest, SampleState, play_tone};
use pcm::Resampler;
use playback::{Inbox, Mixer};
pub(crate) use stats::AudioStats;
use stats::SourceStats;

const OPUS_RATE: u32 = 48_000;
const FRAME_SAMPLES: usize = OPUS_RATE as usize / 50;
const OWNER_INTERVAL: Duration = Duration::from_millis(4);
const START_TIMEOUT: Duration = Duration::from_secs(3);
const VOICE_BITRATE: i32 = 32_000;
const VOICE_COMPLEXITY: i32 = 6;
const VOICE_LOSS_PERC: i32 = 10;

pub(crate) const DEFAULT_GAIN: f32 = 1.0;
pub(crate) const MAX_GAIN: f32 = 2.0;
pub(crate) type GainTable = Arc<Mutex<HashMap<String, f32>>>;

/// Persistence key and in-memory lookup use the server origin plus membership id.
pub(crate) fn gain_key(origin: &str, member_id: &str) -> String {
    format!("{origin}|{member_id}")
}

pub(crate) fn clamp_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, MAX_GAIN)
    } else {
        DEFAULT_GAIN
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum DeviceChoice {
    #[default]
    SystemDefault,
    Named(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Shortcut {
    pub key: String,
    #[serde(default)]
    pub control: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub platform: bool,
    #[serde(default)]
    pub shift: bool,
}

impl Default for Shortcut {
    fn default() -> Self {
        Self {
            key: String::new(),
            control: false,
            alt: false,
            platform: false,
            shift: false,
        }
    }
}

impl Shortcut {
    pub(crate) fn key(key: impl Into<String>) -> Self {
        Self {
            key: normalize_shortcut_key(&key.into()),
            ..Default::default()
        }
    }

    pub(crate) fn from_parts(
        key: impl Into<String>,
        control: bool,
        alt: bool,
        platform: bool,
        shift: bool,
    ) -> Self {
        Self {
            key: normalize_shortcut_key(&key.into()),
            control,
            alt,
            platform,
            shift,
        }
    }

    pub(crate) fn is_usable(&self) -> bool {
        !self.key.is_empty() && !is_modifier_key(&self.key)
    }

    pub(crate) fn matches_parts(
        &self,
        key: &str,
        control: bool,
        alt: bool,
        platform: bool,
        shift: bool,
    ) -> bool {
        self.key == normalize_shortcut_key(key)
            && self.control == control
            && self.alt == alt
            && self.platform == platform
            && self.shift == shift
    }

    pub(crate) fn matches_key(&self, key: &str) -> bool {
        self.key == normalize_shortcut_key(key)
    }

    pub(crate) fn label(&self) -> String {
        let mut parts = Vec::new();
        if self.control {
            parts.push("Ctrl".to_owned());
        }
        if self.platform {
            parts.push(if cfg!(target_os = "macos") {
                "Cmd".to_owned()
            } else {
                "Super".to_owned()
            });
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        if !self.key.is_empty() {
            parts.push(shortcut_key_label(&self.key));
        }
        parts.join("+")
    }
}

impl<'de> Deserialize<'de> for Shortcut {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Repr {
            Key(String),
            Chord {
                #[serde(default)]
                key: String,
                #[serde(default)]
                control: bool,
                #[serde(default)]
                alt: bool,
                #[serde(default)]
                platform: bool,
                #[serde(default)]
                shift: bool,
            },
        }
        Ok(match Repr::deserialize(deserializer)? {
            Repr::Key(key) => Shortcut::key(key),
            Repr::Chord {
                key,
                control,
                alt,
                platform,
                shift,
            } => Shortcut::from_parts(key, control, alt, platform, shift),
        })
    }
}

pub(crate) fn normalize_shortcut_key(value: &str) -> String {
    value.trim().to_lowercase()
}

pub(crate) fn is_modifier_key(key: &str) -> bool {
    matches!(
        normalize_shortcut_key(key).as_str(),
        "shift" | "control" | "alt" | "platform" | "meta" | "command" | "super" | "cmd"
    )
}

pub(crate) fn shortcut_key_label(key: &str) -> String {
    match normalize_shortcut_key(key).as_str() {
        "space" => "Space".to_owned(),
        "enter" => "Enter".to_owned(),
        "tab" => "Tab".to_owned(),
        "escape" => "Esc".to_owned(),
        "backspace" => "Backspace".to_owned(),
        "delete" => "Delete".to_owned(),
        "up" => "↑".to_owned(),
        "down" => "↓".to_owned(),
        "left" => "←".to_owned(),
        "right" => "→".to_owned(),
        other if other.chars().count() == 1 => other.to_uppercase(),
        other => other.to_owned(),
    }
}

fn primary_shortcut(key: &str, shift: bool) -> Shortcut {
    let mut shortcut = Shortcut::key(key);
    if cfg!(target_os = "macos") {
        shortcut.platform = true;
    } else {
        shortcut.control = true;
    }
    shortcut.shift = shift;
    shortcut
}

pub(crate) fn default_push_to_talk_shortcut() -> Shortcut {
    Shortcut::key("v")
}

pub(crate) fn default_toggle_mute_shortcut() -> Shortcut {
    primary_shortcut("m", true)
}

pub(crate) fn default_toggle_deafen_shortcut() -> Shortcut {
    primary_shortcut("d", true)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum NoiseSuppressionModel {
    #[default]
    Standard,
    Enhanced,
}

/// Runtime suppression setting shared with the audio thread.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum SuppressionMode {
    #[default]
    Off = 0,
    Standard = 1,
    Enhanced = 2,
}

impl SuppressionMode {
    pub(crate) fn from_settings(enabled: bool, model: NoiseSuppressionModel) -> Self {
        if !enabled {
            return Self::Off;
        }
        match model {
            NoiseSuppressionModel::Standard => Self::Standard,
            NoiseSuppressionModel::Enhanced => Self::Enhanced,
        }
    }

    pub(crate) fn from_u8(value: u8) -> Self {
        match value {
            1 => Self::Standard,
            2 => Self::Enhanced,
            _ => Self::Off,
        }
    }

    pub(crate) fn model(self) -> Option<NoiseSuppressionModel> {
        match self {
            Self::Off => None,
            Self::Standard => Some(NoiseSuppressionModel::Standard),
            Self::Enhanced => Some(NoiseSuppressionModel::Enhanced),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AudioSettings {
    pub input: DeviceChoice,
    pub output: DeviceChoice,
    #[serde(default)]
    pub noise_suppression: bool,
    #[serde(default)]
    pub noise_suppression_model: NoiseSuppressionModel,
    #[serde(default)]
    pub push_to_talk: bool,
    #[serde(default = "default_push_to_talk_shortcut", alias = "push_to_talk_key")]
    pub push_to_talk_shortcut: Shortcut,
    #[serde(default = "default_toggle_mute_shortcut")]
    pub toggle_mute_shortcut: Shortcut,
    #[serde(default = "default_toggle_deafen_shortcut")]
    pub toggle_deafen_shortcut: Shortcut,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            input: DeviceChoice::default(),
            output: DeviceChoice::default(),
            noise_suppression: false,
            noise_suppression_model: NoiseSuppressionModel::default(),
            push_to_talk: false,
            push_to_talk_shortcut: default_push_to_talk_shortcut(),
            toggle_mute_shortcut: default_toggle_mute_shortcut(),
            toggle_deafen_shortcut: default_toggle_deafen_shortcut(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct DeviceLists {
    pub inputs: Vec<String>,
    pub outputs: Vec<String>,
    pub default_input: Option<String>,
    pub default_output: Option<String>,
}

pub(crate) fn list_devices() -> DeviceLists {
    let host = cpal::default_host();
    fn names(devices: impl Iterator<Item = cpal::Device>) -> Vec<String> {
        devices.filter_map(|device| device.name().ok()).collect()
    }
    DeviceLists {
        inputs: host.input_devices().map(names).unwrap_or_default(),
        outputs: host.output_devices().map(names).unwrap_or_default(),
        default_input: host
            .default_input_device()
            .and_then(|device| device.name().ok()),
        default_output: host
            .default_output_device()
            .and_then(|device| device.name().ok()),
    }
}

pub(crate) struct Packet {
    pub(crate) encoded: Vec<u8>,
    pub(crate) captured_at: Instant,
}

pub(crate) struct Session {
    shared: Arc<Shared>,
    owner: Option<JoinHandle<()>>,
}

struct Shared {
    stopped: Arc<AtomicBool>,
    deafened: AtomicBool,
    capture: Mutex<CaptureSetting>,
    inbox: Mutex<Inbox>,
    gains: GainTable,
    gain_origin: String,
    source_stats: Arc<Mutex<HashMap<u32, SourceStats>>>,
    input_overflows: AtomicU64,
    output_overflows: AtomicU64,
    output_underruns: AtomicU64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CaptureSetting {
    muted: bool,
    revision: u64,
}

impl Session {
    pub(crate) fn start(
        outgoing: Sender<Packet>,
        errors: UnboundedSender<String>,
        speaking: watch::Sender<bool>,
        devices: AudioSettings,
        noise_suppression: Arc<AtomicU8>,
        gains: GainTable,
        gain_origin: String,
    ) -> Result<Self, String> {
        let setting = CaptureSetting {
            muted: true,
            revision: 0,
        };
        let shared = Arc::new(Shared {
            stopped: Arc::new(AtomicBool::new(false)),
            deafened: AtomicBool::new(false),
            capture: Mutex::new(setting),
            inbox: Mutex::new(Inbox::default()),
            gains,
            gain_origin,
            source_stats: Arc::new(Mutex::new(HashMap::new())),
            input_overflows: AtomicU64::new(0),
            output_overflows: AtomicU64::new(0),
            output_underruns: AtomicU64::new(0),
        });
        let output_label = match &devices.output {
            DeviceChoice::SystemDefault => "default audio output".to_owned(),
            DeviceChoice::Named(name) => format!("playback device \"{name}\""),
        };
        let (ready_tx, ready_rx) = ready_channel::sync_channel(1);
        let owned = shared.clone();
        // CPAL streams are opened, played and dropped only on this thread.
        let worker = thread::Builder::new()
            .name("voice-audio".into())
            .spawn(move || {
                let host = cpal::default_host();
                let output = match Output::open(&host, owned.stopped.clone(), &devices.output) {
                    Ok(output) => output,
                    Err(error) => {
                        let _ = ready_tx.send(Err(error));
                        return;
                    }
                };
                if ready_tx.send(Ok(())).is_err() {
                    return;
                }
                let result = run(
                    &host,
                    output,
                    &owned,
                    setting,
                    &outgoing,
                    &speaking,
                    &devices.input,
                    &noise_suppression,
                );
                owned.stopped.store(true, Ordering::Release);
                if let Err(error) = result {
                    let _ = errors.send(error);
                }
            })
            .map_err(|error| format!("Could not start the audio worker: {error}"))?;
        let session = Self {
            shared,
            owner: Some(worker),
        };
        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(session),
            result => {
                session.finish();
                Err(match result {
                    Ok(Err(message)) => message,
                    Err(ready_channel::RecvTimeoutError::Timeout) => {
                        format!("Opening the {output_label} timed out")
                    }
                    _ => "The audio worker stopped unexpectedly".to_owned(),
                })
            }
        }
    }

    pub(crate) fn set_deafened(&self, deafened: bool) {
        self.shared.deafened.store(deafened, Ordering::Release);
        if let Some(owner) = &self.owner {
            owner.thread().unpark();
        }
    }

    pub(crate) fn set_muted(&self, muted: bool) {
        {
            // Fence outgoing packets before returning; opening/closing the
            // device is asynchronous and never done under this lock.
            let mut setting = self.shared.capture.lock().unwrap();
            if setting.muted == muted {
                return;
            }
            setting.muted = muted;
            setting.revision = setting.revision.wrapping_add(1);
        }
        if let Some(owner) = &self.owner {
            owner.thread().unpark();
        }
    }

    pub(crate) async fn shutdown(self) {
        self.stop();
        let _ = tokio::task::spawn_blocking(move || self.finish()).await;
    }

    fn finish(mut self) {
        self.stop();
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }

    pub(crate) fn stop(&self) {
        self.shared.stopped.store(true, Ordering::Release);
        if let Some(owner) = &self.owner {
            owner.thread().unpark();
        }
    }

    pub(crate) fn playback(&self) -> Playback {
        Playback {
            shared: Arc::downgrade(&self.shared),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Silence the output callback immediately without waiting for any OS
        // audio calls. The owner wakes to drop and release both streams.
        self.stop();
    }
}

#[derive(Clone)]
pub(crate) struct Playback {
    shared: Weak<Shared>,
}

impl Playback {
    pub(crate) fn push(&self, stream: u32, member_id: &str, sequence: u16, opus: Vec<u8>) {
        if let Some(shared) = self.shared.upgrade()
            && !shared.stopped.load(Ordering::Acquire)
        {
            shared
                .inbox
                .lock()
                .unwrap()
                .push(stream, member_id, sequence, opus);
        }
    }

    pub(crate) fn remove(&self, stream: u32) {
        if let Some(shared) = self.shared.upgrade() {
            shared.inbox.lock().unwrap().remove(stream);
        }
    }

    pub(crate) fn stats(&self) -> Option<AudioStats> {
        let shared = self.shared.upgrade()?;
        Some(AudioStats {
            sources: shared.source_stats.lock().unwrap().clone(),
            input_overflows: shared.input_overflows.load(Ordering::Relaxed),
            output_overflows: shared.output_overflows.load(Ordering::Relaxed),
            output_underruns: shared.output_underruns.load(Ordering::Relaxed),
        })
    }
}

fn run(
    host: &cpal::Host,
    mut output: Output,
    shared: &Shared,
    mut setting: CaptureSetting,
    outgoing: &Sender<Packet>,
    speaking: &watch::Sender<bool>,
    input_choice: &DeviceChoice,
    noise_suppression: &AtomicU8,
) -> Result<(), String> {
    let mut capture = None;
    let mut mixer = Mixer::with_limiter_and_stats(shared.source_stats.clone());
    let mut resampler = Resampler::new(OPUS_RATE, output.rate);
    let mut mixed = [0.0; FRAME_SAMPLES];
    while !shared.stopped.load(Ordering::Acquire) && !outgoing.is_closed() {
        if let Some(error) = output.error() {
            return Err(error);
        }
        let current = *shared.capture.lock().unwrap();
        if current != setting {
            capture = None;
            setting = current;
            if !setting.muted {
                let opened = Capture::open(host, speaking.clone(), input_choice);
                if shared.stopped.load(Ordering::Acquire)
                    || *shared.capture.lock().unwrap() != setting
                {
                    continue;
                }
                let opened = opened?;
                opened.input.start()?;
                if shared.stopped.load(Ordering::Acquire)
                    || *shared.capture.lock().unwrap() != setting
                {
                    continue;
                }
                capture = Some(opened);
            }
        }
        if let Some(capture) = &mut capture {
            capture.send(
                shared,
                setting,
                outgoing,
                SuppressionMode::from_u8(noise_suppression.load(Ordering::Relaxed)),
            )?;
            shared
                .input_overflows
                .store(capture.input.samples.overflow_total(), Ordering::Relaxed);
        }
        mixer.receive(&mut shared.inbox.lock().unwrap());
        if output_is_deafened(shared) {
            mixer.reset_limiter();
            while output.needs_samples() {
                output.samples.write(|batch| {
                    for _ in 0..FRAME_SAMPLES {
                        resampler.push(0.0, |sample| {
                            batch.push(sample);
                        });
                    }
                });
            }
        } else {
            while output.needs_samples()
                && mixer.mix(&mut mixed, &shared.gains, &shared.gain_origin)?
            {
                output.samples.write(|batch| {
                    for sample in mixed.iter().copied() {
                        resampler.push(sample, |sample| {
                            batch.push(sample);
                        });
                    }
                });
            }
        }
        shared
            .output_overflows
            .store(output.samples.overflow_total(), Ordering::Relaxed);
        shared
            .output_underruns
            .store(output.underruns(), Ordering::Relaxed);
        thread::park_timeout(OWNER_INTERVAL);
    }
    Ok(())
}

const SPEAKING_THRESHOLD: f32 = 0.02;
const SPEAKING_HANGOVER_FRAMES: u32 = 15;

#[derive(Default)]
struct SpeakingDetector {
    active: bool,
    silence: u32,
}

impl SpeakingDetector {
    fn update(&mut self, rms: f32) -> bool {
        if rms > SPEAKING_THRESHOLD {
            self.active = true;
            self.silence = 0;
        } else if self.active {
            self.silence += 1;
            if self.silence > SPEAKING_HANGOVER_FRAMES {
                self.active = false;
            }
        }
        self.active
    }
}

fn output_is_deafened(shared: &Shared) -> bool {
    shared.deafened.load(Ordering::Acquire)
}

fn frame_rms(frame: &[f32]) -> f32 {
    (frame.iter().map(|sample| sample * sample).sum::<f32>() / frame.len() as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashMap,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
    };

    use super::{
        CaptureSetting, Playback, SPEAKING_HANGOVER_FRAMES, Shared, SourceStats, SpeakingDetector,
        frame_rms, output_is_deafened,
    };
    use crate::audio::playback::Inbox;

    #[test]
    fn detector_activates_on_level_and_clears_after_hangover() {
        let mut detector = SpeakingDetector::default();
        assert!(!detector.update(0.0));
        assert!(detector.update(0.5));
        for _ in 0..SPEAKING_HANGOVER_FRAMES {
            assert!(detector.update(0.0));
        }
        assert!(!detector.update(0.0));
        assert!(detector.update(0.5));
    }

    #[test]
    fn gain_values_clamp_and_bad_values_default() {
        use super::{MAX_GAIN, clamp_gain};
        assert_eq!(clamp_gain(-0.5), 0.0);
        assert_eq!(clamp_gain(0.0), 0.0);
        assert_eq!(clamp_gain(1.0), 1.0);
        assert_eq!(clamp_gain(2.0), MAX_GAIN);
        assert_eq!(clamp_gain(5.0), MAX_GAIN);
        assert_eq!(clamp_gain(f32::NAN), 1.0);
        assert_eq!(clamp_gain(f32::INFINITY), 1.0);
    }

    #[test]
    fn rms_of_silence_and_constant_signal() {
        assert_eq!(frame_rms(&[0.0; 960]), 0.0);
        assert!((frame_rms(&[0.5; 960]) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn voice_encoder_uses_loss_resilient_profile() {
        use opus::{Application, Bitrate, Signal};

        let mut encoder = super::voice_encoder().expect("voice encoder");
        assert_eq!(encoder.get_application().unwrap(), Application::Voip);
        assert_eq!(
            encoder.get_bitrate().unwrap(),
            Bitrate::Bits(super::VOICE_BITRATE)
        );
        assert_eq!(encoder.get_complexity().unwrap(), super::VOICE_COMPLEXITY);
        assert!(encoder.get_vbr().unwrap());
        assert_eq!(encoder.get_signal().unwrap(), Signal::Voice);
        assert!(encoder.get_inband_fec().unwrap());
        assert_eq!(
            encoder.get_packet_loss_perc().unwrap(),
            super::VOICE_LOSS_PERC
        );
    }

    #[test]
    fn playback_stats_snapshot_reads_shared_counters() {
        let source_stats = Arc::new(Mutex::new(HashMap::from([(
            9,
            SourceStats {
                packets_received: 2,
                sequence_gaps: 1,
                ..Default::default()
            },
        )])));
        let shared = Arc::new(Shared {
            stopped: Arc::new(AtomicBool::new(false)),
            deafened: AtomicBool::new(false),
            capture: Mutex::new(CaptureSetting {
                muted: true,
                revision: 0,
            }),
            inbox: Mutex::new(Inbox::default()),
            gains: Arc::new(Mutex::new(HashMap::new())),
            gain_origin: String::new(),
            source_stats,
            input_overflows: AtomicU64::new(3),
            output_overflows: AtomicU64::new(4),
            output_underruns: AtomicU64::new(5),
        });
        let playback = Playback {
            shared: Arc::downgrade(&shared),
        };
        let stats = playback.stats().expect("stats snapshot");
        assert_eq!(stats.sources[&9].packets_received, 2);
        assert_eq!(stats.sources[&9].sequence_gaps, 1);
        assert_eq!(stats.input_overflows, 3);
        assert_eq!(stats.output_overflows, 4);
        assert_eq!(stats.output_underruns, 5);
    }

    #[test]
    fn deafen_flag_gates_output_silencing() {
        let shared = Shared {
            stopped: Arc::new(AtomicBool::new(false)),
            deafened: AtomicBool::new(false),
            capture: Mutex::new(CaptureSetting {
                muted: true,
                revision: 0,
            }),
            inbox: Mutex::new(Inbox::default()),
            gains: Arc::new(Mutex::new(HashMap::new())),
            gain_origin: String::new(),
            source_stats: Arc::new(Mutex::new(HashMap::new())),
            input_overflows: AtomicU64::new(0),
            output_overflows: AtomicU64::new(0),
            output_underruns: AtomicU64::new(0),
        };
        assert!(!output_is_deafened(&shared));
        shared.deafened.store(true, Ordering::Release);
        assert!(output_is_deafened(&shared));
        shared.deafened.store(false, Ordering::Release);
        assert!(!output_is_deafened(&shared));
    }
}

fn voice_encoder() -> Result<Encoder, String> {
    let mut encoder = Encoder::new(OPUS_RATE, Channels::Mono, Application::Voip)
        .map_err(|error| format!("Could not start the Opus encoder: {error}"))?;
    let configure = |result: opus::Result<()>| {
        result.map_err(|error| format!("Could not configure the Opus encoder: {error}"))
    };
    configure(encoder.set_bitrate(Bitrate::Bits(VOICE_BITRATE)))?;
    configure(encoder.set_complexity(VOICE_COMPLEXITY))?;
    configure(encoder.set_vbr(true))?;
    configure(encoder.set_signal(Signal::Voice))?;
    configure(encoder.set_inband_fec(true))?;
    configure(encoder.set_packet_loss_perc(VOICE_LOSS_PERC))?;
    Ok(encoder)
}

struct Capture {
    input: Input,
    resampler: Resampler,
    encoder: Encoder,
    suppression: LiveSuppression,
    frame: [f32; FRAME_SAMPLES],
    filled: usize,
    detector: SpeakingDetector,
    speaking: watch::Sender<bool>,
}

impl Capture {
    fn open(
        host: &cpal::Host,
        speaking: watch::Sender<bool>,
        input_choice: &DeviceChoice,
    ) -> Result<Self, String> {
        let input = Input::open(host, input_choice)?;
        let resampler = Resampler::new(input.rate, OPUS_RATE);
        let encoder = voice_encoder()?;
        let capture = Self {
            input,
            resampler,
            encoder,
            suppression: LiveSuppression::default(),
            frame: [0.0; FRAME_SAMPLES],
            filled: 0,
            detector: SpeakingDetector::default(),
            speaking,
        };
        capture.speaking.send_replace(false);
        Ok(capture)
    }

    fn send(
        &mut self,
        shared: &Shared,
        setting: CaptureSetting,
        outgoing: &Sender<Packet>,
        suppress: SuppressionMode,
    ) -> Result<(), String> {
        if let Some(error) = self.input.error() {
            return Err(error);
        }
        if self.input.samples.take_overflow() {
            self.input.samples.read(|reader| reader.discard());
            self.resampler.reset();
            self.filled = 0;
            self.suppression = LiveSuppression::default();
            return Ok(());
        }
        let mut result = Ok(());
        self.input.samples.read(|batch| {
            while result.is_ok() {
                let Some(sample) = batch.pop() else { break };
                self.resampler.push(sample, |sample| {
                    self.frame[self.filled] = sample;
                    self.filled += 1;
                    if self.filled != FRAME_SAMPLES {
                        return;
                    }
                    self.filled = 0;
                    for chunk in self.frame.as_chunks_mut::<{ denoise::PERIOD }>().0 {
                        self.suppression.process(chunk, suppress);
                    }
                    let active = self.detector.update(frame_rms(&self.frame));
                    if *self.speaking.borrow() != active {
                        self.speaking.send_replace(active);
                    }
                    // Never stall capture or build up old Opus frames if the
                    // transport can't accept this frame.
                    if let Ok(permit) = outgoing.try_reserve() {
                        let mut packet = [0; 1276];
                        match self.encoder.encode_float(&self.frame, &mut packet) {
                            Ok(size) => {
                                let current = shared.capture.lock().unwrap();
                                if *current == setting && !shared.stopped.load(Ordering::Acquire) {
                                    permit.send(Packet {
                                        encoded: packet[..size].to_vec(),
                                        captured_at: Instant::now(),
                                    });
                                }
                            }
                            Err(error) => {
                                result = Err(format!("Could not encode microphone audio: {error}"))
                            }
                        }
                    }
                });
            }
        });
        result
    }
}
