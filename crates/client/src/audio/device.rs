use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Device, FromSample, Host, Sample, SampleFormat, SizedSample, Stream, StreamConfig};

use super::pcm::{self, Consumer, Producer};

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

pub(super) struct Input {
    stream: Stream,
    failure: Failure,
    pub(super) samples: Consumer,
    pub(super) rate: u32,
}

impl Input {
    pub(super) fn open(host: &Host) -> Result<Self, String> {
        let device = host
            .default_input_device()
            .ok_or("No default microphone is available")?;
        let default = device
            .default_input_config()
            .map_err(|error| format!("Could not configure the default microphone: {error}"))?;
        let config = default.config();
        let rate = config.sample_rate.0;
        let (writer, samples) = pcm::ring(rate as usize / 10);
        let failure = Failure::default();
        let stream = build_stream!(
            default.sample_format(),
            input_stream(&device, &config, writer, failure.clone())
        )
        .map_err(|error| format!("Could not open the default microphone: {error}"))?;
        Ok(Self {
            stream,
            failure,
            samples,
            rate,
        })
    }

    pub(super) fn start(&self) -> Result<(), String> {
        self.stream
            .play()
            .map_err(|error| format!("Could not start the default microphone: {error}"))
    }

    pub(super) fn error(&self) -> Option<String> {
        self.failure
            .get()
            .map(|error| format!("Microphone stream failed: {error}"))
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
    pub(super) samples: Producer,
    pub(super) rate: u32,
}

impl Output {
    pub(super) fn open(host: &Host, stopped: Arc<AtomicBool>) -> Result<Self, String> {
        let device = host
            .default_output_device()
            .ok_or("No default audio output is available")?;
        let default = device
            .default_output_config()
            .map_err(|error| format!("Could not configure the default audio output: {error}"))?;
        let config = default.config();
        let rate = config.sample_rate.0;
        let (samples, reader) = pcm::ring(rate as usize / 5);
        let failure = Failure::default();
        let demand = Arc::new(AtomicUsize::new(0));
        let stream = build_stream!(
            default.sample_format(),
            output_stream(
                &device,
                &config,
                reader,
                failure.clone(),
                demand.clone(),
                stopped,
            )
        )
        .map_err(|error| format!("Could not open the default audio output: {error}"))?;
        stream
            .play()
            .map_err(|error| format!("Could not start the default audio output: {error}"))?;
        Ok(Self {
            _stream: stream,
            failure,
            demand,
            samples,
            rate,
        })
    }

    pub(super) fn error(&self) -> Option<String> {
        self.failure
            .get()
            .map(|error| format!("Audio output stream failed: {error}"))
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
}

fn output_stream<T>(
    device: &Device,
    config: &StreamConfig,
    mut reader: Consumer,
    failure: Failure,
    demand: Arc<AtomicUsize>,
    stopped: Arc<AtomicBool>,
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
            reader.read(|batch| {
                for frame in data.chunks_exact_mut(channels) {
                    let value = batch.pop().map_or(T::EQUILIBRIUM, |sample| {
                        T::from_sample(sample.clamp(-1.0, 1.0 - f32::EPSILON))
                    });
                    frame.fill(value);
                }
            });
        },
        move |error| {
            let _ = failure.set(error);
        },
        None,
    )
}
