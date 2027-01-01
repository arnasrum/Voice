mod aec;
mod denoise;
mod device;
mod limiter;
mod local;
pub(crate) mod opus_ext;
pub(crate) mod pcm;
mod playback;
mod processing;
mod stats;

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc as ready_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait};
use opus::{Application, Bitrate, Channels, Signal};
use opus_ext::Encoder;
use serde::{Deserialize, Serialize};
use tokio::sync::{
    mpsc::{Sender, UnboundedSender},
    watch,
};

use aec::EchoCanceller;
use denoise::LiveSuppression;
use device::{Input, Output, OutputFeeder};
pub(crate) use local::{LocalPlayback, MicTest, SampleState, play_tone};
use pcm::Resampler;
use playback::{Inbox, Mixer};
use processing::{HighPassFilter, SpeechAgc};
pub(crate) use stats::AudioStats;
use stats::SourceStats;

const OPUS_RATE: u32 = 48_000;
const FRAME_SAMPLES: usize = OPUS_RATE as usize / 50;
const STEREO_SAMPLES: usize = FRAME_SAMPLES * 2;
const ECHO_CHUNK_SAMPLES: usize = FRAME_SAMPLES;
const REFERENCE_QUEUE_CHUNKS: usize = 16;
const OWNER_INTERVAL: Duration = Duration::from_millis(4);
const PLAYBACK_INTERVAL: Duration = Duration::from_millis(2);
const ECHO_REFERENCES: usize = 16;
const START_TIMEOUT: Duration = Duration::from_secs(3);
const VOICE_BITRATE: i32 = 32_000;
const VOICE_COMPLEXITY: i32 = 6;
const VOICE_LOSS_PERC: i32 = 10;
const ADAPT_INTERVAL_FRAMES: u32 = 5;
const ENTER_PROTECTED: u8 = 40;
const ENTER_EMERGENCY: u8 = 90;
const EXIT_PROTECTED: u8 = 16;
const EXIT_EMERGENCY: u8 = 55;
const ADAPT_RISE_FRAMES: u8 = 3;
const ADAPT_FALL_FRAMES: u8 = 5;
const AGC_SPEECH_THRESHOLD: f32 = 0.01;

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

fn default_agc_enabled() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AudioSettings {
    pub input: DeviceChoice,
    pub output: DeviceChoice,
    #[serde(default)]
    pub noise_suppression: bool,
    #[serde(default)]
    pub noise_suppression_model: NoiseSuppressionModel,
    #[serde(default = "default_agc_enabled")]
    pub agc: bool,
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
            agc: true,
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
    pub(crate) encoded_at: Instant,
    pub(crate) revision: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CaptureMode {
    #[default]
    Off,
    Armed,
    Sending,
}

pub(crate) struct Session {
    shared: Arc<Shared>,
    owner: Option<JoinHandle<()>>,
}

#[derive(Clone, Default)]
pub(crate) struct ReferenceTap {
    chunks: Arc<Mutex<VecDeque<[f32; STEREO_SAMPLES]>>>,
}

impl ReferenceTap {
    pub(crate) fn push(&self, frame: &[f32; STEREO_SAMPLES]) {
        let mut chunks = self.chunks.lock().unwrap();
        if chunks.len() >= REFERENCE_QUEUE_CHUNKS {
            chunks.pop_front();
        }
        chunks.push_back(*frame);
    }

    pub(crate) fn pop(&self) -> Option<[f32; STEREO_SAMPLES]> {
        self.chunks.lock().unwrap().pop_front()
    }

    pub(crate) fn clear(&self) {
        self.chunks.lock().unwrap().clear();
    }
}

pub(crate) struct LoopbackEcho {
    left: EchoCanceller,
    right: EchoCanceller,
    left_buf: [f32; ECHO_CHUNK_SAMPLES],
    right_buf: [f32; ECHO_CHUNK_SAMPLES],
    filled: usize,
    reference: ReferenceTap,
}

impl LoopbackEcho {
    pub(crate) fn new(reference: ReferenceTap) -> Self {
        Self {
            left: EchoCanceller::new(),
            right: EchoCanceller::new(),
            left_buf: [0.0; ECHO_CHUNK_SAMPLES],
            right_buf: [0.0; ECHO_CHUNK_SAMPLES],
            filled: 0,
            reference,
        }
    }

    pub(crate) fn reset(&mut self) {
        self.left.suspend();
        self.right.suspend();
        self.left_buf.fill(0.0);
        self.right_buf.fill(0.0);
        self.filled = 0;
        self.reference.clear();
    }

    pub(crate) fn push(&mut self, frame: &[f32; STEREO_SAMPLES], emit: impl FnMut(f32, f32)) {
        self.push_inner(frame, emit, None);
    }

    #[cfg(test)]
    pub(crate) fn push_at(
        &mut self,
        frame: &[f32; STEREO_SAMPLES],
        emit: impl FnMut(f32, f32),
        now: Option<Instant>,
    ) {
        self.push_inner(frame, emit, now);
    }

    fn push_inner(
        &mut self,
        frame: &[f32; STEREO_SAMPLES],
        mut emit: impl FnMut(f32, f32),
        now: Option<Instant>,
    ) {
        for pair in frame.chunks_exact(2) {
            self.left_buf[self.filled] = pair[0];
            self.right_buf[self.filled] = pair[1];
            self.filled += 1;
            if self.filled == ECHO_CHUNK_SAMPLES {
                self.flush(&mut emit, now);
            }
        }
    }

    fn flush(&mut self, emit: &mut impl FnMut(f32, f32), now: Option<Instant>) {
        if let Some(reference) = self.reference.pop() {
            let mut left = [0.0_f32; ECHO_CHUNK_SAMPLES];
            let mut right = [0.0_f32; ECHO_CHUNK_SAMPLES];
            for (index, pair) in reference.chunks_exact(2).enumerate() {
                left[index] = pair[0];
                right[index] = pair[1];
            }
            if let Some(now) = now {
                self.left.push_reference_at(&left, now);
                self.right.push_reference_at(&right, now);
                self.left.process_at(&mut self.left_buf, now);
                self.right.process_at(&mut self.right_buf, now);
            } else {
                self.left.push_reference(&left);
                self.right.push_reference(&right);
                self.left.process(&mut self.left_buf);
                self.right.process(&mut self.right_buf);
            }
        }
        for index in 0..ECHO_CHUNK_SAMPLES {
            emit(self.left_buf[index], self.right_buf[index]);
        }
        self.left_buf.fill(0.0);
        self.right_buf.fill(0.0);
        self.filled = 0;
    }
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
    uplink_loss: AtomicU8,
    uplink_jitter: AtomicU32,
    uplink_rtt_ms: AtomicU32,
    uplink_reports: AtomicU64,
    playback_target_ms: AtomicU32,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct CaptureSetting {
    pub(crate) mode: CaptureMode,
    pub(crate) revision: u64,
}

impl Session {
    pub(crate) fn start(
        outgoing: Sender<Packet>,
        errors: UnboundedSender<String>,
        input_error: watch::Sender<Option<String>>,
        speaking: watch::Sender<bool>,
        devices: AudioSettings,
        noise_suppression: Arc<AtomicU8>,
        agc: Arc<AtomicBool>,
        gains: GainTable,
        gain_origin: String,
        reference_tap: ReferenceTap,
    ) -> Result<Self, String> {
        let setting = CaptureSetting::default();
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
            uplink_loss: AtomicU8::new(0),
            uplink_jitter: AtomicU32::new(0),
            uplink_rtt_ms: AtomicU32::new(u32::MAX),
            uplink_reports: AtomicU64::new(0),
            playback_target_ms: AtomicU32::new(40),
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
                let (output, feeder) =
                    match Output::open(&host, owned.stopped.clone(), &devices.output) {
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
                    feeder,
                    &owned,
                    setting,
                    &outgoing,
                    &input_error,
                    &speaking,
                    &devices.input,
                    &noise_suppression,
                    &agc,
                    reference_tap,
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

    pub(crate) fn set_uplink_quality(
        &self,
        loss_fraction: u8,
        jitter: u32,
        rtt_ms: Option<u32>,
        reports: u64,
    ) {
        self.shared
            .uplink_loss
            .store(loss_fraction, Ordering::Release);
        self.shared.uplink_jitter.store(jitter, Ordering::Release);
        self.shared
            .uplink_rtt_ms
            .store(rtt_ms.unwrap_or(u32::MAX), Ordering::Release);
        self.shared.uplink_reports.store(reports, Ordering::Release);
    }

    pub(crate) fn set_capture(&self, setting: CaptureSetting) {
        // Fence outgoing packets; opening/closing the device stays asynchronous.
        *self.shared.capture.lock().unwrap() = setting;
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
    pub(crate) fn push_with_channels(
        &self,
        stream: u32,
        member_id: &str,
        sequence: u16,
        opus: Vec<u8>,
        channels: usize,
    ) {
        if let Some(shared) = self.shared.upgrade()
            && !shared.stopped.load(Ordering::Acquire)
        {
            shared
                .inbox
                .lock()
                .unwrap()
                .push_with_channels(stream, member_id, sequence, opus, channels);
        }
    }

    pub(crate) fn remove(&self, stream: u32) {
        if let Some(shared) = self.shared.upgrade() {
            shared.inbox.lock().unwrap().remove(stream);
        }
    }

    pub(crate) fn target_delay(&self) -> Duration {
        let shared = self.shared.upgrade().expect("playback session is alive");
        Duration::from_millis(u64::from(shared.playback_target_ms.load(Ordering::Relaxed)))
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
    output: Output,
    feeder: OutputFeeder,
    shared: &Arc<Shared>,
    mut setting: CaptureSetting,
    outgoing: &Sender<Packet>,
    input_error: &watch::Sender<Option<String>>,
    speaking: &watch::Sender<bool>,
    input_choice: &DeviceChoice,
    noise_suppression: &AtomicU8,
    agc: &AtomicBool,
    reference_tap: ReferenceTap,
) -> Result<(), String> {
    let (reference_tx, reference_rx) = ready_channel::sync_channel(ECHO_REFERENCES);
    let reference_dropped = Arc::new(AtomicBool::new(false));
    let stop_playback = Arc::new(AtomicBool::new(false));
    let playback_error = Arc::new(Mutex::new(None));
    let playback = {
        let shared = Arc::clone(shared);
        let stop = Arc::clone(&stop_playback);
        let error = Arc::clone(&playback_error);
        let dropped = Arc::clone(&reference_dropped);
        thread::Builder::new()
            .name("voice-playback".into())
            .spawn(move || {
                if let Err(message) =
                    playback_loop(shared, feeder, reference_tx, &dropped, &stop, reference_tap)
                {
                    *error.lock().unwrap() = Some(message);
                }
            })
            .map_err(|error| format!("Could not start the playback worker: {error}"))?
    };
    let mut input = None;
    let mut capture = None;
    let mut echo = EchoCanceller::new();
    let result = (|| -> Result<(), String> {
        while !shared.stopped.load(Ordering::Acquire) && !outgoing.is_closed() {
            if let Some(error) = playback_error.lock().unwrap().take() {
                return Err(error);
            }
            if playback.is_finished() {
                return Err("The playback worker stopped unexpectedly.".to_owned());
            }
            if let Some(error) = output.error() {
                return Err(error);
            }
            let current = *shared.capture.lock().unwrap();
            let input_result = (|| -> Result<(), String> {
                if current != setting {
                    setting = current;
                    capture = None;
                    speaking.send_replace(false);
                    if setting.mode == CaptureMode::Off {
                        input = None;
                    } else {
                        if input.is_none() {
                            let opened = Input::open_gated(host, input_choice);
                            if shared.stopped.load(Ordering::Acquire)
                                || *shared.capture.lock().unwrap() != setting
                            {
                                return Ok(());
                            }
                            let opened = opened?;
                            let started = opened.start();
                            if shared.stopped.load(Ordering::Acquire)
                                || *shared.capture.lock().unwrap() != setting
                            {
                                return Ok(());
                            }
                            started?;
                            input = Some(opened);
                            input_error.send_if_modified(|error| error.take().is_some());
                        }
                        let input = input.as_ref().expect("microphone was opened");
                        if setting.mode == CaptureMode::Sending {
                            input.request_period(setting.revision);
                            capture = Some(Capture::new(input.rate, speaking.clone())?);
                        } else {
                            input.request_period(0);
                        }
                    }
                }
                if output_is_deafened(shared)
                    || reference_dropped.swap(false, Ordering::AcqRel)
                    || input.is_none()
                {
                    echo.suspend();
                    while reference_rx.try_recv().is_ok() {}
                } else {
                    while let Ok(reference) = reference_rx.try_recv() {
                        echo.push_reference(&reference);
                    }
                }
                if let Some(input) = &mut input {
                    if let Some(error) = input.error() {
                        return Err(error);
                    }
                    if let Some(capture) = &mut capture {
                        capture.send(
                            input,
                            shared,
                            setting,
                            outgoing,
                            SuppressionMode::from_u8(noise_suppression.load(Ordering::Relaxed)),
                            agc.load(Ordering::Relaxed),
                            &mut echo,
                        )?;
                        shared
                            .input_overflows
                            .store(input.samples.overflow_total(), Ordering::Relaxed);
                    }
                }
                Ok(())
            })();
            if let Err(error) = input_result {
                input = None;
                capture = None;
                speaking.send_replace(false);
                input_error.send_replace(Some(error));
                echo.suspend();
            }
            thread::park_timeout(OWNER_INTERVAL);
        }
        Ok(())
    })();
    stop_playback.store(true, Ordering::Release);
    playback.thread().unpark();
    let joined = playback.join();
    result?;
    if joined.is_err() {
        return Err("The playback worker stopped unexpectedly.".to_owned());
    }
    if let Some(error) = playback_error.lock().unwrap().take() {
        return Err(error);
    }
    Ok(())
}

fn playback_loop(
    shared: Arc<Shared>,
    mut feeder: OutputFeeder,
    reference: ready_channel::SyncSender<[f32; FRAME_SAMPLES]>,
    reference_dropped: &AtomicBool,
    stop: &AtomicBool,
    reference_tap: ReferenceTap,
) -> Result<(), String> {
    let mut mixer = Mixer::with_limiter_and_stats(shared.source_stats.clone());
    let mut resampler_left = Resampler::new(OPUS_RATE, feeder.rate);
    let mut resampler_right = Resampler::new(OPUS_RATE, feeder.rate);
    let mut left_out = Vec::with_capacity(FRAME_SAMPLES + 64);
    let mut right_out = Vec::with_capacity(FRAME_SAMPLES + 64);
    let mut mixed = [0.0; STEREO_SAMPLES];
    let silence = [0.0; STEREO_SAMPLES];
    let mut mono_reference = [0.0; FRAME_SAMPLES];
    while !stop.load(Ordering::Acquire) && !shared.stopped.load(Ordering::Acquire) {
        mixer.receive(&mut shared.inbox.lock().unwrap());
        if output_is_deafened(&shared) {
            mixer.reset_limiter();
            while feeder.needs_samples() {
                write_output(
                    &mut feeder,
                    &mut resampler_left,
                    &mut resampler_right,
                    &silence,
                    &mut left_out,
                    &mut right_out,
                );
                mono_reference.fill(0.0);
                send_reference(
                    &reference,
                    reference_dropped,
                    &reference_tap,
                    &silence,
                    &mono_reference,
                );
            }
        } else {
            while feeder.needs_samples() {
                if !mixer.mix_stereo(&mut mixed, &shared.gains, &shared.gain_origin)? {
                    // Keep the device fed with silence while no member is audible.
                    while feeder.needs_samples() {
                        write_output(
                            &mut feeder,
                            &mut resampler_left,
                            &mut resampler_right,
                            &mixed,
                            &mut left_out,
                            &mut right_out,
                        );
                        stereo_reference(&mixed, &mut mono_reference);
                        send_reference(
                            &reference,
                            reference_dropped,
                            &reference_tap,
                            &mixed,
                            &mono_reference,
                        );
                    }
                    break;
                }
                write_output(
                    &mut feeder,
                    &mut resampler_left,
                    &mut resampler_right,
                    &mixed,
                    &mut left_out,
                    &mut right_out,
                );
                stereo_reference(&mixed, &mut mono_reference);
                send_reference(
                    &reference,
                    reference_dropped,
                    &reference_tap,
                    &mixed,
                    &mono_reference,
                );
            }
        }
        shared
            .output_overflows
            .store(feeder.samples.overflow_total(), Ordering::Relaxed);
        shared
            .output_underruns
            .store(feeder.underruns(), Ordering::Relaxed);
        shared
            .playback_target_ms
            .store(mixer.max_target_delay_ms(), Ordering::Relaxed);
        thread::park_timeout(PLAYBACK_INTERVAL);
    }
    Ok(())
}

fn stereo_reference(stereo: &[f32; STEREO_SAMPLES], mono: &mut [f32; FRAME_SAMPLES]) {
    for (out, pair) in mono.iter_mut().zip(stereo.chunks_exact(2)) {
        *out = 0.5 * (pair[0] + pair[1]);
    }
}

fn send_reference(
    reference: &ready_channel::SyncSender<[f32; FRAME_SAMPLES]>,
    dropped: &AtomicBool,
    tap: &ReferenceTap,
    stereo: &[f32; STEREO_SAMPLES],
    mono: &[f32; FRAME_SAMPLES],
) {
    tap.push(stereo);
    if reference.try_send(*mono).is_err() {
        dropped.store(true, Ordering::Release);
    }
}

fn write_output(
    feeder: &mut OutputFeeder,
    resampler_left: &mut Resampler,
    resampler_right: &mut Resampler,
    frame: &[f32; STEREO_SAMPLES],
    left_out: &mut Vec<f32>,
    right_out: &mut Vec<f32>,
) {
    left_out.clear();
    right_out.clear();
    for pair in frame.chunks_exact(2) {
        resampler_left.push(pair[0], |sample| left_out.push(sample));
        resampler_right.push(pair[1], |sample| right_out.push(sample));
    }
    feeder.samples.write(|batch| {
        for (left, right) in left_out.iter().zip(right_out.iter()) {
            batch.push(*left);
            batch.push(*right);
        }
    });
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
            atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering},
        },
        thread,
        time::{Duration, Instant},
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
    fn loopback_echo_attenuates_playback_reference() {
        use super::{FRAME_SAMPLES, LoopbackEcho, ReferenceTap, STEREO_SAMPLES};

        let frames = 60_usize;
        let mut state = 0x1234_5678_u32;
        let reference: Vec<[f32; STEREO_SAMPLES]> = (0..frames)
            .map(|_| {
                let mut samples = [0.0_f32; STEREO_SAMPLES];
                for sample in &mut samples {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    *sample = ((state >> 8) as f32 / 16_777_216.0 - 0.5) * 0.8;
                }
                samples
            })
            .collect();
        let delay = 2_000_usize;
        let tap = ReferenceTap::default();
        let mut echo = LoopbackEcho::new(tap.clone());
        echo.reset();
        let mut output = Vec::with_capacity(frames * FRAME_SAMPLES);
        let mut input_energy = 0.0_f64;
        let mut output_energy = 0.0_f64;
        let mut now = Instant::now();
        for frame in 0..frames {
            tap.push(&reference[frame]);
            let mut capture = [0.0_f32; STEREO_SAMPLES];
            for index in 0..FRAME_SAMPLES {
                let absolute = frame * FRAME_SAMPLES + index;
                if absolute >= delay {
                    let delayed = absolute - delay;
                    let frame_ref = &reference[delayed / FRAME_SAMPLES];
                    let base = (delayed % FRAME_SAMPLES) * 2;
                    capture[index * 2] = frame_ref[base] * 0.4;
                    capture[index * 2 + 1] = frame_ref[base + 1] * 0.4;
                }
            }
            echo.push_at(
                &capture,
                |left, right| output.push([left, right]),
                Some(now),
            );
            now += Duration::from_millis(20);
            if frame >= 30 {
                input_energy += capture
                    .iter()
                    .map(|sample| f64::from(*sample).powi(2))
                    .sum::<f64>();
            }
        }
        for pair in output.iter().skip(30 * FRAME_SAMPLES) {
            output_energy += f64::from(pair[0]).powi(2) + f64::from(pair[1]).powi(2);
        }
        assert!(
            output_energy < input_energy * 0.25,
            "loopback echo was not attenuated: input={input_energy}, output={output_energy}"
        );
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
    fn encoder_adaptation_rises_and_recovers_with_hysteresis() {
        use super::{
            DEFAULT_ENCODER_PROFILE, EMERGENCY_ENCODER_PROFILE, EncoderAdaptation,
            PROTECTED_ENCODER_PROFILE,
        };

        let mut adaptation = EncoderAdaptation::default();
        assert_eq!(adaptation.profile(), DEFAULT_ENCODER_PROFILE);
        for _ in 0..5 {
            adaptation.observe(0, 0);
        }
        assert_eq!(adaptation.profile(), DEFAULT_ENCODER_PROFILE);

        // A single loss spike smooths away without changing the profile.
        assert_eq!(adaptation.observe(180, 0), DEFAULT_ENCODER_PROFILE);
        assert_eq!(adaptation.observe(0, 0), DEFAULT_ENCODER_PROFILE);
        assert_eq!(adaptation.observe(0, 0), DEFAULT_ENCODER_PROFILE);

        let mut reached_protected = false;
        for _ in 0..20 {
            if adaptation.observe(60, 0) == PROTECTED_ENCODER_PROFILE {
                reached_protected = true;
                break;
            }
        }
        assert!(reached_protected);
        assert_eq!(adaptation.profile(), PROTECTED_ENCODER_PROFILE);
        assert!(PROTECTED_ENCODER_PROFILE.bitrate < DEFAULT_ENCODER_PROFILE.bitrate);
        assert!(PROTECTED_ENCODER_PROFILE.loss_perc > DEFAULT_ENCODER_PROFILE.loss_perc);
        assert!(!PROTECTED_ENCODER_PROFILE.inband_fec);
        assert!(PROTECTED_ENCODER_PROFILE.dred_frames > 0);

        let mut reached_emergency = false;
        for _ in 0..20 {
            if adaptation.observe(190, 0) == EMERGENCY_ENCODER_PROFILE {
                reached_emergency = true;
                break;
            }
        }
        assert!(reached_emergency);
        assert!(EMERGENCY_ENCODER_PROFILE.bitrate < PROTECTED_ENCODER_PROFILE.bitrate);
        assert!(EMERGENCY_ENCODER_PROFILE.loss_perc > PROTECTED_ENCODER_PROFILE.loss_perc);
        assert!(EMERGENCY_ENCODER_PROFILE.bitrate >= 16_000);
        assert!(EMERGENCY_ENCODER_PROFILE.loss_perc <= 40);
        assert!(!EMERGENCY_ENCODER_PROFILE.inband_fec);
        assert!(EMERGENCY_ENCODER_PROFILE.dred_frames > 0);

        // Recovery steps down only after sustained clean reports.
        let mut protected_again = false;
        for _ in 0..20 {
            if adaptation.observe(0, 0) == PROTECTED_ENCODER_PROFILE {
                protected_again = true;
                break;
            }
        }
        assert!(protected_again);
        assert_eq!(adaptation.observe(0, 0), PROTECTED_ENCODER_PROFILE);
        let mut normal_again = false;
        for _ in 0..20 {
            if adaptation.observe(0, 0) == DEFAULT_ENCODER_PROFILE {
                normal_again = true;
                break;
            }
        }
        assert!(normal_again);
        assert_eq!(adaptation.profile(), DEFAULT_ENCODER_PROFILE);

        // An exact threshold reaches the next level (rounding must not stall).
        let mut threshold = EncoderAdaptation::default();
        for _ in 0..20 {
            threshold.observe(40, 0);
        }
        assert_eq!(threshold.profile(), PROTECTED_ENCODER_PROFILE);
    }

    #[test]
    fn high_jitter_contributes_to_encoder_protection() {
        use super::{
            DEFAULT_ENCODER_PROFILE, EMERGENCY_ENCODER_PROFILE, EncoderAdaptation,
            PROTECTED_ENCODER_PROFILE,
        };

        let mut moderate = EncoderAdaptation::default();
        let mut protected = false;
        for _ in 0..20 {
            if moderate.observe(0, 2_400) == PROTECTED_ENCODER_PROFILE {
                protected = true;
                break;
            }
        }
        assert!(protected);
        assert_ne!(moderate.profile(), DEFAULT_ENCODER_PROFILE);

        let mut severe = EncoderAdaptation::default();
        let mut emergency = false;
        for _ in 0..20 {
            if severe.observe(0, 9_600) == EMERGENCY_ENCODER_PROFILE {
                emergency = true;
                break;
            }
        }
        assert!(emergency);
    }

    #[test]
    fn session_publishes_uplink_quality_for_capture_adaptation() {
        use super::Session;

        let shared = Arc::new(Shared {
            stopped: Arc::new(AtomicBool::new(false)),
            deafened: AtomicBool::new(false),
            capture: Mutex::new(CaptureSetting::default()),
            inbox: Mutex::new(Inbox::default()),
            gains: Arc::new(Mutex::new(HashMap::new())),
            gain_origin: String::new(),
            source_stats: Arc::new(Mutex::new(HashMap::new())),
            input_overflows: AtomicU64::new(0),
            output_overflows: AtomicU64::new(0),
            output_underruns: AtomicU64::new(0),
            uplink_loss: AtomicU8::new(0),
            uplink_jitter: AtomicU32::new(0),
            uplink_rtt_ms: AtomicU32::new(u32::MAX),
            uplink_reports: AtomicU64::new(0),
            playback_target_ms: AtomicU32::new(40),
        });
        let session = Session {
            shared: Arc::clone(&shared),
            owner: None,
        };
        session.set_uplink_quality(64, 3_200, Some(450), 7);
        assert_eq!(shared.uplink_loss.load(Ordering::Acquire), 64);
        assert_eq!(shared.uplink_jitter.load(Ordering::Acquire), 3_200);
        assert_eq!(shared.uplink_rtt_ms.load(Ordering::Acquire), 450);
        assert_eq!(shared.uplink_reports.load(Ordering::Acquire), 7);
    }

    #[test]
    fn high_rtt_with_loss_contributes_to_encoder_protection() {
        use super::{EncoderAdaptation, PROTECTED_ENCODER_PROFILE};
        let mut adaptation = EncoderAdaptation::default();
        let mut protected = false;
        for _ in 0..20 {
            if adaptation.observe_rtt(20, 0, Some(600)) == PROTECTED_ENCODER_PROFILE {
                protected = true;
                break;
            }
        }
        assert!(protected, "high RTT with loss should raise protection");
        // High RTT alone on a lossless path stays in the normal profile.
        let mut clean = EncoderAdaptation::default();
        for _ in 0..20 {
            assert_ne!(
                clean.observe_rtt(0, 0, Some(350)),
                PROTECTED_ENCODER_PROFILE
            );
        }
    }

    #[test]
    fn encoder_profiles_apply_bounded_settings() {
        use super::{
            DEFAULT_ENCODER_PROFILE, EMERGENCY_ENCODER_PROFILE, PROTECTED_ENCODER_PROFILE,
            configure_encoder,
        };
        use opus::{Application, Bitrate, Signal};

        for profile in [
            DEFAULT_ENCODER_PROFILE,
            PROTECTED_ENCODER_PROFILE,
            EMERGENCY_ENCODER_PROFILE,
        ] {
            let mut encoder =
                super::opus_ext::Encoder::new(48_000, opus::Channels::Mono, Application::Voip)
                    .expect("encoder");
            configure_encoder(&mut encoder, profile).expect("configure");
            assert_eq!(
                encoder.get_bitrate().unwrap(),
                Bitrate::Bits(profile.bitrate)
            );
            assert_eq!(encoder.get_complexity().unwrap(), profile.complexity);
            assert_eq!(encoder.get_signal().unwrap(), Signal::Voice);
            assert!(encoder.get_vbr().unwrap());
            assert_eq!(encoder.get_inband_fec().unwrap(), profile.inband_fec);
            assert_eq!(encoder.get_packet_loss_perc().unwrap(), profile.loss_perc);
            assert_eq!(encoder.get_dred_duration().unwrap(), profile.dred_frames);
        }
    }

    #[test]
    fn extended_decoder_enables_deep_plc_and_osce_bwe() {
        let mut decoder =
            super::opus_ext::Decoder::new(48_000, opus::Channels::Mono).expect("decoder");
        assert_eq!(decoder.get_complexity().unwrap(), 7);
        assert_eq!(decoder.get_osce_bwe().unwrap(), 1);
    }

    #[test]
    fn playback_feeder_runs_without_capture_processing() {
        use super::{PLAYBACK_INTERVAL, Shared, playback_loop, ready_channel};
        use crate::audio::device::test_feeder;

        let shared = Arc::new(Shared {
            stopped: Arc::new(AtomicBool::new(false)),
            deafened: AtomicBool::new(false),
            capture: Mutex::new(CaptureSetting::default()),
            inbox: Mutex::new(Inbox::default()),
            gains: Arc::new(Mutex::new(HashMap::new())),
            gain_origin: String::new(),
            source_stats: Arc::new(Mutex::new(HashMap::new())),
            input_overflows: AtomicU64::new(0),
            output_overflows: AtomicU64::new(0),
            output_underruns: AtomicU64::new(0),
            uplink_loss: AtomicU8::new(0),
            uplink_jitter: AtomicU32::new(0),
            uplink_rtt_ms: AtomicU32::new(u32::MAX),
            uplink_reports: AtomicU64::new(0),
            playback_target_ms: AtomicU32::new(40),
        });
        let (feeder, mut consumer) = test_feeder(super::OPUS_RATE, 24_000, 480);
        let (tx, _rx) = ready_channel::sync_channel(4);
        let dropped = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread_dropped = Arc::clone(&dropped);
        let thread_shared = Arc::clone(&shared);
        let handle = thread::spawn(move || {
            playback_loop(
                thread_shared,
                feeder,
                tx,
                &thread_dropped,
                &thread_stop,
                super::ReferenceTap::default(),
            )
        });
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut popped = 0;
        while Instant::now() < deadline && popped < 480 {
            consumer.read(|batch| {
                while popped < 480 && batch.pop().is_some() {
                    popped += 1;
                }
            });
            thread::sleep(PLAYBACK_INTERVAL);
        }
        stop.store(true, Ordering::Release);
        handle.thread().unpark();
        handle
            .join()
            .expect("playback thread")
            .expect("playback loop");
        assert_eq!(popped, 480);
    }

    #[test]
    fn deafening_silences_playback_output() {
        use super::{
            FRAME_SAMPLES, OPUS_RATE, Shared, playback_loop, ready_channel, voice_encoder,
        };
        use crate::audio::device::test_feeder;

        let shared = Arc::new(Shared {
            stopped: Arc::new(AtomicBool::new(false)),
            deafened: AtomicBool::new(false),
            capture: Mutex::new(CaptureSetting::default()),
            inbox: Mutex::new(Inbox::default()),
            gains: Arc::new(Mutex::new(HashMap::new())),
            gain_origin: String::new(),
            source_stats: Arc::new(Mutex::new(HashMap::new())),
            input_overflows: AtomicU64::new(0),
            output_overflows: AtomicU64::new(0),
            output_underruns: AtomicU64::new(0),
            uplink_loss: AtomicU8::new(0),
            uplink_jitter: AtomicU32::new(0),
            uplink_rtt_ms: AtomicU32::new(u32::MAX),
            uplink_reports: AtomicU64::new(0),
            playback_target_ms: AtomicU32::new(40),
        });
        let mut encoder = voice_encoder().expect("encoder");
        {
            let mut inbox = shared.inbox.lock().unwrap();
            for sequence in 1..=8u16 {
                let mut frame = [0.0_f32; FRAME_SAMPLES];
                for (index, sample) in frame.iter_mut().enumerate() {
                    let t =
                        (usize::from(sequence) * FRAME_SAMPLES + index) as f32 / OPUS_RATE as f32;
                    *sample = 0.5 * (std::f32::consts::TAU * 440.0 * t).sin();
                }
                let mut payload = [0u8; 1276];
                let len = encoder
                    .encode_float(&frame, &mut payload)
                    .expect("encode test packet");
                inbox.push(1, "ann", sequence, payload[..len].to_vec());
            }
        }
        let (feeder, mut consumer) = test_feeder(OPUS_RATE, 24_000, 480);
        let (tx, _rx) = ready_channel::sync_channel(16);
        let dropped = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);
        let thread_dropped = Arc::clone(&dropped);
        let thread_shared = Arc::clone(&shared);
        let handle = thread::spawn(move || {
            playback_loop(
                thread_shared,
                feeder,
                tx,
                &thread_dropped,
                &thread_stop,
                super::ReferenceTap::default(),
            )
        });

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut heard = false;
        while Instant::now() < deadline && !heard {
            consumer.read(|batch| {
                while let Some(sample) = batch.pop() {
                    if sample.abs() > 0.001 {
                        heard = true;
                    }
                }
            });
            thread::sleep(Duration::from_millis(5));
        }
        assert!(heard, "test source never became audible");

        shared.deafened.store(true, Ordering::Release);
        thread::sleep(Duration::from_millis(60));
        consumer.read(|batch| while batch.pop().is_some() {});
        thread::sleep(Duration::from_millis(40));
        let mut silent_samples = 0;
        consumer.read(|batch| {
            while let Some(sample) = batch.pop() {
                assert_eq!(sample, 0.0, "deafen replayed stale playback audio");
                silent_samples += 1;
            }
        });
        assert!(silent_samples > 0, "deafen did not keep feeding silence");

        stop.store(true, Ordering::Release);
        handle.thread().unpark();
        handle
            .join()
            .expect("playback thread")
            .expect("playback loop");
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
            capture: Mutex::new(CaptureSetting::default()),
            inbox: Mutex::new(Inbox::default()),
            gains: Arc::new(Mutex::new(HashMap::new())),
            gain_origin: String::new(),
            source_stats,
            input_overflows: AtomicU64::new(3),
            output_overflows: AtomicU64::new(4),
            output_underruns: AtomicU64::new(5),
            uplink_loss: AtomicU8::new(0),
            uplink_jitter: AtomicU32::new(0),
            uplink_rtt_ms: AtomicU32::new(u32::MAX),
            uplink_reports: AtomicU64::new(0),
            playback_target_ms: AtomicU32::new(40),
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
            capture: Mutex::new(CaptureSetting::default()),
            inbox: Mutex::new(Inbox::default()),
            gains: Arc::new(Mutex::new(HashMap::new())),
            gain_origin: String::new(),
            source_stats: Arc::new(Mutex::new(HashMap::new())),
            input_overflows: AtomicU64::new(0),
            output_overflows: AtomicU64::new(0),
            output_underruns: AtomicU64::new(0),
            uplink_loss: AtomicU8::new(0),
            uplink_jitter: AtomicU32::new(0),
            uplink_rtt_ms: AtomicU32::new(u32::MAX),
            uplink_reports: AtomicU64::new(0),
            playback_target_ms: AtomicU32::new(40),
        };
        assert!(!output_is_deafened(&shared));
        shared.deafened.store(true, Ordering::Release);
        assert!(output_is_deafened(&shared));
        shared.deafened.store(false, Ordering::Release);
        assert!(!output_is_deafened(&shared));
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct EncoderProfile {
    bitrate: i32,
    loss_perc: i32,
    complexity: i32,
    inband_fec: bool,
    dred_frames: i32,
}

const DEFAULT_ENCODER_PROFILE: EncoderProfile = EncoderProfile {
    bitrate: VOICE_BITRATE,
    loss_perc: VOICE_LOSS_PERC,
    complexity: VOICE_COMPLEXITY,
    inband_fec: true,
    dred_frames: 0,
};
const PROTECTED_ENCODER_PROFILE: EncoderProfile = EncoderProfile {
    bitrate: 24_000,
    loss_perc: 25,
    complexity: VOICE_COMPLEXITY,
    inband_fec: false,
    dred_frames: 10,
};
const EMERGENCY_ENCODER_PROFILE: EncoderProfile = EncoderProfile {
    bitrate: 22_000,
    loss_perc: 40,
    complexity: VOICE_COMPLEXITY,
    inband_fec: false,
    dred_frames: 5,
};

struct EncoderAdaptation {
    level: u8,
    average: u8,
    rise: u8,
    fall: u8,
}

impl Default for EncoderAdaptation {
    fn default() -> Self {
        Self {
            level: 0,
            average: 0,
            rise: 0,
            fall: 0,
        }
    }
}

impl EncoderAdaptation {
    fn profile(&self) -> EncoderProfile {
        match self.level {
            0 => DEFAULT_ENCODER_PROFILE,
            1 => PROTECTED_ENCODER_PROFILE,
            _ => EMERGENCY_ENCODER_PROFILE,
        }
    }

    #[cfg(test)]
    fn observe(&mut self, loss_fraction: u8, jitter: u32) -> EncoderProfile {
        self.observe_rtt(loss_fraction, jitter, None)
    }

    fn observe_rtt(
        &mut self,
        loss_fraction: u8,
        jitter: u32,
        rtt_ms: Option<u32>,
    ) -> EncoderProfile {
        // RTCP jitter is in RTP timestamp units (48 kHz); ~50 ms starts
        // protecting, ~200 ms is treated as severe congestion.
        let jitter_pressure = if jitter >= 9_600 {
            110
        } else if jitter >= 2_400 {
            48
        } else {
            0
        };
        // High RTT makes waiting for retransmission unrealistic and signals a
        // congested or long path; protect with FEC sooner without treating a
        // single high-latency report as a hard failure.
        let rtt_pressure = match rtt_ms {
            Some(ms) if ms >= 1_000 => 48,
            Some(ms) if ms >= 500 && loss_fraction > 0 => 48,
            Some(ms) if ms >= 300 && loss_fraction > 0 => 24,
            _ => 0,
        };
        let target = loss_fraction.max(jitter_pressure).max(rtt_pressure);
        self.average = ((u16::from(self.average) + u16::from(target) + 1) / 2).min(255) as u8;
        match self.level {
            0 => {
                if self.average >= ENTER_EMERGENCY {
                    self.rise = self.rise.saturating_add(1);
                    if self.rise >= ADAPT_RISE_FRAMES {
                        self.level = 2;
                        self.rise = 0;
                        self.fall = 0;
                    }
                } else if self.average >= ENTER_PROTECTED {
                    self.rise = self.rise.saturating_add(1);
                    if self.rise >= ADAPT_RISE_FRAMES {
                        self.level = 1;
                        self.rise = 0;
                        self.fall = 0;
                    }
                } else {
                    self.rise = 0;
                    self.fall = 0;
                }
            }
            1 => {
                if self.average >= ENTER_EMERGENCY {
                    self.rise = self.rise.saturating_add(1);
                    if self.rise >= ADAPT_RISE_FRAMES {
                        self.level = 2;
                        self.rise = 0;
                        self.fall = 0;
                    }
                } else if self.average <= EXIT_PROTECTED {
                    self.rise = 0;
                    self.fall = self.fall.saturating_add(1);
                    if self.fall >= ADAPT_FALL_FRAMES {
                        self.level = 0;
                        self.rise = 0;
                        self.fall = 0;
                    }
                } else {
                    self.rise = 0;
                    self.fall = 0;
                }
            }
            _ => {
                self.rise = 0;
                if self.average <= EXIT_EMERGENCY {
                    self.fall = self.fall.saturating_add(1);
                    if self.fall >= ADAPT_FALL_FRAMES {
                        self.level = 1;
                        self.rise = 0;
                        self.fall = 0;
                    }
                } else {
                    self.fall = 0;
                }
            }
        }
        self.profile()
    }
}

fn configure_encoder(encoder: &mut Encoder, profile: EncoderProfile) -> Result<(), String> {
    let configure = |result: opus_ext::Result<()>| {
        result.map_err(|error| format!("Could not configure the Opus encoder: {error}"))
    };
    configure(encoder.set_bitrate(Bitrate::Bits(profile.bitrate)))?;
    configure(encoder.set_complexity(profile.complexity))?;
    configure(encoder.set_vbr(true))?;
    configure(encoder.set_signal(Signal::Voice))?;
    configure(encoder.set_inband_fec(profile.inband_fec))?;
    configure(encoder.set_packet_loss_perc(profile.loss_perc))?;
    configure(encoder.set_dred_duration(profile.dred_frames))?;
    Ok(())
}

fn voice_encoder() -> Result<Encoder, String> {
    let mut encoder = Encoder::new(OPUS_RATE, Channels::Mono, Application::Voip)
        .map_err(|error| format!("Could not start the Opus encoder: {error}"))?;
    configure_encoder(&mut encoder, DEFAULT_ENCODER_PROFILE)?;
    Ok(encoder)
}

struct Capture {
    started: bool,
    resampler: Resampler,
    encoder: Encoder,
    suppression: LiveSuppression,
    high_pass: HighPassFilter,
    agc: SpeechAgc,
    frame: [f32; FRAME_SAMPLES],
    filled: usize,
    adaptation: EncoderAdaptation,
    profile: EncoderProfile,
    quality_frames: u32,
    last_quality_reports: u64,
    detector: SpeakingDetector,
    speaking: watch::Sender<bool>,
}

impl Capture {
    fn new(rate: u32, speaking: watch::Sender<bool>) -> Result<Self, String> {
        Ok(Self {
            started: false,
            resampler: Resampler::new(rate, OPUS_RATE),
            encoder: voice_encoder()?,
            suppression: LiveSuppression::default(),
            high_pass: HighPassFilter::new(OPUS_RATE),
            agc: SpeechAgc::new(OPUS_RATE),
            frame: [0.0; FRAME_SAMPLES],
            filled: 0,
            adaptation: EncoderAdaptation::default(),
            profile: DEFAULT_ENCODER_PROFILE,
            quality_frames: 0,
            last_quality_reports: 0,
            detector: SpeakingDetector::default(),
            speaking,
        })
    }

    fn send(
        &mut self,
        input: &mut Input,
        shared: &Shared,
        setting: CaptureSetting,
        outgoing: &Sender<Packet>,
        suppress: SuppressionMode,
        agc_enabled: bool,
        echo: &mut EchoCanceller,
    ) -> Result<(), String> {
        if !self.started {
            if !input.begin_period(setting.revision) {
                return Ok(());
            }
            self.started = true;
        }
        if input.samples.take_overflow() {
            // Drop the stale backlog and keep resampler/filter state running.
            input.samples.read(|reader| reader.discard());
        }
        let mut result = Ok(());
        input.samples.read(|batch| {
            while result.is_ok() {
                let Some(sample) = batch.pop() else { break };
                self.resampler.push(sample, |sample| {
                    self.frame[self.filled] = sample;
                    self.filled += 1;
                    if self.filled != FRAME_SAMPLES {
                        return;
                    }
                    self.filled = 0;
                    self.quality_frames = self.quality_frames.saturating_add(1);
                    if self.quality_frames >= ADAPT_INTERVAL_FRAMES {
                        self.quality_frames = 0;
                        let reports = shared.uplink_reports.load(Ordering::Acquire);
                        if reports != self.last_quality_reports {
                            self.last_quality_reports = reports;
                            let rtt = shared.uplink_rtt_ms.load(Ordering::Acquire);
                            let rtt = (rtt != u32::MAX).then_some(rtt);
                            let next = self.adaptation.observe_rtt(
                                shared.uplink_loss.load(Ordering::Acquire),
                                shared.uplink_jitter.load(Ordering::Acquire),
                                rtt,
                            );
                            if next != self.profile {
                                match configure_encoder(&mut self.encoder, next) {
                                    Ok(()) => self.profile = next,
                                    Err(error) => {
                                        log::warn!("Could not adapt the Opus encoder: {error}")
                                    }
                                }
                            }
                        }
                    }
                    self.high_pass.process(&mut self.frame);
                    echo.process(&mut self.frame);
                    for chunk in self.frame.as_chunks_mut::<{ denoise::PERIOD }>().0 {
                        self.suppression.process(chunk, suppress);
                    }
                    let rms = frame_rms(&self.frame);
                    let active = self.detector.update(rms);
                    if *self.speaking.borrow() != active {
                        self.speaking.send_replace(active);
                    }
                    if agc_enabled {
                        self.agc
                            .process(&mut self.frame, active || rms >= AGC_SPEECH_THRESHOLD);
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
                                        encoded_at: Instant::now(),
                                        revision: setting.revision,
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
