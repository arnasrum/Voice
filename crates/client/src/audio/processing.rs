//! Capture-path conditioning: DC/rumble high-pass and speech-gated AGC.
//!
//! Both processors are allocation-free, deterministic, and keep their state
//! finite when fed silence, over-range samples, or non-finite values.
//!
//! Intended capture order (48 kHz mono in this app): `HighPassFilter` before
//! AEC/denoise, `SpeechAgc` after denoise. The AGC targets the RFC 7874
//! active-speech level and leaves the existing playback limiter untouched.

/// 2nd-order Butterworth high-pass cutoff. At 80 Hz, 300 Hz speech is within
/// 0.03 dB while 40 Hz rumble is attenuated by ~12 dB and DC is removed.
const HIGHPASS_HZ: f64 = 80.0;

/// RFC 7874 active-speech target: -19 dBm0 = RMS 2600 in 16-bit linear PCM
/// (0 dBm0 is a full-scale sine, so this is ~-22 dBFS RMS).
const TARGET_RMS: f32 = 2600.0 / 32767.0;
/// Noise ceiling from AGC2: frames below -50 dBFS RMS are not boosted.
const GATE_RMS: f32 = 0.003_162_277_7;
/// +24 dB: gate-level speech boosted by the maximum still lands within the
/// RFC 7874 +/-6 dB tolerance.
const MAX_GAIN: f32 = 15.848_932;
/// -24 dB: enough to bring full-scale input below the target without
/// over-attenuating speech.
const MIN_GAIN: f32 = 0.063_095_57;
/// Gain-reduction time constant: fast enough to tame loud onsets.
const ATTACK_SECONDS: f32 = 0.010;
/// Gain-increase time constant: slow enough to avoid pumping on speech.
const RELEASE_SECONDS: f32 = 0.4;
/// Matches the existing playback limiter threshold (-1 dBFS). The AGC also
/// caps gain per frame so no processed sample exceeds this ceiling.
const OUTPUT_CEILING: f32 = 0.891_250_9;
/// Over-range input is clamped here before filtering so internal arithmetic
/// cannot overflow on finite extremes.
const INPUT_LIMIT: f32 = 4.0;

fn sanitize(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-INPUT_LIMIT, INPUT_LIMIT)
    } else {
        0.0
    }
}

pub(super) struct HighPassFilter {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl HighPassFilter {
    pub(super) fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        // Keep the cutoff below Nyquist for unusual sample rates.
        let cutoff = HIGHPASS_HZ.min(rate * 0.45);
        let w0 = 2.0 * std::f64::consts::PI * cutoff / rate;
        let (sin, cos) = w0.sin_cos();
        // RBJ high-pass biquad with Q = 1/sqrt(2) (Butterworth).
        let alpha = sin / std::f64::consts::SQRT_2;
        let a0 = 1.0 + alpha;
        let b0 = (1.0 + cos) * 0.5 / a0;
        Self {
            b0,
            b1: -(1.0 + cos) / a0,
            b2: b0,
            a1: -2.0 * cos / a0,
            a2: (1.0 - alpha) / a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    #[cfg(test)]
    pub(super) fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    pub(super) fn process(&mut self, frame: &mut [f32]) {
        for sample in frame.iter_mut() {
            let x = f64::from(sanitize(*sample));
            // Transposed direct form II: stable and one state update per sample.
            let y = self.b0 * x + self.z1;
            self.z1 = self.b1 * x - self.a1 * y + self.z2;
            self.z2 = self.b2 * x - self.a2 * y;
            *sample = y as f32;
        }
    }
}

pub(super) struct SpeechAgc {
    attack: f32,
    release: f32,
    gain: f32,
}

impl SpeechAgc {
    pub(super) fn new(sample_rate: u32) -> Self {
        let rate = f64::from(sample_rate.max(1));
        let step = |seconds: f64| (1.0 - (-1.0 / (rate * seconds)).exp()) as f32;
        Self {
            attack: step(f64::from(ATTACK_SECONDS)),
            release: step(f64::from(RELEASE_SECONDS)),
            gain: 1.0,
        }
    }

    #[cfg(test)]
    pub(super) fn reset(&mut self) {
        self.gain = 1.0;
    }

    /// Apply gain smoothing to `frame` when `speech` is active and the frame
    /// RMS is above the noise gate. Otherwise the frame passes through
    /// unchanged and the gain is held, so brief gaps do not pump.
    pub(super) fn process(&mut self, frame: &mut [f32], speech: bool) {
        if frame.is_empty() {
            return;
        }

        let mut sum_sq = 0.0_f64;
        let mut peak = 0.0_f32;
        for sample in frame.iter_mut() {
            let value = sanitize(*sample);
            *sample = value;
            let magnitude = value.abs();
            if magnitude > peak {
                peak = magnitude;
            }
            sum_sq += f64::from(value) * f64::from(value);
        }

        let rms = (sum_sq / frame.len() as f64).sqrt() as f32;
        if !speech || rms < GATE_RMS {
            return;
        }

        let target = (TARGET_RMS / rms).clamp(MIN_GAIN, MAX_GAIN);
        // peak > 0 because rms >= GATE_RMS.
        let safe_gain = (OUTPUT_CEILING / peak).min(MAX_GAIN);

        for sample in frame.iter_mut() {
            let coeff = if target < self.gain {
                self.attack
            } else {
                self.release
            };
            self.gain += (target - self.gain) * coeff;
            *sample *= self.gain.min(safe_gain);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{GATE_RMS, HighPassFilter, MAX_GAIN, OUTPUT_CEILING, SpeechAgc, TARGET_RMS};

    const RATE: u32 = 48_000;
    const FRAME: usize = 960;

    fn rms(samples: &[f32]) -> f32 {
        let sum: f64 = samples
            .iter()
            .map(|&sample| f64::from(sample) * f64::from(sample))
            .sum();
        (sum / samples.len() as f64).sqrt() as f32
    }

    fn fill_sine(frame: &mut [f32], frequency: f32, amplitude: f32, phase: &mut f64) {
        let step = std::f64::consts::TAU * f64::from(frequency) / f64::from(RATE);
        for sample in frame.iter_mut() {
            *sample = (phase.sin() as f32) * amplitude;
            *phase += step;
            if *phase >= std::f64::consts::TAU {
                *phase -= std::f64::consts::TAU;
            }
        }
    }

    fn high_pass_tone_gain(frequency: f32, amplitude: f32) -> f32 {
        let mut filter = HighPassFilter::new(RATE);
        let mut phase = 0.0;
        let mut frame = [0.0_f32; FRAME];
        let mut measurement = 0.0_f64;
        let mut count = 0usize;
        for index in 0..50 {
            fill_sine(&mut frame, frequency, amplitude, &mut phase);
            filter.process(&mut frame);
            if index >= 5 {
                measurement += frame
                    .iter()
                    .map(|&sample| f64::from(sample) * f64::from(sample))
                    .sum::<f64>();
                count += FRAME;
            }
        }
        ((measurement / count as f64).sqrt() / f64::from(amplitude / std::f32::consts::SQRT_2))
            as f32
    }

    fn run_speech_tone(
        agc: &mut SpeechAgc,
        frequency: f32,
        amplitude: f32,
        frames: usize,
    ) -> ([f32; FRAME], f32) {
        let mut phase = 0.0;
        let mut frame = [0.0_f32; FRAME];
        let mut peak = 0.0_f32;
        for _ in 0..frames {
            fill_sine(&mut frame, frequency, amplitude, &mut phase);
            agc.process(&mut frame, true);
            peak = frame.iter().fold(peak, |max, sample| max.max(sample.abs()));
        }
        (frame, peak)
    }

    #[test]
    fn high_pass_removes_dc() {
        let mut filter = HighPassFilter::new(RATE);
        let mut frame = [1.0_f32; FRAME];
        let mut tail = 0.0_f32;
        for index in 0..20 {
            frame.fill(1.0);
            filter.process(&mut frame);
            if index >= 10 {
                tail = tail.max(
                    frame
                        .iter()
                        .fold(0.0_f32, |max, sample| max.max(sample.abs())),
                );
            }
        }
        assert!(tail < 1e-5, "DC residual too high: {tail}");
    }

    #[test]
    fn high_pass_attenuates_rumble_and_preserves_speech() {
        let rumble = high_pass_tone_gain(40.0, 0.5);
        let speech_300 = high_pass_tone_gain(300.0, 0.5);
        let speech_1000 = high_pass_tone_gain(1000.0, 0.5);
        assert!(rumble < 0.3, "40 Hz gain too high: {rumble}");
        assert!(
            (0.98..=1.02).contains(&speech_300),
            "300 Hz gain out of range: {speech_300}"
        );
        assert!(
            (0.99..=1.01).contains(&speech_1000),
            "1 kHz gain out of range: {speech_1000}"
        );
    }

    #[test]
    fn raises_quiet_speech_toward_target() {
        let mut agc = SpeechAgc::new(RATE);
        let input_amplitude = 0.02;
        let (frame, _) = run_speech_tone(&mut agc, 300.0, input_amplitude, 300);
        let output_rms = rms(&frame);
        let input_rms = input_amplitude / std::f32::consts::SQRT_2;
        assert!(output_rms > input_rms * 2.0);
        assert!(
            (output_rms - TARGET_RMS).abs() < TARGET_RMS * 0.1,
            "quiet speech rms {output_rms} did not approach target {TARGET_RMS}"
        );
    }

    #[test]
    fn max_gain_is_bounded() {
        let mut agc = SpeechAgc::new(RATE);
        let amplitude = 0.005;
        let (frame, _) = run_speech_tone(&mut agc, 1000.0, amplitude, 300);
        let input_rms = amplitude / std::f32::consts::SQRT_2;
        assert!(input_rms > GATE_RMS);
        let output_rms = rms(&frame);
        assert!(output_rms > input_rms * 5.0);
        assert!(
            output_rms <= input_rms * MAX_GAIN * 1.01,
            "gain exceeded maximum: input {input_rms}, output {output_rms}"
        );
    }

    #[test]
    fn reduces_loud_speech_without_clipping() {
        let mut agc = SpeechAgc::new(RATE);
        let amplitude = 0.95;
        let mut phase = 0.0;
        let mut frame = [0.0_f32; FRAME];
        let mut peak = 0.0_f32;
        for _ in 0..200 {
            fill_sine(&mut frame, 300.0, amplitude, &mut phase);
            agc.process(&mut frame, true);
            for &sample in &frame {
                assert!(sample.is_finite());
                peak = peak.max(sample.abs());
            }
        }
        assert!(peak <= OUTPUT_CEILING + 1e-4, "clipping peak: {peak}");
        let final_rms = rms(&frame);
        let input_rms = amplitude / std::f32::consts::SQRT_2;
        assert!(final_rms < input_rms * 0.25);
        assert!(
            (final_rms - TARGET_RMS).abs() < TARGET_RMS * 0.1,
            "loud speech rms {final_rms} did not approach target {TARGET_RMS}"
        );
    }

    #[test]
    fn ignores_noise_below_gate_even_after_gain_is_raised() {
        let mut agc = SpeechAgc::new(RATE);
        let _ = run_speech_tone(&mut agc, 300.0, 0.02, 200);

        let mut phase = 0.0;
        let mut noise = [0.0_f32; FRAME];
        for _ in 0..20 {
            fill_sine(&mut noise, 1000.0, 0.002, &mut phase);
            assert!(rms(&noise) < GATE_RMS);
            let original = noise;
            agc.process(&mut noise, true);
            assert_eq!(noise, original);
        }
    }

    #[test]
    fn brief_gap_holds_gain_without_pumping() {
        let mut agc = SpeechAgc::new(RATE);
        let mut phase = 0.0;
        let mut before = [0.0_f32; FRAME];
        for _ in 0..200 {
            fill_sine(&mut before, 300.0, 0.02, &mut phase);
            agc.process(&mut before, true);
        }
        let before_rms = rms(&before);

        for _ in 0..2 {
            let mut gap = [0.0_f32; FRAME];
            agc.process(&mut gap, false);
            assert!(gap.iter().all(|&sample| sample == 0.0));
        }

        let mut after = [0.0_f32; FRAME];
        fill_sine(&mut after, 300.0, 0.02, &mut phase);
        agc.process(&mut after, true);
        let after_rms = rms(&after);
        assert!(
            (after_rms - before_rms).abs() < before_rms * 0.05,
            "gain pumped across gap: {before_rms} -> {after_rms}"
        );
    }

    #[test]
    fn stays_finite_on_silence_sweeps_and_non_finite_input() {
        let mut agc = SpeechAgc::new(RATE);

        let mut silence = [0.0_f32; FRAME];
        agc.process(&mut silence, true);
        agc.process(&mut silence, false);
        assert!(silence.iter().all(|&sample| sample == 0.0));

        let mut phase = 0.0;
        for index in 0..100 {
            let frequency = 20.0 * 1000.0_f32.powf(index as f32 / 99.0);
            let mut frame = [0.0_f32; FRAME];
            fill_sine(&mut frame, frequency, 1.0, &mut phase);
            agc.process(&mut frame, true);
            for sample in frame {
                assert!(sample.is_finite());
                assert!(sample.abs() <= OUTPUT_CEILING + 1e-4);
            }
        }

        let mut hostile = [0.25_f32; FRAME];
        hostile[0] = f32::NAN;
        hostile[1] = f32::INFINITY;
        hostile[2] = f32::NEG_INFINITY;
        hostile[3] = f32::MAX;
        hostile[4] = -f32::MAX;
        agc.process(&mut hostile, true);
        for sample in hostile {
            assert!(sample.is_finite());
            assert!(sample.abs() <= OUTPUT_CEILING + 1e-4);
        }

        let mut filter = HighPassFilter::new(RATE);
        let mut hostile = [0.25_f32; FRAME];
        hostile[0] = f32::NAN;
        hostile[1] = f32::INFINITY;
        hostile[2] = f32::NEG_INFINITY;
        hostile[3] = f32::MAX;
        hostile[4] = -f32::MAX;
        filter.process(&mut hostile);
        assert!(hostile.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn reset_restores_initial_state() {
        let mut agc = SpeechAgc::new(RATE);
        let _ = run_speech_tone(&mut agc, 300.0, 0.02, 200);
        agc.reset();
        let mut frame = [0.0_f32; FRAME];
        let mut fresh = [0.0_f32; FRAME];
        fill_sine(&mut frame, 300.0, 0.02, &mut 0.0);
        fill_sine(&mut fresh, 300.0, 0.02, &mut 0.0);
        agc.process(&mut frame, true);
        SpeechAgc::new(RATE).process(&mut fresh, true);
        assert_eq!(frame, fresh);

        let mut filter = HighPassFilter::new(RATE);
        let mut dc = [1.0_f32; FRAME];
        filter.process(&mut dc);
        filter.reset();
        let mut frame = [0.0_f32; FRAME];
        let mut fresh = [0.0_f32; FRAME];
        fill_sine(&mut frame, 300.0, 0.5, &mut 0.0);
        fill_sine(&mut fresh, 300.0, 0.5, &mut 0.0);
        filter.process(&mut frame);
        HighPassFilter::new(RATE).process(&mut fresh);
        assert_eq!(frame, fresh);
    }
}
