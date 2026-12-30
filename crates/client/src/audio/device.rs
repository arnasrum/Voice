use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Host, Sample, SampleFormat, SizedSample, Stream, StreamConfig};

use super::{
    DeviceChoice,
    pcm::{self, Consumer, Producer},
};

type Failure = Arc<OnceLock<cpal::StreamError>>;

const OUTPUT_RING_MS: u32 = 400;
const OUTPUT_CUSHION_MS: u32 = 20;

macro_rules! build_stream {
    ($format:expr, $build:ident($($argument:expr),* $(,)?)) => {
        match $format {
            SampleFormat::F32 => $build::<f32>($($argument),*),
            SampleFormat::F64 => $build::<f64>($($argument),*),
            SampleFormat::I8 => $build::<i8>($($argument),*),
            SampleFormat::I16 => $build::<i16>($($argument),*),
            SampleFormat::I32 => $build::<i32>($($argument),*),
            SampleFormat::I64 => $build::<i64>($($argument),*),
            SampleFormat::U8 => $build::<u8>($($argument),*),
            SampleFormat::U16 => $build::<u16>($($argument),*),
            SampleFormat::U32 => $build::<u32>($($argument),*),
            SampleFormat::U64 => $build::<u64>($($argument),*),
            format => return Err(format!("Unsupported audio sample format: {format}")),
        }
    };
}

fn find_named(
    devices: impl Iterator<Item = Device>,
    name: &str,
    kind: &str,
    noun: &str,
) -> Result<Device, String> {
    devices
        .into_iter()
        .find(|device| device.name().ok().as_deref() == Some(name))
        .ok_or_else(|| {
            format!("{kind} \"{name}\" is not available. Choose another {noun} in Audio settings, then rejoin.")
        })
}

#[derive(Default)]
struct InputGate {
    requested: AtomicU64,
    ready: AtomicU64,
    boundary: AtomicUsize,
}

struct InputPeriod<T> {
    revision: u64,
    not_before: Option<T>,
}

impl<T: Copy + Ord> InputPeriod<T> {
    fn new() -> Self {
        Self {
            revision: 0,
            not_before: None,
        }
    }

    fn accepts(&mut self, gate: &InputGate, writer: &Producer, callback: T, capture: T) -> bool {
        let revision = gate.requested.load(Ordering::Acquire);
        if revision != self.revision {
            self.revision = revision;
            // Use the device's own clock, not when the worker pulled the samples.
            self.not_before = (revision != 0).then_some(callback);
            gate.boundary
                .store(writer.capture_boundary(), Ordering::Relaxed);
            gate.ready.store(revision, Ordering::Release);
        }
        self.not_before.is_some_and(|start| capture >= start)
    }
}

pub(super) struct Input {
    stream: Stream,
    failure: Failure,
    gate: Option<Arc<InputGate>>,
    pub(super) samples: Consumer,
    pub(super) rate: u32,
    label: String,
}

impl Input {
    pub(super) fn open(host: &Host, choice: &DeviceChoice) -> Result<Self, String> {
        Self::open_stream(host, choice, None)
    }

    pub(super) fn open_gated(host: &Host, choice: &DeviceChoice) -> Result<Self, String> {
        Self::open_stream(host, choice, Some(Arc::new(InputGate::default())))
    }

    fn open_stream(
        host: &Host,
        choice: &DeviceChoice,
        gate: Option<Arc<InputGate>>,
    ) -> Result<Self, String> {
        let (device, label) = match choice {
            DeviceChoice::SystemDefault => (
                host.default_input_device()
                    .ok_or("No default microphone is available")?,
                "Default microphone".to_owned(),
            ),
            DeviceChoice::Named(name) => {
                let devices = host
                    .input_devices()
                    .map_err(|error| format!("Could not list microphones: {error}"))?;
                (
                    find_named(devices, name, "Microphone", "microphone")?,
                    format!("Microphone \"{name}\""),
                )
            }
        };
        let hint = |message: String| {
            format!(
                "{message}. Check microphone permission for Voice in system settings, then rejoin."
            )
        };
        let default = device
            .default_input_config()
            .map_err(|error| hint(format!("Could not configure {label}: {error}")))?;
        let config = default.config();
        let rate = config.sample_rate.0;
        let (writer, samples) = pcm::ring(rate as usize / 10);
        let failure = Failure::default();
        let stream = build_stream!(
            default.sample_format(),
            input_stream(&device, &config, writer, failure.clone(), gate.clone())
        )
        .map_err(|error| hint(format!("Could not open {label}: {error}")))?;
        Ok(Self {
            stream,
            failure,
            gate,
            samples,
            rate,
            label,
        })
    }

    pub(super) fn request_period(&self, revision: u64) {
        self.gate
            .as_ref()
            .unwrap()
            .requested
            .store(revision, Ordering::Release);
    }

    pub(super) fn begin_period(&mut self, revision: u64) -> bool {
        let gate = self.gate.as_ref().unwrap();
        if gate.ready.load(Ordering::Acquire) != revision {
            return false;
        }
        self.samples
            .discard_before(gate.boundary.load(Ordering::Relaxed));
        true
    }

    pub(super) fn start(&self) -> Result<(), String> {
        self.stream.play().map_err(|error| {
            format!(
                "Could not start {}: {error}. Check microphone permission for Voice in system settings, then rejoin.",
                self.label
            )
        })
    }

    pub(super) fn error(&self) -> Option<String> {
        self.failure
            .get()
            .map(|error| format!("{} stream failed: {error}", self.label))
    }
}

fn input_stream<T>(
    device: &Device,
    config: &StreamConfig,
    mut writer: Producer,
    failure: Failure,
    gate: Option<Arc<InputGate>>,
) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let scale = 1.0 / channels as f32;
    let mut period = InputPeriod::new();
    device.build_input_stream::<T, _, _>(
        config,
        move |data, info| {
            if let Some(gate) = &gate {
                let timestamp = info.timestamp();
                if !period.accepts(gate, &writer, timestamp.callback, timestamp.capture) {
                    return;
                }
            }
            writer.write(|batch| {
                for frame in data.chunks_exact(channels) {
                    let mono = frame
                        .iter()
                        .map(|&sample| f32::from_sample(sample))
                        .sum::<f32>()
                        * scale;
                    if !batch.push(mono) {
                        break;
                    }
                }
            });
        },
        move |error| {
            let _ = failure.set(error);
        },
        None,
    )
}

pub(super) struct Output {
    _stream: Stream,
    failure: Failure,
    label: String,
}

pub(super) struct OutputFeeder {
    pub(super) samples: Producer,
    demand: Arc<AtomicUsize>,
    underruns: Arc<AtomicU64>,
    pub(super) rate: u32,
}

impl OutputFeeder {
    pub(super) fn needs_samples(&self) -> bool {
        let rate = self.rate as usize;
        // Some backends request several periods at startup. Follow the current
        // callback size, plus a bounded cushion so a scheduling hiccup does not
        // immediately produce silence. The ring stores interleaved stereo.
        let period = self
            .demand
            .load(Ordering::Relaxed)
            .clamp(rate / 100, rate / 10);
        let cushion = rate * OUTPUT_CUSHION_MS as usize / 1000;
        self.samples.queued() / 2 < period + cushion.max(1)
    }

    pub(super) fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }
}

impl Output {
    pub(super) fn open(
        host: &Host,
        stopped: Arc<AtomicBool>,
        choice: &DeviceChoice,
    ) -> Result<(Self, OutputFeeder), String> {
        let (device, label) = match choice {
            DeviceChoice::SystemDefault => (
                host.default_output_device()
                    .ok_or("No default audio output is available")?,
                "Default audio output".to_owned(),
            ),
            DeviceChoice::Named(name) => {
                let devices = host
                    .output_devices()
                    .map_err(|error| format!("Could not list output devices: {error}"))?;
                (
                    find_named(devices, name, "Playback device", "output device")?,
                    format!("Playback device \"{name}\""),
                )
            }
        };
        let default = device
            .default_output_config()
            .map_err(|error| format!("Could not configure {label}: {error}"))?;
        let config = default.config();
        let rate = config.sample_rate.0;
        let (samples, reader) =
            pcm::ring((u64::from(rate) * u64::from(OUTPUT_RING_MS) / 1000 * 2) as usize);
        let failure = Failure::default();
        let demand = Arc::new(AtomicUsize::new(0));
        let underruns = Arc::new(AtomicU64::new(0));
        let stream = build_stream!(
            default.sample_format(),
            output_stream(
                &device,
                &config,
                reader,
                failure.clone(),
                demand.clone(),
                stopped,
                underruns.clone(),
            )
        )
        .map_err(|error| format!("Could not open {label}: {error}"))?;
        stream
            .play()
            .map_err(|error| format!("Could not start {label}: {error}"))?;
        Ok((
            Self {
                _stream: stream,
                failure,
                label,
            },
            OutputFeeder {
                samples,
                demand,
                underruns,
                rate,
            },
        ))
    }

    pub(super) fn error(&self) -> Option<String> {
        self.failure
            .get()
            .map(|error| format!("{} stream failed: {error}", self.label))
    }
}

fn output_stream<T>(
    device: &Device,
    config: &StreamConfig,
    mut reader: Consumer,
    failure: Failure,
    demand: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
    underruns: Arc<AtomicU64>,
) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = usize::from(config.channels);
    device.build_output_stream::<T, _, _>(
        config,
        move |data, _| {
            if stopped.load(Ordering::Acquire) {
                data.fill(T::EQUILIBRIUM);
                return;
            }
            demand.store(data.len() / channels, Ordering::Relaxed);
            let mut missing = 0_u64;
            reader.read(|batch| {
                missing = fill_output(data, channels, batch);
            });
            if missing > 0 {
                underruns.fetch_add(missing, Ordering::Relaxed);
            }
        },
        move |error| {
            let _ = failure.set(error);
        },
        None,
    )
}

fn fill_output<T>(data: &mut [T], channels: usize, batch: &mut pcm::Reader<'_>) -> u64
where
    T: Sample + FromSample<f32>,
{
    if channels == 0 {
        return 0;
    }
    let mut missing = 0_u64;
    let clamp = |sample: f32| T::from_sample(sample.clamp(-1.0, 1.0 - f32::EPSILON));
    for frame in data.chunks_exact_mut(channels) {
        let Some(left) = batch.pop() else {
            missing += 1;
            frame.fill(T::EQUILIBRIUM);
            continue;
        };
        let Some(right) = batch.pop() else {
            missing += 1;
            frame.fill(T::EQUILIBRIUM);
            continue;
        };
        if channels == 1 {
            frame[0] = clamp(0.5 * (left + right));
        } else {
            frame[0] = clamp(left);
            frame[1] = clamp(right);
            for channel in frame.iter_mut().skip(2) {
                *channel = clamp(0.5 * (left + right));
            }
        }
    }
    missing
}

#[cfg(test)]
pub(super) fn test_feeder(
    rate: u32,
    capacity: usize,
    period: usize,
) -> (OutputFeeder, pcm::Consumer) {
    let (samples, consumer) = pcm::ring(capacity);
    (
        OutputFeeder {
            samples,
            demand: Arc::new(AtomicUsize::new(period)),
            underruns: Arc::new(AtomicU64::new(0)),
            rate,
        },
        consumer,
    )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    use super::{InputGate, InputPeriod, OUTPUT_CUSHION_MS, OutputFeeder, fill_output, pcm};

    #[test]
    fn warm_input_rejects_device_samples_from_before_each_press() {
        let mut period = InputPeriod::new();
        let gate = InputGate::default();
        let (writer, _reader) = pcm::ring(4);
        assert!(!period.accepts(&gate, &writer, 10, 5));

        gate.requested.store(1, Ordering::Release);
        assert!(!period.accepts(&gate, &writer, 20, 15));
        assert!(!period.accepts(&gate, &writer, 30, 19));
        assert!(period.accepts(&gate, &writer, 40, 20));

        // The worker can observe a release and re-press even if the callback
        // only sees the newest revision. The previous period cannot carry over.
        gate.requested.store(3, Ordering::Release);
        assert!(!period.accepts(&gate, &writer, 50, 44));
        assert!(period.accepts(&gate, &writer, 60, 51));

        gate.requested.store(0, Ordering::Release);
        assert!(!period.accepts(&gate, &writer, 70, 69));
    }

    #[test]
    fn output_underruns_count_missing_frames() {
        let (mut producer, mut consumer) = pcm::ring(8);
        producer.write(|batch| {
            batch.push(0.5);
            batch.push(-0.5);
        });
        let mut data = [0.0_f32; 6];
        let mut missing = 0;
        consumer.read(|batch| {
            missing = fill_output(&mut data, 2, batch);
        });
        assert_eq!(missing, 2);
        assert_eq!(data[..2], [0.5, -0.5]);
        assert_eq!(data[2..], [0.0; 4]);

        producer.write(|batch| {
            batch.push(0.25);
            batch.push(0.75);
        });
        consumer.read(|batch| {
            missing = fill_output(&mut data[..2], 2, batch);
        });
        assert_eq!(missing, 0);
        assert_eq!(data[..2], [0.25, 0.75]);
    }

    #[test]
    fn feeder_uses_bounded_cushion_and_wakes_after_consumption() {
        let rate = 48_000_u32;
        let (producer, mut consumer) = pcm::ring(rate as usize);
        let mut feeder = OutputFeeder {
            samples: producer,
            demand: Arc::new(AtomicUsize::new(480)),
            underruns: Arc::new(AtomicU64::new(0)),
            rate,
        };
        let target = 480 + rate as usize * OUTPUT_CUSHION_MS as usize / 1000;
        assert!(feeder.needs_samples());
        let mut written_frames = 0;
        while feeder.needs_samples() {
            feeder.samples.write(|batch| {
                for index in 0..480 {
                    batch.push(index as f32);
                    batch.push(index as f32);
                    written_frames += 1;
                }
            });
        }
        assert!(written_frames >= target);
        assert!(written_frames <= target + 480);
        assert_eq!(feeder.samples.queued(), written_frames * 2);

        consumer.read(|batch| {
            for _ in 0..480 {
                assert!(batch.pop().is_some());
            }
        });
        assert!(feeder.needs_samples());
    }
}
