//! Zero-latency peak limiter for the mixed playback signal.

use super::FRAME_SAMPLES;

const THRESHOLD: f32 = 0.891_250_9;
/// Per-sample release coefficient (~100 ms time constant at 48 kHz).
const RELEASE_STEP: f32 = 0.000_208;

pub(super) struct Limiter {
    gain: f32,
}

impl Default for Limiter {
    fn default() -> Self {
        Self { gain: 1.0 }
    }
}

impl Limiter {
    pub(super) fn reset(&mut self) {
        self.gain = 1.0;
    }

    pub(super) fn process(&mut self, frame: &mut [f32; FRAME_SAMPLES]) {
        for sample in frame.iter_mut() {
            if !sample.is_finite() {
                *sample = 0.0;
                continue;
            }
            let magnitude = sample.abs();
            let desired = if magnitude > THRESHOLD {
                THRESHOLD / magnitude
            } else {
                1.0
            };
            if desired < self.gain {
                self.gain = desired;
            } else if desired > self.gain {
                let next = self.gain + (desired - self.gain) * RELEASE_STEP;
                // Snap once the f32 release step stops making progress.
                self.gain = if next > self.gain { next } else { desired };
            }
            if self.gain < 1.0 {
                *sample *= self.gain;
                if sample.abs() > THRESHOLD {
                    *sample = THRESHOLD.copysign(*sample);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FRAME_SAMPLES, Limiter, THRESHOLD};

    #[test]
    fn passes_audio_below_threshold_unchanged() {
        let mut limiter = Limiter::default();
        let original: [f32; FRAME_SAMPLES] =
            std::array::from_fn(|index| (index as f32 * 0.013).sin() * 0.8);
        let mut frame = original;
        limiter.process(&mut frame);
        assert_eq!(frame, original);
    }

    #[test]
    fn limits_peaks_without_exceeding_threshold() {
        let mut limiter = Limiter::default();
        let mut frame = [0.0; FRAME_SAMPLES];
        frame[0] = 2.5;
        frame[1] = -1.5;
        frame[2] = 0.9;
        frame[FRAME_SAMPLES - 1] = -3.0;
        limiter.process(&mut frame);
        assert!((frame[0] - THRESHOLD).abs() < 1e-6);
        assert!(frame.iter().all(|sample| sample.abs() <= THRESHOLD + 1e-6));
    }

    #[test]
    fn releases_gain_after_a_peak() {
        let mut limiter = Limiter::default();
        let mut loud = [0.0; FRAME_SAMPLES];
        loud[100] = 2.0;
        limiter.process(&mut loud);
        assert!((loud[100].abs() - THRESHOLD).abs() < 1e-6);

        let mut quiet = [0.25; FRAME_SAMPLES];
        limiter.process(&mut quiet);
        assert!(quiet[0] < 0.25 && quiet[0] > 0.0);
        assert!(quiet[FRAME_SAMPLES - 1] > quiet[0]);
        assert!(quiet.iter().all(|&sample| sample <= 0.25));

        for _ in 0..200 {
            quiet = [0.25; FRAME_SAMPLES];
            limiter.process(&mut quiet);
        }
        assert_eq!(quiet, [0.25; FRAME_SAMPLES]);
    }

    #[test]
    fn releases_toward_the_bound_during_sustained_loud_audio() {
        let mut limiter = Limiter::default();
        let mut loud = [0.0; FRAME_SAMPLES];
        loud[100] = 4.0;
        limiter.process(&mut loud);

        let mut sustained = [2.0; FRAME_SAMPLES];
        for _ in 0..100 {
            sustained = [2.0; FRAME_SAMPLES];
            limiter.process(&mut sustained);
        }
        let peak = sustained
            .iter()
            .map(|sample| sample.abs())
            .fold(0.0_f32, f32::max);
        assert!((peak - THRESHOLD).abs() < 1e-3);
        assert!(
            sustained
                .iter()
                .all(|sample| sample.abs() <= THRESHOLD + 1e-6)
        );
    }

    #[test]
    fn reset_restores_unity_gain() {
        let mut limiter = Limiter::default();
        let mut loud = [2.0; FRAME_SAMPLES];
        limiter.process(&mut loud);
        limiter.reset();
        let original = [0.5; FRAME_SAMPLES];
        let mut frame = original;
        limiter.process(&mut frame);
        assert_eq!(frame, original);
    }

    #[test]
    fn silence_is_unchanged_and_releases_gain() {
        let mut limiter = Limiter::default();
        let mut loud = [0.0; FRAME_SAMPLES];
        loud[100] = 2.0;
        limiter.process(&mut loud);

        for _ in 0..200 {
            let mut silence = [0.0; FRAME_SAMPLES];
            limiter.process(&mut silence);
            assert!(silence.iter().all(|&sample| sample == 0.0));
        }
        let original = [0.5; FRAME_SAMPLES];
        let mut quiet = original;
        limiter.process(&mut quiet);
        assert_eq!(quiet, original);
    }

    #[test]
    fn non_finite_samples_are_silenced() {
        let mut limiter = Limiter::default();
        let mut frame = [0.25; FRAME_SAMPLES];
        frame[0] = f32::INFINITY;
        frame[1] = f32::NAN;
        frame[2] = f32::NEG_INFINITY;
        limiter.process(&mut frame);
        assert_eq!(frame[0], 0.0);
        assert_eq!(frame[1], 0.0);
        assert_eq!(frame[2], 0.0);
        assert!(
            frame
                .iter()
                .all(|sample| sample.is_finite() && sample.abs() <= THRESHOLD + 1e-6)
        );
    }
}
