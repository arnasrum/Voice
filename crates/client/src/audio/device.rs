use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Host, Sample, SampleFormat, SizedSample, Stream, StreamConfig};

use super::{
    DeviceChoice,
    pcm::{self, Consumer, Producer},
};

type Failure = Arc<OnceLock<cpal::StreamError>>;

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

pub(super) struct Input {
    stream: Stream,
    failure: Failure,
    pub(super) samples: Consumer,
    pub(super) rate: u32,
    label: String,
}

impl Input {
    pub(super) fn open(host: &Host, choice: &DeviceChoice) -> Result<Self, String> {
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
            input_stream(&device, &config, writer, failure.clone())
        )
        .map_err(|error| hint(format!("Could not open {label}: {error}")))?;
        Ok(Self {
            stream,
            failure,
            samples,
            rate,
            label,
        })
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
) -> Result<Stream, cpal::BuildStreamError>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels);
    let scale = 1.0 / channels as f32;
    device.build_input_stream::<T, _, _>(
        config,
        move |data, _| {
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
    demand: Arc<AtomicUsize>,
    underruns: Arc<AtomicU64>,
    pub(super) samples: Producer,
    pub(super) rate: u32,
    label: String,
}

impl Output {
    pub(super) fn open(
        host: &Host,
        stopped: Arc<AtomicBool>,
        choice: &DeviceChoice,
    ) -> Result<Self, String> {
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
        let (samples, reader) = pcm::ring(rate as usize / 5);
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
        Ok(Self {
            _stream: stream,
            failure,
            demand,
            underruns,
            samples,
            rate,
            label,
        })
    }

    pub(super) fn error(&self) -> Option<String> {
        self.failure
            .get()
            .map(|error| format!("{} stream failed: {error}", self.label))
    }

    pub(super) fn needs_samples(&self) -> bool {
        let rate = self.rate as usize;
        // Some backends request several periods at startup. Follow the current
        // callback size, but never buffer more than a bounded amount of speech.
        let period = self
            .demand
            .load(Ordering::Relaxed)
            .clamp(rate / 100, rate / 10);
        self.samples.queued() < period + rate / 200
    }

    pub(super) fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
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
    let mut missing = 0_u64;
    for frame in data.chunks_exact_mut(channels) {
        let value = match batch.pop() {
            Some(sample) => T::from_sample(sample.clamp(-1.0, 1.0 - f32::EPSILON)),
            None => {
                missing += 1;
                T::EQUILIBRIUM
            }
        };
        frame.fill(value);
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::{fill_output, pcm};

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
            missing = fill_output(&mut data, 1, batch);
        });
        assert_eq!(missing, 4);
        assert_eq!(data[..2], [0.5, -0.5]);
        assert_eq!(data[2..], [0.0, 0.0, 0.0, 0.0]);

        producer.write(|batch| {
            for _ in 0..3 {
                batch.push(0.25);
            }
        });
        consumer.read(|batch| {
            missing = fill_output(&mut data[..2], 1, batch);
        });
        assert_eq!(missing, 0);
        assert_eq!(data[..2], [0.25, 0.25]);
    }
}
