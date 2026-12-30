use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc as ready_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use tokio::sync::{oneshot, watch};

use super::denoise::{PERIOD, Suppressor};
use super::device::{Input, Output};
use super::pcm::Resampler;
use super::{DeviceChoice, NoiseSuppressionModel, OPUS_RATE, OWNER_INTERVAL, START_TIMEOUT};

const SAMPLE_DURATION: Duration = Duration::from_secs(3);
const SAMPLE_SIZE: usize = OPUS_RATE as usize * SAMPLE_DURATION.as_secs() as usize;
const TONE_SIZE: usize = OPUS_RATE as usize * 8 / 10;

fn test_error(message: String) -> String {
    message.replace(" then rejoin.", " and try the test again.")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SampleState {
    Empty,
    Recording,
    Ready,
}

#[derive(Default)]
enum Recording {
    #[default]
    Empty,
    Requested(Instant),
    Capturing {
        deadline: Instant,
        samples: Vec<f32>,
    },
    Ready(Vec<f32>),
}

impl Recording {
    fn state(&self) -> SampleState {
        match self {
            Self::Empty => SampleState::Empty,
            Self::Requested(_) | Self::Capturing { .. } => SampleState::Recording,
            Self::Ready(_) => SampleState::Ready,
        }
    }

    fn push(&mut self, sample: f32) {
        if let Self::Capturing { samples, .. } = self {
            samples.push(sample);
            if samples.len() == SAMPLE_SIZE {
                *self = Self::Ready(std::mem::take(samples));
            }
        }
    }
}

pub(crate) struct MicTest {
    stopped: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    sample: Arc<Mutex<Recording>>,
    playback: Mutex<Weak<AtomicBool>>,
    thread: Option<JoinHandle<()>>,
}

impl MicTest {
    pub(crate) fn start(choice: &DeviceChoice, level: watch::Sender<f32>) -> Result<Self, String> {
        let (ready_tx, ready_rx) = ready_channel::sync_channel(1);
        let stopped = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let sample = Arc::new(Mutex::new(Recording::Empty));
        let thread_error = Arc::clone(&error);
        let thread_stopped = Arc::clone(&stopped);
        let thread_sample = Arc::clone(&sample);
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
                if ready_tx.send(Ok(())).is_err() {
                    return;
                }
                let mut sum = 0.0_f64;
                let mut count = 0usize;
                let mut sent = Instant::now();
                let mut resampler = Resampler::new(input.rate, OPUS_RATE);
                while !thread_stopped.load(Ordering::Acquire) {
                    if let Some(message) = input.error() {
                        *thread_error.lock().unwrap() = Some(test_error(message));
                        *thread_sample.lock().unwrap() = Recording::Empty;
                        break;
                    }
                    let mut recording = thread_sample.lock().unwrap();
                    let overflow = input.samples.take_overflow();
                    let mut failed = None;
                    let mut got = false;
                    input.samples.read(|batch| {
                        if let Recording::Requested(deadline) = *recording {
                            batch.discard();
                            resampler.reset();
                            *recording = Recording::Capturing {
                                deadline,
                                samples: Vec::with_capacity(SAMPLE_SIZE),
                            };
                        } else if let Recording::Capturing { deadline, .. } = *recording
                            && (overflow || Instant::now() >= deadline)
                        {
                            *recording = Recording::Empty;
                            failed = Some(if overflow {
                                "Microphone samples were dropped. Restart the test and try again."
                            } else {
                                "Recording timed out. Restart the test and try again."
                            });
                        }
                        while let Some(sample) = batch.pop() {
                            sum += f64::from(sample * sample);
                            count += 1;
                            got = true;
                            if matches!(*recording, Recording::Capturing { .. }) {
                                resampler.push(sample, |sample| recording.push(sample));
                            }
                        }
                    });
                    drop(recording);
                    if let Some(message) = failed {
                        *thread_error.lock().unwrap() = Some(message.to_owned());
                        break;
                    }
                    if count >= 1024 && sent.elapsed() >= Duration::from_millis(50) {
                        level.send_replace(((sum / count as f64).sqrt() as f32).min(1.0));
                        sum = 0.0;
                        count = 0;
                        sent = Instant::now();
                    }
                    if !got {
                        thread::park_timeout(OWNER_INTERVAL);
                    }
                }
            })
            .map_err(|error| format!("Could not start the microphone test: {error}"))?;
        match ready_rx.recv_timeout(START_TIMEOUT) {
            Ok(Ok(())) => Ok(Self {
                stopped,
                error,
                sample,
                playback: Mutex::default(),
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

    pub(crate) fn record(&self) {
        if self.stopped.load(Ordering::Acquire) || self.error.lock().unwrap().is_some() {
            return;
        }
        let playback = self.playback.lock().unwrap();
        Self::cancel(&playback);
        *self.sample.lock().unwrap() =
            Recording::Requested(Instant::now() + SAMPLE_DURATION + Duration::from_secs(2));
        if let Some(thread) = &self.thread {
            thread.thread().unpark();
        }
    }

    pub(crate) fn sample_state(&self) -> SampleState {
        self.sample.lock().unwrap().state()
    }

    pub(crate) fn play_sample(
        &self,
        choice: &DeviceChoice,
        model: Option<NoiseSuppressionModel>,
    ) -> Result<LocalPlayback, String> {
        let mut active = self.playback.lock().unwrap();
        if self.sample_state() != SampleState::Ready {
            return Err("Record a microphone sample first".to_owned());
        }
        Self::cancel(&active);
        let sample = Arc::downgrade(&self.sample);
        let playback = LocalPlayback::start(choice, SAMPLE_DURATION, move || {
            let mut comparison = Comparison::new(model);
            move |chunk: &mut [f32; PERIOD], stopped: &AtomicBool| {
                let Some(sample) = sample.upgrade() else {
                    return 0;
                };
                let recording = sample.lock().unwrap();
                match &*recording {
                    Recording::Ready(samples) => comparison.fill(samples, chunk, stopped),
                    _ => 0,
                }
            }
        })?;
        *active = Arc::downgrade(&playback.stopped);
        Ok(playback)
    }

    fn cancel(playback: &Weak<AtomicBool>) {
        if let Some(stopped) = playback.upgrade() {
            stopped.store(true, Ordering::Release);
        }
    }

    pub(crate) fn stop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        Self::cancel(self.playback.get_mut().unwrap());
        *self.sample.lock().unwrap() = Recording::Empty;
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

struct Comparison {
    next: usize,
    fed: usize,
    suppressor: Option<Suppressor>,
}

impl Comparison {
    fn new(model: Option<NoiseSuppressionModel>) -> Self {
        Self {
            next: 0,
            fed: 0,
            suppressor: model.map(Suppressor::new),
        }
    }

    fn fill(&mut self, samples: &[f32], chunk: &mut [f32; PERIOD], stopped: &AtomicBool) -> usize {
        if self.next >= samples.len() || stopped.load(Ordering::Acquire) {
            return 0;
        }
        if let Some(suppressor) = &mut self.suppressor {
            // Feed through the model's delay and flush with silence so each
            // output frame lines up with the same input frame and the clip
            // keeps its length.
            let output_frame = self.next / PERIOD;
            let last_feed = output_frame + suppressor.delay_frames();
            let mut ok = true;
            while self.fed <= last_feed {
                let start = self.fed * PERIOD;
                if start + PERIOD <= samples.len() {
                    chunk.copy_from_slice(&samples[start..start + PERIOD]);
                } else {
                    chunk.fill(0.0);
                }
                ok &= suppressor.run(chunk);
                self.fed += 1;
            }
            if !ok {
                if self.next + PERIOD <= samples.len() {
                    chunk.copy_from_slice(&samples[self.next..self.next + PERIOD]);
                } else {
                    chunk.fill(0.0);
                }
            }
            if stopped.load(Ordering::Acquire) {
                return 0;
            }
        } else {
            chunk.copy_from_slice(&samples[self.next..self.next + PERIOD]);
        }
        self.next += PERIOD;
        PERIOD
    }
}

pub(crate) struct LocalPlayback {
    stopped: Arc<AtomicBool>,
    thread: thread::Thread,
    result: Option<oneshot::Receiver<Result<(), String>>>,
    deadline: Instant,
}

impl LocalPlayback {
    fn start<F>(
        choice: &DeviceChoice,
        duration: Duration,
        source: impl FnOnce() -> F + Send + 'static,
    ) -> Result<Self, String>
    where
        F: FnMut(&mut [f32; PERIOD], &AtomicBool) -> usize,
    {
        let (tx, rx) = oneshot::channel();
        let stopped = Arc::new(AtomicBool::new(false));
        let thread_stopped = stopped.clone();
        let choice = choice.clone();
        let deadline = Instant::now() + START_TIMEOUT + duration + Duration::from_secs(2);
        let worker = thread::Builder::new()
            .name("voice-local-playback".to_owned())
            .spawn(move || {
                let result = (|| {
                    if thread_stopped.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let host = cpal::default_host();
                    let (output, mut feeder) =
                        Output::open(&host, thread_stopped.clone(), &choice).map_err(test_error)?;
                    if thread_stopped.load(Ordering::Acquire) {
                        return Ok(());
                    }
                    let mut source = source();
                    let mut chunk = [0.0; PERIOD];
                    let mut resampler = Resampler::new(OPUS_RATE, feeder.rate);
                    let mut exhausted = false;
                    let mut drained = None;
                    while !thread_stopped.load(Ordering::Acquire) {
                        if let Some(message) = output.error() {
                            return Err(test_error(message));
                        }
                        let now = Instant::now();
                        if now >= deadline {
                            return Err("Playback test timed out".to_owned());
                        }
                        if exhausted {
                            if feeder.samples.queued() == 0 {
                                // shortcut: allow the device queue to drain; use backend timing if this clips high-latency outputs.
                                let drain = drained.get_or_insert(now + Duration::from_millis(900));
                                if now >= *drain {
                                    break;
                                }
                            }
                        } else if feeder.needs_samples() {
                            let len = source(&mut chunk, &thread_stopped);
                            if thread_stopped.load(Ordering::Acquire) {
                                break;
                            }
                            if len > 0 {
                                feeder.samples.write(|batch| {
                                    for &sample in &chunk[..len] {
                                        resampler.push(sample, |sample| {
                                            batch.push(sample);
                                            batch.push(sample);
                                        });
                                    }
                                });
                                continue;
                            }
                            exhausted = true;
                        }
                        thread::park_timeout(OWNER_INTERVAL);
                    }
                    Ok(())
                })();
                let _ = tx.send(result);
            })
            .map_err(|error| format!("Could not start the playback test: {error}"))?;
        Ok(Self {
            stopped,
            thread: worker.thread().clone(),
            result: Some(rx),
            deadline,
        })
    }

    pub(crate) fn poll(&mut self) -> Option<Result<(), String>> {
        let result = match self.result.as_mut()?.try_recv() {
            Ok(result) => result,
            Err(oneshot::error::TryRecvError::Closed) => {
                Err("The playback test stopped unexpectedly".to_owned())
            }
            Err(oneshot::error::TryRecvError::Empty) if Instant::now() < self.deadline => {
                return None;
            }
            Err(oneshot::error::TryRecvError::Empty) => Err("Playback test timed out".to_owned()),
        };
        self.result = None;
        self.cancel();
        Some(result)
    }

    fn cancel(&self) {
        self.stopped.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

impl Drop for LocalPlayback {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(crate) fn play_tone(choice: &DeviceChoice) -> Result<LocalPlayback, String> {
    LocalPlayback::start(choice, Duration::from_millis(800), || {
        let mut produced = 0;
        move |chunk: &mut [f32; PERIOD], _: &AtomicBool| {
            let len = chunk.len().min(TONE_SIZE - produced);
            for sample in &mut chunk[..len] {
                let phase = produced as f32 * (std::f32::consts::TAU * 660.0 / OPUS_RATE as f32);
                *sample = 0.5 * phase.sin();
                produced += 1;
            }
            len
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_keeps_exactly_three_seconds() {
        let mut recording = Recording::Capturing {
            deadline: Instant::now(),
            samples: Vec::with_capacity(SAMPLE_SIZE),
        };
        for i in 0..SAMPLE_SIZE {
            assert_eq!(recording.state(), SampleState::Recording);
            recording.push(i as f32);
        }
        recording.push(-1.0);
        let Recording::Ready(samples) = recording else {
            panic!("sample not ready");
        };
        assert_eq!(samples.len(), 144_000);
        assert_eq!(samples[0], 0.0);
        assert_eq!(samples[143_999], 143_999.0);
    }

    #[test]
    fn comparison_removes_dsp_delay_without_cutting_the_tail() {
        let mut samples = [0.0; PERIOD * 4];
        for &index in &[PERIOD / 2, PERIOD * 3 + PERIOD / 2] {
            samples[index] = 0.7;
        }
        let stopped = AtomicBool::new(false);
        for model in [None, Some(NoiseSuppressionModel::Standard)] {
            let mut comparison = Comparison::new(model);
            let mut chunk = [0.0; PERIOD];
            for period in 0..4 {
                assert_eq!(comparison.fill(&samples, &mut chunk, &stopped), PERIOD);
                if period == 0 || period == 3 {
                    let peak = chunk
                        .iter()
                        .enumerate()
                        .max_by(|a, b| a.1.abs().total_cmp(&b.1.abs()))
                        .unwrap();
                    assert!(peak.1.abs() > 1e-5);
                    assert_eq!(peak.0, PERIOD / 2);
                }
            }
            assert_eq!(comparison.fill(&samples, &mut chunk, &stopped), 0);
        }
    }

    #[test]
    fn enhanced_comparison_stays_aligned_and_keeps_length() {
        let frames = 40;
        let mut samples = vec![0.0; frames * PERIOD];
        let mut rng = 31_u32;
        for (index, sample) in samples.iter_mut().enumerate() {
            rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = 0.005 * (rng as i32 as f32 / i32::MAX as f32);
            let t = index as f32 / 48_000.0;
            let mut speech = 0.0;
            for harmonic in 1..=8 {
                let frequency = 150.0 * harmonic as f32;
                speech += (frequency * t * std::f32::consts::TAU).sin() / harmonic as f32;
            }
            let envelope = 0.5 + 0.5 * (4.0 * t * std::f32::consts::TAU).sin();
            *sample = 0.04 * envelope * speech / 3.0 + noise;
        }
        let stopped = AtomicBool::new(false);
        let mut outputs = Vec::new();
        for model in [None, Some(NoiseSuppressionModel::Enhanced)] {
            let mut comparison = Comparison::new(model);
            let mut chunk = [0.0; PERIOD];
            let mut output = Vec::new();
            while comparison.fill(&samples, &mut chunk, &stopped) > 0 {
                output.extend_from_slice(&chunk);
            }
            assert_eq!(output.len(), samples.len());
            outputs.push(output);
        }
        let reference = &outputs[0][25 * PERIOD..];
        let enhanced = &outputs[1][25 * PERIOD..];
        let energy = |signal: &[f32]| signal.iter().map(|x| x * x).sum::<f32>();
        let dot: f32 = reference.iter().zip(enhanced).map(|(a, b)| a * b).sum();
        let correlation = dot / (energy(reference) * energy(enhanced)).sqrt();
        assert!(correlation > 0.5, "comparison correlation {correlation}");
    }
}
