use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};

// Each end owns its cursor; publish it once per batch. The other end can only
// access the new slots after acquiring that cursor, so callbacks never lock.
pub(super) fn ring(capacity: usize) -> (Producer, Consumer) {
    let capacity = capacity.next_power_of_two();
    let ring = Arc::new(Ring {
        samples: (0..capacity).map(|_| AtomicU32::new(0)).collect(),
        mask: capacity - 1,
        written: AtomicUsize::new(0),
        read: AtomicUsize::new(0),
        overflow: AtomicBool::new(false),
        overflow_events: AtomicU64::new(0),
    });
    (
        Producer {
            ring: ring.clone(),
            position: 0,
        },
        Consumer { ring, position: 0 },
    )
}

struct Ring {
    samples: Box<[AtomicU32]>,
    mask: usize,
    written: AtomicUsize,
    read: AtomicUsize,
    overflow: AtomicBool,
    overflow_events: AtomicU64,
}

pub(super) struct Producer {
    ring: Arc<Ring>,
    position: usize,
}

impl Producer {
    pub(super) fn capture_boundary(&self) -> usize {
        // Only overflows after this cursor belong to the new capture period.
        self.ring.overflow.store(false, Ordering::Relaxed);
        self.position
    }

    pub(super) fn queued(&self) -> usize {
        self.position
            .wrapping_sub(self.ring.read.load(Ordering::Acquire))
    }

    pub(super) fn overflow_total(&self) -> u64 {
        self.ring.overflow_events.load(Ordering::Relaxed)
    }

    pub(super) fn write(&mut self, fill: impl FnOnce(&mut Writer<'_>)) {
        let read = self.ring.read.load(Ordering::Acquire);
        let mut writer = Writer {
            ring: &self.ring,
            position: self.position,
            end: read.wrapping_add(self.ring.samples.len()),
            overflow: false,
        };
        fill(&mut writer);
        if writer.position != self.position {
            self.position = writer.position;
            self.ring.written.store(self.position, Ordering::Release);
        }
        if writer.overflow {
            self.ring.overflow.store(true, Ordering::Release);
            self.ring.overflow_events.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(super) struct Writer<'a> {
    ring: &'a Ring,
    position: usize,
    end: usize,
    overflow: bool,
}

impl Writer<'_> {
    pub(super) fn push(&mut self, sample: f32) -> bool {
        if self.position == self.end {
            self.overflow = true;
            return false;
        }
        self.ring.samples[self.position & self.ring.mask]
            .store(sample.to_bits(), Ordering::Relaxed);
        self.position = self.position.wrapping_add(1);
        true
    }
}

pub(super) struct Consumer {
    ring: Arc<Ring>,
    position: usize,
}

impl Consumer {
    // The producer publishes this cursor as the start of a new capture period.
    pub(super) fn discard_before(&mut self, cursor: usize) {
        self.position = cursor;
        self.ring.read.store(cursor, Ordering::Release);
    }

    pub(super) fn take_overflow(&self) -> bool {
        self.ring.overflow.swap(false, Ordering::AcqRel)
    }

    pub(super) fn overflow_total(&self) -> u64 {
        self.ring.overflow_events.load(Ordering::Relaxed)
    }

    pub(super) fn read(&mut self, take: impl FnOnce(&mut Reader<'_>)) {
        let mut reader = Reader {
            ring: &self.ring,
            position: self.position,
            end: self.ring.written.load(Ordering::Acquire),
        };
        take(&mut reader);
        if reader.position != self.position {
            self.position = reader.position;
            self.ring.read.store(self.position, Ordering::Release);
        }
    }
}

pub(super) struct Reader<'a> {
    ring: &'a Ring,
    position: usize,
    end: usize,
}

impl Reader<'_> {
    pub(super) fn discard(&mut self) {
        self.position = self.end;
    }

    pub(super) fn pop(&mut self) -> Option<f32> {
        if self.position == self.end {
            return None;
        }
        let value = self.ring.samples[self.position & self.ring.mask].load(Ordering::Relaxed);
        self.position = self.position.wrapping_add(1);
        Some(f32::from_bits(value))
    }
}

// Streaming windowed-sinc resampler. Output phase is an exact rational multiple
// of the input rate, so long streams cannot drift, and the band-limiting kernel
// keeps aliases out of the voice band.
pub(crate) struct Resampler {
    input_rate: u64,
    output_rate: u64,
    next_out: u64,
    received: u64,
    ring: Vec<f32>,
    mask: usize,
    c: f64,
    step: f64,
    a_step: u64,
    d: u64,
    r: u64,
    fade: u32,
}

const HALF_TAPS: usize = 32;
const SUBPHASES: usize = 512;
// Leaves transition headroom below the lower Nyquist for clean alias rejection.
const CUTOFF_NUM: u64 = 9;
const CUTOFF_DEN: u64 = 10;
// A short output fade keeps stream restart and reset click-free.
const FADE_OUTPUTS: u32 = 64;

impl Resampler {
    pub(crate) fn new(input_rate: u32, output_rate: u32) -> Self {
        let input_rate = u64::from(input_rate);
        let output_rate = u64::from(output_rate);
        let mut resampler = Self {
            input_rate,
            output_rate,
            next_out: 0,
            received: 0,
            ring: Vec::new(),
            mask: 0,
            c: 1.0,
            step: 0.0,
            a_step: 0,
            d: 0,
            r: 0,
            fade: 0,
        };
        if input_rate == output_rate {
            return resampler;
        }
        let min_rate = input_rate.min(output_rate);
        let c_num = min_rate * CUTOFF_NUM;
        let c_den = input_rate * CUTOFF_DEN;
        let c = c_num as f64 / c_den as f64;
        let capacity = ((2.0 * HALF_TAPS as f64 / c).ceil() as usize + 4).next_power_of_two();
        resampler.ring = vec![0.0; capacity];
        resampler.mask = capacity - 1;
        resampler.c = c;
        resampler.step = c * SUBPHASES as f64;
        resampler.a_step = input_rate * c_num;
        resampler.d = output_rate * c_num;
        resampler.r = HALF_TAPS as u64 * c_den * output_rate;
        resampler
    }

    pub(super) fn reset(&mut self) {
        self.next_out = 0;
        self.received = 0;
        self.fade = 0;
    }

    pub(crate) fn push(&mut self, sample: f32, mut emit: impl FnMut(f32)) {
        if self.input_rate == self.output_rate {
            emit(sample);
            return;
        }
        self.ring[(self.received as usize) & self.mask] = sample;
        self.received += 1;
        let last = (self.received - 1) as i128;
        let table = kernel();
        let table_end = table.len() - 1;
        loop {
            let n = self.next_out;
            let center = n as i128 * self.a_step as i128;
            let d = self.d as i128;
            let radius = self.r as i128;
            let k_hi = (center + radius).div_euclid(d);
            if k_hi > last {
                break;
            }
            let k_lo = -((-(center - radius)).div_euclid(d));
            let diff = center - k_lo * d;
            let mut pos = (HALF_TAPS as f64 + self.c * (diff as f64 / d as f64)) * SUBPHASES as f64;
            let mut sum = 0.0_f64;
            let mut weights = 0.0_f64;
            let mut k = k_lo;
            while k <= k_hi {
                let weight = if pos <= 0.0 {
                    f64::from(table[0])
                } else if pos >= table_end as f64 {
                    f64::from(table[table_end])
                } else {
                    let index = pos as usize;
                    let fraction = pos - index as f64;
                    let a = f64::from(table[index]);
                    let b = f64::from(table[index + 1]);
                    a + (b - a) * fraction
                };
                weights += weight;
                if k >= 0 {
                    let input = f64::from(self.ring[(k as u64 & self.mask as u64) as usize]);
                    sum += input * weight;
                }
                pos -= self.step;
                k += 1;
            }
            let mut value = (sum / weights) as f32;
            if self.fade < FADE_OUTPUTS {
                value *= self.fade as f32 / (FADE_OUTPUTS - 1) as f32;
                self.fade += 1;
            }
            emit(value);
            self.next_out += 1;
        }
    }
}

fn kernel() -> &'static [f32] {
    static KERNEL: LazyLock<Vec<f32>> = LazyLock::new(|| {
        const EDGE: f64 = 0.35875 - 0.48829 + 0.14128 - 0.01168;
        let len = 2 * HALF_TAPS * SUBPHASES + 1;
        (0..len)
            .map(|index| {
                let u = index as f64 / SUBPHASES as f64 - HALF_TAPS as f64;
                let sinc = if u.abs() < 1e-9 {
                    1.0
                } else {
                    let x = std::f64::consts::PI * u;
                    x.sin() / x
                };
                let x = std::f64::consts::PI * u / HALF_TAPS as f64;
                let window = 0.35875
                    + 0.48829 * x.cos()
                    + 0.14128 * (2.0 * x).cos()
                    + 0.01168 * (3.0 * x).cos()
                    - EDGE;
                (sinc * window) as f32
            })
            .collect()
    });
    &KERNEL
}

#[cfg(test)]
mod tests {
    use super::Resampler;

    #[test]
    fn ring_tracks_overflow_events_without_breaking_spotting() {
        let (mut producer, mut consumer) = super::ring(4);
        producer.write(|batch| {
            let mut written = 0;
            for sample in 0..6 {
                if batch.push(sample as f32) {
                    written += 1;
                }
            }
            assert_eq!(written, 4);
        });
        assert_eq!(consumer.overflow_total(), 1);
        assert!(consumer.take_overflow());
        assert!(!consumer.take_overflow());
        assert_eq!(consumer.overflow_total(), 1);

        let mut received = Vec::new();
        consumer.read(|batch| {
            while let Some(sample) = batch.pop() {
                received.push(sample);
            }
        });
        assert_eq!(received, [0.0, 1.0, 2.0, 3.0]);

        producer.write(|batch| {
            for sample in 6..8 {
                assert!(batch.push(sample as f32));
            }
        });
        assert_eq!(consumer.overflow_total(), 1);
        let mut written = 0;
        producer.write(|batch| {
            for sample in 8..13 {
                if batch.push(sample as f32) {
                    written += 1;
                }
            }
        });
        assert_eq!(written, 2);
        assert_eq!(consumer.overflow_total(), 2);
    }

    #[test]
    fn capture_boundary_discards_old_samples_and_overflow_but_keeps_new_audio() {
        let (mut producer, mut consumer) = super::ring(4);
        producer.write(|batch| {
            for _ in 0..5 {
                batch.push(0.2);
            }
        });
        assert_eq!(producer.overflow_total(), 1);
        consumer.read(|batch| assert_eq!(batch.pop(), Some(0.2)));
        let boundary = producer.capture_boundary();
        producer.write(|batch| {
            batch.push(0.7);
        });
        consumer.discard_before(boundary);
        assert!(!consumer.take_overflow());
        consumer.read(|batch| {
            assert_eq!(batch.pop(), Some(0.7));
            assert_eq!(batch.pop(), None);
        });
    }

    fn sine(rate: u32, samples: usize, frequency: f64, amplitude: f32) -> Vec<f32> {
        (0..samples)
            .map(|index| {
                let phase = std::f64::consts::TAU * frequency * index as f64 / rate as f64;
                (phase.sin() * f64::from(amplitude)) as f32
            })
            .collect()
    }

    fn resample(input_rate: u32, output_rate: u32, input: &[f32]) -> Vec<f32> {
        let mut resampler = Resampler::new(input_rate, output_rate);
        let mut output = Vec::new();
        for &sample in input {
            resampler.push(sample, |value| output.push(value));
        }
        output
    }

    fn amplitude(samples: &[f32], rate: u32, frequency: f64) -> f64 {
        let omega = std::f64::consts::TAU * frequency / rate as f64;
        let mut cosine = 0.0;
        let mut sine = 0.0;
        for (index, &sample) in samples.iter().enumerate() {
            let phase = omega * index as f64;
            cosine += f64::from(sample) * phase.cos();
            sine += f64::from(sample) * phase.sin();
        }
        2.0 * (cosine * cosine + sine * sine).sqrt() / samples.len() as f64
    }

    fn frequency(samples: &[f32], rate: u32) -> f64 {
        let mut crossings = Vec::new();
        for index in 1..samples.len() {
            let previous = f64::from(samples[index - 1]);
            let current = f64::from(samples[index]);
            if previous < 0.0 && current >= 0.0 {
                crossings.push((index - 1) as f64 + -previous / (current - previous));
            }
        }
        let first = crossings[0];
        let last = *crossings.last().expect("at least one cycle");
        (crossings.len() - 1) as f64 * rate as f64 / (last - first)
    }

    #[test]
    fn resamples_standard_device_rates_preserving_frequency_and_amplitude() {
        let cases = [
            (44_100, 48_000),
            (48_000, 44_100),
            (96_000, 48_000),
            (48_000, 96_000),
            (32_000, 48_000),
            (48_000, 32_000),
            (22_050, 48_000),
            (48_000, 22_050),
        ];
        let tone = 1_000.0;
        for (input_rate, output_rate) in cases {
            let input = sine(input_rate, input_rate as usize / 2, tone, 0.5);
            let output = resample(input_rate, output_rate, &input);
            let expected = input.len() as f64 * output_rate as f64 / input_rate as f64;
            assert!(
                (output.len() as f64 - expected).abs() < f64::from(output_rate) / 100.0,
                "{input_rate}->{output_rate}: {} outputs vs {expected}",
                output.len()
            );
            let trim = 512;
            let window = output_rate as usize / 10;
            let slice = &output[trim..trim + window];
            let measured = amplitude(slice, output_rate, tone);
            assert!(
                (measured - 0.5).abs() < 0.005,
                "{input_rate}->{output_rate}: amplitude {measured}"
            );
            let measured = frequency(slice, output_rate);
            assert!(
                (measured - tone).abs() < 2.0,
                "{input_rate}->{output_rate}: frequency {measured}"
            );
        }
    }

    #[test]
    fn identical_rates_pass_through_exactly() {
        let input = [0.0, 0.5, -0.5, 0.125, -0.75, 1.0, -1.0, 0.333_333_34];
        let mut resampler = Resampler::new(48_000, 48_000);
        assert!(resampler.ring.is_empty());
        let mut output = Vec::new();
        for &sample in &input {
            resampler.push(sample, |value| output.push(value));
        }
        assert_eq!(output.len(), input.len());
        for (expected, actual) in input.iter().zip(&output) {
            assert_eq!(expected.to_bits(), actual.to_bits());
        }
        resampler.reset();
        let mut restarted = Vec::new();
        resampler.push(0.25, |value| restarted.push(value));
        assert_eq!(restarted.len(), 1);
        assert_eq!(restarted[0].to_bits(), 0.25_f32.to_bits());
    }

    #[test]
    fn streaming_phase_does_not_drift() {
        for (input_rate, output_rate) in [
            (44_100, 48_000),
            (48_000, 44_100),
            (96_000, 48_000),
            (48_000, 96_000),
        ] {
            let mut resampler = Resampler::new(input_rate, output_rate);
            let mut emitted = 0usize;
            let mut counts = Vec::new();
            for index in 0..2 * input_rate {
                resampler.push(0.0, |_| emitted += 1);
                if (index + 1) % input_rate == 0 {
                    counts.push(emitted);
                }
            }
            let expected = output_rate as usize;
            assert_eq!(
                counts[1] - counts[0],
                expected,
                "{input_rate}->{output_rate}: one second produced {} samples",
                counts[1] - counts[0]
            );
            assert!(
                counts[0].abs_diff(expected) < 256,
                "{input_rate}->{output_rate}: latency {} samples",
                counts[0].abs_diff(expected)
            );
        }
    }

    #[test]
    fn chunk_boundaries_preserve_filter_state_and_phase() {
        let input = sine(44_100, 8_000, 440.0, 0.6);
        let reference = resample(44_100, 48_000, &input);
        let mut resampler = Resampler::new(44_100, 48_000);
        let mut chunked = Vec::new();
        let pattern = [1, 7, 113, 1, 500, 3, 64];
        let mut start = 0;
        let mut step = 0;
        while start < input.len() {
            let end = (start + pattern[step % pattern.len()]).min(input.len());
            for &sample in &input[start..end] {
                resampler.push(sample, |value| chunked.push(value));
            }
            start = end;
            step += 1;
        }
        assert_eq!(chunked.len(), reference.len());
        assert!(
            chunked
                .iter()
                .zip(&reference)
                .all(|(a, b)| a.to_bits() == b.to_bits())
        );
    }

    #[test]
    fn resampling_rejects_aliases_and_images() {
        let cases = [
            // input_rate, output_rate, input tone, output frequency to check
            (44_100, 48_000, 15_000.0, 18_900.0),
            (48_000, 96_000, 15_000.0, 33_000.0),
            (96_000, 48_000, 40_000.0, 8_000.0),
            (48_000, 44_100, 23_500.0, 20_600.0),
        ];
        for (input_rate, output_rate, tone, spur) in cases {
            let input = sine(input_rate, input_rate as usize * 3 / 10, tone, 0.5);
            let output = resample(input_rate, output_rate, &input);
            let trim = 1_024;
            let window = output_rate as usize / 10;
            let slice = &output[trim..trim + window];
            let measured = amplitude(slice, output_rate, spur);
            let attenuation = 20.0 * (0.5 / measured.max(1e-12)).log10();
            assert!(
                attenuation > 60.0,
                "{input_rate}->{output_rate} alias {tone}->{spur}: {attenuation:.1} dB"
            );
        }
    }

    #[test]
    fn reset_clears_history_and_starts_without_a_click() {
        let mut resampler = Resampler::new(44_100, 48_000);
        let mut loud = 0usize;
        for sample in sine(44_100, 4_410, 1_000.0, 0.8) {
            resampler.push(sample, |_| loud += 1);
        }
        assert!(loud > 4_000);

        resampler.reset();
        let mut silence = Vec::new();
        for _ in 0..1_000 {
            resampler.push(0.0, |value| silence.push(value));
        }
        assert!(silence.iter().all(|value| *value == 0.0));

        resampler.reset();
        let mut restart = Vec::new();
        for _ in 0..500 {
            resampler.push(0.25, |value| restart.push(value));
        }
        assert_eq!(restart[0], 0.0);
        assert!(restart.iter().all(|value| value.abs() <= 0.251));
        assert!(
            restart
                .windows(2)
                .all(|pair| (pair[1] - pair[0]).abs() < 0.02)
        );
        assert!((restart[480] - 0.25).abs() < 0.002);
    }
}
