use nnnoiseless::DenoiseState;

pub(super) const PERIOD: usize = DenoiseState::FRAME_SIZE;
const SCALE: f32 = 32768.0;

pub(super) struct Suppressor(Box<DenoiseState<'static>>);

impl Suppressor {
    pub(super) fn new() -> Self {
        Self(DenoiseState::new())
    }

    pub(super) fn process(&mut self, chunk: &mut [f32]) {
        let mut input = [0.0; PERIOD];
        for (scaled, &sample) in input.iter_mut().zip(chunk.iter()) {
            *scaled = (sample * SCALE).clamp(-SCALE, SCALE - 1.0);
        }
        self.0.process_frame(chunk, &input);
        for sample in chunk {
            *sample = (*sample / SCALE).clamp(-1.0, 1.0);
        }
    }
}

pub(super) struct LiveSuppression {
    pending: [f32; PERIOD],
    suppressor: Option<Suppressor>,
}

impl Default for LiveSuppression {
    fn default() -> Self {
        Self {
            pending: [0.0; PERIOD],
            suppressor: None,
        }
    }
}

impl LiveSuppression {
    pub(super) fn process(&mut self, chunk: &mut [f32; PERIOD], enabled: bool) {
        // Match RNNoise's one-period lookahead even on bypass so a live toggle
        // never repeats or skips microphone samples.
        let raw = std::mem::replace(&mut self.pending, *chunk);
        let was_enabled = self.suppressor.is_some();
        if enabled && !was_enabled {
            let mut priming = raw;
            let mut suppressor = Suppressor::new();
            suppressor.process(&mut priming);
            self.suppressor = Some(suppressor);
        }
        if let Some(suppressor) = &mut self.suppressor {
            suppressor.process(chunk);
            if enabled != was_enabled {
                for (index, (sample, dry)) in chunk.iter_mut().zip(raw).enumerate() {
                    let progress = index as f32 / (PERIOD - 1) as f32;
                    let wet = if enabled { progress } else { 1.0 - progress };
                    *sample = dry + (*sample - dry) * wet;
                }
            }
        } else {
            *chunk = raw;
        }
        if !enabled {
            self.suppressor = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{LiveSuppression, PERIOD, Suppressor};

    #[test]
    fn live_switches_keep_the_previous_period_and_crossfade() {
        let mut live = LiveSuppression::default();
        let mut dry = [0.1; PERIOD];
        live.process(&mut dry, false);
        assert_eq!(dry, [0.0; PERIOD]);

        let mut enabling = [0.2; PERIOD];
        live.process(&mut enabling, true);
        assert_eq!(enabling[0], 0.1);

        let mut disabling = [0.3; PERIOD];
        live.process(&mut disabling, false);
        assert_eq!(disabling[PERIOD - 1], 0.2);

        let mut dry_again = [0.4; PERIOD];
        live.process(&mut dry_again, false);
        assert_eq!(dry_again, [0.3; PERIOD]);
    }

    #[test]
    fn suppresses_steady_noise() {
        let mut processor = Suppressor::new();
        let mut raw_energy = 0.0;
        let mut filtered_energy = 0.0;
        let mut rng = 1_u32;
        for period in 0..100 {
            let mut chunk: [f32; PERIOD] = std::array::from_fn(|offset| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let seconds = (period * PERIOD + offset) as f32 / 48_000.0;
                0.03 * (60.0 * std::f32::consts::TAU * seconds).sin()
                    + 0.01 * (rng as i32 as f32 / i32::MAX as f32)
            });
            if period >= 50 {
                raw_energy += chunk.iter().map(|x| x * x).sum::<f32>();
            }
            processor.process(&mut chunk);
            if period >= 50 {
                filtered_energy += chunk.iter().map(|x| x * x).sum::<f32>();
            }
        }
        assert!(
            filtered_energy < raw_energy * 0.5,
            "{filtered_energy} vs {raw_energy}"
        );
    }
}
