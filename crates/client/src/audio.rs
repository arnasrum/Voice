mod device;
mod pcm;
mod playback;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc as ready_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait};
use opus::{Application, Channels, Encoder};
use serde::{Deserialize, Serialize};
use tokio::sync::{
    mpsc::{Sender, UnboundedSender},
    watch,
};

use device::{Input, Output};
use pcm::Resampler;
use playback::{Inbox, Mixer};

const OPUS_RATE: u32 = 48_000;
const FRAME_SAMPLES: usize = OPUS_RATE as usize / 50;
const OWNER_INTERVAL: Duration = Duration::from_millis(4);
const START_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum DeviceChoice {
    #[default]
    SystemDefault,
    Named(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AudioSettings {
    pub input: DeviceChoice,
    pub output: DeviceChoice,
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
    capture: Mutex<CaptureSetting>,
    inbox: Mutex<Inbox>,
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
    ) -> Result<Self, String> {
        let setting = CaptureSetting {
            muted: true,
            revision: 0,
        };
        let shared = Arc::new(Shared {
            stopped: Arc::new(AtomicBool::new(false)),
            capture: Mutex::new(setting),
            inbox: Mutex::new(Inbox::default()),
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
    pub(crate) fn push(&self, stream: u32, sequence: u16, opus: Vec<u8>) {
        if let Some(shared) = self.shared.upgrade()
            && !shared.stopped.load(Ordering::Acquire)
        {
            shared.inbox.lock().unwrap().push(stream, sequence, opus);
        }
    }

    pub(crate) fn remove(&self, stream: u32) {
        if let Some(shared) = self.shared.upgrade() {
            shared.inbox.lock().unwrap().remove(stream);
        }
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
) -> Result<(), String> {
    let mut capture = None;
    let mut mixer = Mixer::default();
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
            capture.send(shared, setting, outgoing)?;
        }
        mixer.receive(&mut shared.inbox.lock().unwrap());
        while output.needs_samples() && mixer.mix(&mut mixed)? {
            output.samples.write(|batch| {
                for sample in mixed.iter().copied() {
                    resampler.push(sample, |sample| {
                        batch.push(sample);
                    });
                }
            });
        }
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

fn frame_rms(frame: &[f32]) -> f32 {
    (frame.iter().map(|sample| sample * sample).sum::<f32>() / frame.len() as f32).sqrt()
}

fn test_error(message: String) -> String {
    message.replace(" then rejoin.", " and try the test again.")
}

pub(crate) struct MicTest {
    stopped: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl MicTest {
    pub(crate) fn start(choice: &DeviceChoice, level: watch::Sender<f32>) -> Result<Self, String> {
        let (ready_tx, ready_rx) = ready_channel::sync_channel(1);
        let stopped = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let thread_error = Arc::clone(&error);
        let thread_stopped = Arc::clone(&stopped);
        let choice = choice.clone();
        let thread = thread::Builder::new()
            .name("voice-mic-test".to_owned())
            .spawn(move || {
                let host = cpal::default_host();
                let mut input = match Input::open(&host, &choice) {
                    Ok(input) => input,
                    Err(message) => {
                        let _ = ready_tx.send(Err(test_error(message)));
                        return;
                    }
                };
                if let Err(message) = input.start() {
                    let _ = ready_tx.send(Err(test_error(message)));
                    return;
                }
                let _ = ready_tx.send(Ok(()));
                let mut sum = 0.0_f64;
                let mut count = 0usize;
                let mut sent = Instant::now();
                while !thread_stopped.load(Ordering::Acquire) {
                    if let Some(message) = input.error() {
                        *thread_error.lock().unwrap() = Some(message);
                        break;
                    }
                    let mut got = false;
                    input.samples.read(|batch| {
                        while let Some(sample) = batch.pop() {
                            sum += f64::from(sample * sample);
                            count += 1;
                            got = true;
                        }
                    });
                    if count >= 1024 && sent.elapsed() >= Duration::from_millis(50) {
                        level.send_replace(((sum / count as f64).sqrt() as f32).min(1.0));
                        sum = 0.0;
                        count = 0;
                        sent = Instant::now();
                    }
                    if !got {
                        thread::park_timeout(Duration::from_millis(4));
                    }
                }
            })
            .map_err(|error| format!("Could not start the microphone test: {error}"))?;
        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(Self {
                stopped,
                error,
                thread: Some(thread),
            }),
            Ok(Err(message)) => {
                let _ = thread.join();
                Err(message)
            }
            Err(ready_channel::RecvTimeoutError::Timeout) => {
                stopped.store(true, Ordering::Release);
                thread.thread().unpark();
                thread::spawn(move || {
                    let _ = thread.join();
                });
                Err("Opening the microphone timed out".to_owned())
            }
            Err(ready_channel::RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
                Err("The microphone test stopped unexpectedly".to_owned())
            }
        }
    }

    pub(crate) fn error(&self) -> Option<String> {
        self.error.lock().unwrap().clone()
    }

    pub(crate) fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            thread::spawn(move || {
                let _ = thread.join();
            });
        }
    }
}

impl Drop for MicTest {
    fn drop(&mut self) {
        self.stop();
    }
}

pub(crate) fn play_tone(
    choice: &DeviceChoice,
) -> Result<tokio::sync::oneshot::Receiver<Result<(), String>>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let choice = choice.clone();
    thread::Builder::new()
        .name("voice-speaker-test".to_owned())
        .spawn(move || {
            let result = (|| {
                let host = cpal::default_host();
                let stopped = Arc::new(AtomicBool::new(false));
                let mut output = Output::open(&host, stopped, &choice).map_err(test_error)?;
                let rate = output.rate as f32;
                let total = (rate * 0.8) as usize;
                let mut produced = 0usize;
                let mut phase = 0.0_f32;
                while produced < total {
                    if let Some(message) = output.error() {
                        return Err(test_error(message));
                    }
                    if !output.needs_samples() {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    output.samples.write(|batch| {
                        while produced < total && batch.push(0.5 * phase.sin()) {
                            phase += 2.0 * std::f32::consts::PI * 660.0 / rate;
                            produced += 1;
                        }
                    });
                }
                thread::sleep(Duration::from_millis(900));
                match output.error() {
                    Some(message) => Err(test_error(message)),
                    None => Ok(()),
                }
            })();
            let _ = tx.send(result);
        })
        .map_err(|error| format!("Could not start the speaker test: {error}"))?;
    Ok(rx)
}

#[cfg(test)]
mod tests {
    use super::{SPEAKING_HANGOVER_FRAMES, SpeakingDetector, frame_rms};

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
    fn rms_of_silence_and_constant_signal() {
        assert_eq!(frame_rms(&[0.0; 960]), 0.0);
        assert!((frame_rms(&[0.5; 960]) - 0.5).abs() < 1e-6);
    }
}

struct Capture {
    input: Input,
    resampler: Resampler,
    encoder: Encoder,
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
        let encoder = Encoder::new(OPUS_RATE, Channels::Mono, Application::Voip)
            .map_err(|error| format!("Could not start the Opus encoder: {error}"))?;
        let capture = Self {
            input,
            resampler,
            encoder,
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
    ) -> Result<(), String> {
        if let Some(error) = self.input.error() {
            return Err(error);
        }
        if self.input.samples.take_overflow() {
            self.input.samples.read(|reader| reader.discard());
            self.resampler.reset();
            self.filled = 0;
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
