use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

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

// Streaming linear interpolation for voice PCM. Integer phase avoids sample
// drift and preserves continuity across packets and device callback boundaries.
pub(crate) struct Resampler {
    input_rate: u64,
    output_rate: u64,
    phase: u64,
    previous: Option<f32>,
}

impl Resampler {
    pub(crate) fn new(input_rate: u32, output_rate: u32) -> Self {
        Self {
            input_rate: u64::from(input_rate),
            output_rate: u64::from(output_rate),
            phase: 0,
            previous: None,
        }
    }

    pub(super) fn reset(&mut self) {
        self.previous = None;
    }

    pub(crate) fn push(&mut self, sample: f32, mut emit: impl FnMut(f32)) {
        if self.input_rate == self.output_rate {
            emit(sample);
            return;
        }
        let Some(previous) = self.previous.replace(sample) else {
            self.phase = self.input_rate;
            emit(sample);
            return;
        };
        while self.phase <= self.output_rate {
            let fraction = self.phase as f32 / self.output_rate as f32;
            emit(previous + (sample - previous) * fraction);
            self.phase += self.input_rate;
        }
        self.phase -= self.output_rate;
    }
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

        consumer.read(|batch| while batch.pop().is_some() {});
        producer.write(|batch| {
            for sample in 0..2 {
                assert!(batch.push(sample as f32));
            }
        });
        assert_eq!(consumer.overflow_total(), 1);
        producer.write(|batch| {
            for sample in 0..5 {
                batch.push(sample as f32);
            }
        });
        assert_eq!(consumer.overflow_total(), 2);
    }

    #[test]
    fn resamples_standard_device_rates_without_phase_drift() {
        for (input_rate, output_rate) in [(44_100, 48_000), (48_000, 44_100), (96_000, 48_000)] {
            let mut resampler = Resampler::new(input_rate, output_rate);
            let duration = 2;
            let mut index = 0;
            for sample in 0..=(duration * input_rate) {
                resampler.push(sample as f32 / input_rate as f32, |value| {
                    let expected = index as f32 / output_rate as f32;
                    assert!((value - expected).abs() < 0.000_001);
                    index += 1;
                });
            }
            assert_eq!(index, duration * output_rate + 1);
        }
    }
}
