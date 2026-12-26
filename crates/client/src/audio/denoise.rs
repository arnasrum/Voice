use std::collections::VecDeque;
use std::sync::mpsc;
use std::thread;

use deep_filter_rt::tract::DfTract;
use ndarray::{Array2, ArrayView1};
use nnnoiseless::DenoiseState;

use super::{NoiseSuppressionModel, SuppressionMode};

pub(super) const PERIOD: usize = DenoiseState::FRAME_SIZE;
/// Longest model lookahead, in 10 ms frames: DeepFilterNet3's 30 ms delay.
const DELAY_FRAMES: usize = 3;
/// Frames a fresh model runs before its output replaces the previous source,
/// so quiet speech is not processed by a cold model.
const WARMUP_FRAMES: usize = 25;
const SCALE: f32 = 32768.0;

/// Builds fresh DeepFilterNet3 instances off the audio thread. Building the
/// model takes ~60 ms, which would glitch a live call, and clones share mutable
/// model buffers, so each activation needs its own separately built instance.
struct Warmer {
    requests: mpsc::Sender<()>,
    ready: mpsc::Receiver<Suppressor>,
    outstanding: bool,
}

impl Warmer {
    fn new() -> Self {
        let (requests, request_rx) = mpsc::channel::<()>();
        let (ready_tx, ready) = mpsc::channel();
        let _ = thread::Builder::new()
            .name("voice-denoise-warm".into())
            .spawn(move || {
                while request_rx.recv().is_ok() {
                    let suppressor = Suppressor::new(NoiseSuppressionModel::Enhanced);
                    if ready_tx.send(suppressor).is_err() {
                        break;
                    }
                }
            });
        Self {
            requests,
            ready,
            outstanding: false,
        }
    }

    fn request(&mut self) {
        if !self.outstanding && self.requests.send(()).is_ok() {
            self.outstanding = true;
        }
    }

    fn take_ready(&mut self) -> Option<Suppressor> {
        match self.ready.try_recv() {
            Ok(suppressor) => {
                self.outstanding = false;
                Some(suppressor)
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.outstanding = false;
                None
            }
            Err(mpsc::TryRecvError::Empty) => None,
        }
    }
}

fn new_kind(model: NoiseSuppressionModel) -> Kind {
    match model {
        NoiseSuppressionModel::Standard => Kind::Standard(DenoiseState::new()),
        NoiseSuppressionModel::Enhanced => Kind::Enhanced(Enhanced::new(DfTract::default())),
    }
}

enum Kind {
    Standard(Box<DenoiseState<'static>>),
    Enhanced(Enhanced),
}

struct Enhanced {
    model: DfTract,
    input: Array2<f32>,
    output: Array2<f32>,
}

impl Enhanced {
    fn new(model: DfTract) -> Self {
        assert_eq!(model.sr, 48_000);
        assert_eq!(model.hop_size, PERIOD);
        assert_eq!(model.ch, 1);
        assert_eq!(model.delay(), DELAY_FRAMES * PERIOD);
        Self {
            model,
            input: Array2::zeros((1, PERIOD)),
            output: Array2::zeros((1, PERIOD)),
        }
    }

    fn process(&mut self, chunk: &mut [f32; PERIOD]) -> bool {
        self.input.row_mut(0).assign(&ArrayView1::from(&*chunk));
        // DeepFilterNet3 needs denormals flushed to zero to stay finite across
        // long sessions; the guard restores this thread's floating-point flags.
        let processed = unsafe {
            no_denormals::no_denormals(|| {
                self.model
                    .process(self.input.view(), self.output.view_mut())
            })
        };
        match processed {
            Ok(_) => {
                chunk.copy_from_slice(self.output.row(0).as_slice().unwrap());
                true
            }
            Err(error) => {
                log::warn!("DeepFilterNet3 failed to process a frame: {error}");
                false
            }
        }
    }
}

pub(super) struct Suppressor {
    kind: Kind,
    delay: usize,
    pending: VecDeque<[f32; PERIOD]>,
}

impl Suppressor {
    pub(super) fn new(model: NoiseSuppressionModel) -> Self {
        let kind = new_kind(model);
        let delay = match &kind {
            Kind::Standard(_) => 1,
            Kind::Enhanced(enhanced) => enhanced.model.delay() / PERIOD,
        };
        debug_assert!(delay <= DELAY_FRAMES);
        Self {
            kind,
            delay,
            pending: VecDeque::with_capacity(DELAY_FRAMES),
        }
    }

    pub(super) fn model(&self) -> NoiseSuppressionModel {
        match self.kind {
            Kind::Standard(_) => NoiseSuppressionModel::Standard,
            Kind::Enhanced(_) => NoiseSuppressionModel::Enhanced,
        }
    }

    pub(super) fn delay_frames(&self) -> usize {
        self.delay
    }

    /// Runs one input frame; `chunk` becomes the model's delayed output frame.
    pub(super) fn run(&mut self, chunk: &mut [f32; PERIOD]) -> bool {
        match &mut self.kind {
            Kind::Standard(state) => {
                let mut input = [0.0; PERIOD];
                for (scaled, &sample) in input.iter_mut().zip(chunk.iter()) {
                    *scaled = (sample * SCALE).clamp(-SCALE, SCALE - 1.0);
                }
                state.process_frame(chunk, &input);
                for sample in chunk {
                    *sample = (*sample / SCALE).clamp(-1.0, 1.0);
                }
                true
            }
            Kind::Enhanced(enhanced) => enhanced.process(chunk),
        }
    }

    /// Processes one frame and returns the enhanced frame aligned with the
    /// shared three-frame dry delay once the output queue is filled.
    pub(super) fn step(&mut self, chunk: &mut [f32; PERIOD]) -> Result<Option<[f32; PERIOD]>, ()> {
        if !self.run(chunk) {
            return Err(());
        }
        self.pending.push_back(*chunk);
        if self.pending.len() > DELAY_FRAMES - self.delay {
            Ok(self.pending.pop_front())
        } else {
            Ok(None)
        }
    }
}

fn crossfade(from: &[f32; PERIOD], to: &[f32; PERIOD]) -> [f32; PERIOD] {
    std::array::from_fn(|index| {
        let progress = index as f32 / (PERIOD - 1) as f32;
        from[index] + (to[index] - from[index]) * progress
    })
}

struct Warming {
    next: Suppressor,
    remaining: usize,
}

pub(super) struct LiveSuppression {
    history: [[f32; PERIOD]; DELAY_FRAMES],
    suppressor: Option<Suppressor>,
    warming: Option<Warming>,
    spare: Option<Suppressor>,
    warmer: Option<Warmer>,
    /// Whether the outgoing stream currently carries the shared three-frame
    /// suppression lookahead. Off is zero-latency until a model activates.
    delayed: bool,
}

impl Default for LiveSuppression {
    fn default() -> Self {
        Self {
            history: [[0.0; PERIOD]; DELAY_FRAMES],
            suppressor: None,
            warming: None,
            spare: None,
            warmer: None,
            delayed: false,
        }
    }
}

impl LiveSuppression {
    fn pull_ready(&mut self) {
        let Some(warmer) = &mut self.warmer else {
            return;
        };
        let Some(suppressor) = warmer.take_ready() else {
            return;
        };
        if self.spare.is_none() {
            self.spare = Some(suppressor);
        }
    }

    fn request_enhanced(&mut self) {
        if self.spare.is_some() {
            return;
        }
        let warmer = self.warmer.get_or_insert_with(Warmer::new);
        warmer.request();
    }

    fn step_active(&mut self, input: [f32; PERIOD]) -> Option<[f32; PERIOD]> {
        let suppressor = self.suppressor.as_mut()?;
        let mut frame = input;
        match suppressor.step(&mut frame) {
            Ok(wet) => wet,
            Err(()) => {
                self.suppressor = None;
                None
            }
        }
    }

    fn advance_transition(
        &mut self,
        model: NoiseSuppressionModel,
        input: [f32; PERIOD],
        dry: [f32; PERIOD],
    ) -> [f32; PERIOD] {
        if self
            .warming
            .as_ref()
            .is_none_or(|warming| warming.next.model() != model)
        {
            self.warming = None;
            let fresh = match model {
                NoiseSuppressionModel::Standard => Some(Suppressor::new(model)),
                NoiseSuppressionModel::Enhanced => self.spare.take(),
            };
            if let Some(next) = fresh {
                self.warming = Some(Warming {
                    next,
                    remaining: WARMUP_FRAMES,
                });
            } else {
                self.request_enhanced();
                return if self.delayed {
                    self.step_active(input).unwrap_or(dry)
                } else {
                    input
                };
            }
        }
        // Introduces the model's lookahead once when leaving Off, fading from
        // the live sample to the aligned dry stream over one frame.
        let adjusted = if self.delayed {
            None
        } else {
            self.delayed = true;
            Some(crossfade(&input, &dry))
        };
        let old = self.step_active(input).unwrap_or(dry);
        let warming = self.warming.as_mut().expect("warming model");
        let mut frame = input;
        match warming.next.step(&mut frame) {
            Err(()) => {
                self.warming = None;
                adjusted.unwrap_or(old)
            }
            Ok(wet) => {
                warming.remaining = warming.remaining.saturating_sub(1);
                if warming.remaining != 0 {
                    return adjusted.unwrap_or(old);
                }
                let Some(wet) = wet else {
                    return adjusted.unwrap_or(old);
                };
                self.suppressor = self.warming.take().map(|warming| warming.next);
                if model == NoiseSuppressionModel::Enhanced {
                    self.request_enhanced();
                }
                crossfade(&old, &wet)
            }
        }
    }

    pub(super) fn process(&mut self, chunk: &mut [f32; PERIOD], mode: SuppressionMode) {
        self.pull_ready();
        let input = *chunk;
        let dry = self.history[0];
        let out = match mode.model() {
            Some(model) if self.suppressor.as_ref().is_some_and(|s| s.model() == model) => {
                self.warming = None;
                self.delayed = true;
                self.step_active(input).unwrap_or(dry)
            }
            Some(model) => self.advance_transition(model, input, dry),
            None => {
                self.warming = None;
                let out = if self.delayed {
                    // Drops back to zero lookahead by fading from the aligned
                    // delayed output to the current live sample over one frame.
                    let previous = self.step_active(input).unwrap_or(dry);
                    self.delayed = false;
                    crossfade(&previous, &input)
                } else {
                    input
                };
                self.suppressor = None;
                out
            }
        };
        *chunk = out;
        self.history.rotate_left(1);
        self.history[DELAY_FRAMES - 1] = input;
    }
}

#[cfg(test)]
mod tests {
    use super::{DELAY_FRAMES, LiveSuppression, PERIOD, Suppressor, WARMUP_FRAMES, crossfade};
    use crate::audio::{NoiseSuppressionModel, SuppressionMode};

    fn mode(model: NoiseSuppressionModel) -> SuppressionMode {
        SuppressionMode::from_settings(true, model)
    }

    fn noise_chunk(rng: &mut u32) -> [f32; PERIOD] {
        std::array::from_fn(|_| {
            *rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
            0.01 * (*rng as i32 as f32 / i32::MAX as f32)
        })
    }

    fn energy(chunk: &[f32; PERIOD]) -> f32 {
        chunk.iter().map(|x| x * x).sum()
    }

    fn click_frame_at(frame: usize) -> bool {
        frame >= 10 && (frame % 15 == 0 || frame % 15 == 5)
    }

    #[test]
    fn off_path_has_zero_lookahead() {
        let mut live = LiveSuppression::default();
        for value in 0..10 {
            let input = [10.0 + value as f32; PERIOD];
            let mut chunk = input;
            live.process(&mut chunk, SuppressionMode::Off);
            assert_eq!(chunk, input);
        }
    }

    #[test]
    fn enabling_standard_from_off_has_bounded_latency_adjustment() {
        let mut live = LiveSuppression::default();
        for value in 0..DELAY_FRAMES {
            let input = [10.0 + value as f32; PERIOD];
            let mut chunk = input;
            live.process(&mut chunk, SuppressionMode::Off);
            assert_eq!(chunk, input);
        }

        // Leaving Off fades from the live sample to the aligned dry stream over
        // one frame instead of clicking or leaving a silent gap.
        let enable_value = 10.0 + DELAY_FRAMES as f32;
        let mut transition = [enable_value; PERIOD];
        live.process(&mut transition, mode(NoiseSuppressionModel::Standard));
        assert_eq!(transition[0], enable_value);
        assert_eq!(*transition.last().unwrap(), 10.0);
        assert!(
            transition.windows(2).all(|pair| pair[0] >= pair[1]),
            "transition should fade monotonically"
        );
        assert!(
            transition.windows(2).all(|pair| pair[0] - pair[1] < 0.01),
            "transition should not click"
        );

        // Warm-up continues the freshly delayed dry stream without skipping.
        for offset in 1..WARMUP_FRAMES - 1 {
            let input = [10.0 + (DELAY_FRAMES + offset) as f32; PERIOD];
            let mut chunk = input;
            live.process(&mut chunk, mode(NoiseSuppressionModel::Standard));
            assert_eq!(chunk, [10.0 + offset as f32; PERIOD]);
        }
        let mut activation = [10.0 + (DELAY_FRAMES + WARMUP_FRAMES - 1) as f32; PERIOD];
        live.process(&mut activation, mode(NoiseSuppressionModel::Standard));
        assert_eq!(activation[0], 10.0 + (WARMUP_FRAMES - 1) as f32);
        assert!(energy(&activation) > 0.0, "activation should not be silent");
    }

    #[test]
    fn disabling_standard_fades_to_live_input_then_is_zero_latency() {
        let mut disabling = LiveSuppression::default();
        let mut reference = LiveSuppression::default();
        let mut rng = 29_u32;
        for _ in 0..(WARMUP_FRAMES + 5) {
            let input = noise_chunk(&mut rng);
            let (mut left, mut right) = (input, input);
            disabling.process(&mut left, mode(NoiseSuppressionModel::Standard));
            reference.process(&mut right, mode(NoiseSuppressionModel::Standard));
            assert_eq!(left, right);
        }

        let input = noise_chunk(&mut rng);
        let mut disabling_out = input;
        let mut reference_out = input;
        disabling.process(&mut disabling_out, SuppressionMode::Off);
        reference.process(&mut reference_out, mode(NoiseSuppressionModel::Standard));
        assert_eq!(disabling_out, crossfade(&reference_out, &input));
        assert_eq!(disabling_out[0], reference_out[0]);
        assert_eq!(*disabling_out.last().unwrap(), input[PERIOD - 1]);
        assert!(energy(&disabling_out) > 0.0);

        let next = noise_chunk(&mut rng);
        let mut dry = next;
        disabling.process(&mut dry, SuppressionMode::Off);
        assert_eq!(dry, next);
    }

    #[test]
    fn enhanced_activation_warms_before_replacing_the_output() {
        let mut live = LiveSuppression::default();
        live.spare = Some(Suppressor::new(NoiseSuppressionModel::Enhanced));
        let mut rng = 17_u32;
        let inputs: Vec<[f32; PERIOD]> = (0..(WARMUP_FRAMES + 12))
            .map(|_| noise_chunk(&mut rng))
            .collect();
        for (frame, input) in inputs.iter().enumerate() {
            let mut chunk = *input;
            let raw = energy(&chunk);
            live.process(&mut chunk, mode(NoiseSuppressionModel::Enhanced));
            let out = energy(&chunk);
            if frame == 0 {
                assert_eq!(chunk, crossfade(input, &[0.0; PERIOD]));
            } else if frame < DELAY_FRAMES {
                assert_eq!(chunk, [0.0; PERIOD]);
            } else if frame < WARMUP_FRAMES - 1 {
                assert_eq!(chunk, inputs[frame - DELAY_FRAMES]);
            } else if frame == WARMUP_FRAMES - 1 {
                assert_eq!(chunk[0], inputs[frame - DELAY_FRAMES][0]);
                assert!(out > 0.0, "activation should not be silent");
            } else if frame > WARMUP_FRAMES {
                assert!(
                    out < raw * 0.1,
                    "frame {frame} should be suppressed: {out} vs {raw}"
                );
            }
        }
        for value in [100.0, 101.0, 102.0] {
            let mut chunk = [value; PERIOD];
            live.process(&mut chunk, mode(NoiseSuppressionModel::Enhanced));
        }
        let mut disabling = [103.0; PERIOD];
        live.process(&mut disabling, SuppressionMode::Off);
        assert_eq!(*disabling.last().unwrap(), 103.0);
        let mut dry_again = [104.0; PERIOD];
        live.process(&mut dry_again, SuppressionMode::Off);
        assert_eq!(dry_again, [104.0; PERIOD]);
    }

    #[test]
    fn switching_to_enhanced_crossfades_from_the_previous_output() {
        let mut switched = LiveSuppression::default();
        let mut reference = LiveSuppression::default();
        switched.spare = Some(Suppressor::new(NoiseSuppressionModel::Enhanced));
        let mut rng = 41_u32;
        let switch_at = WARMUP_FRAMES + 5;
        let mut discontinuity = None;
        for frame in 0..(switch_at + WARMUP_FRAMES + 5) {
            let chunk = noise_chunk(&mut rng);
            let selected = if frame < switch_at {
                NoiseSuppressionModel::Standard
            } else {
                NoiseSuppressionModel::Enhanced
            };
            let (mut left, mut right) = (chunk, chunk);
            switched.process(&mut left, mode(selected));
            reference.process(&mut right, mode(NoiseSuppressionModel::Standard));
            if frame >= switch_at && discontinuity.is_none() && left != right {
                discontinuity = Some((frame, left[0], right[0]));
            }
        }
        let (frame, left, right) = discontinuity.expect("Enhanced never took over");
        assert_eq!(
            frame,
            switch_at + WARMUP_FRAMES - 1,
            "Enhanced should take over after its warm-up"
        );
        assert_eq!(left, right, "switch discontinuity at frame {frame}");
        assert!(left.abs() > 0.0, "switch should not be silent");
    }

    #[test]
    fn switching_to_standard_crossfades_from_the_previous_output() {
        let mut switched = LiveSuppression::default();
        let mut reference = LiveSuppression::default();
        switched.spare = Some(Suppressor::new(NoiseSuppressionModel::Enhanced));
        reference.spare = Some(Suppressor::new(NoiseSuppressionModel::Enhanced));
        let mut rng = 61_u32;
        let switch_at = WARMUP_FRAMES + 5;
        let activation = switch_at + WARMUP_FRAMES - 1;
        for frame in 0..(activation + 6) {
            let chunk = noise_chunk(&mut rng);
            let selected = if frame < switch_at {
                NoiseSuppressionModel::Enhanced
            } else {
                NoiseSuppressionModel::Standard
            };
            let (mut left, mut right) = (chunk, chunk);
            switched.process(&mut left, mode(selected));
            reference.process(&mut right, mode(NoiseSuppressionModel::Enhanced));
            if frame < activation {
                assert_eq!(left, right, "unexpected switch at frame {frame}");
            } else if frame == activation {
                assert_eq!(
                    left[0], right[0],
                    "switch should start from previous output"
                );
                assert!(energy(&left) > 0.0, "switch should not be silent");
            } else if frame > activation {
                assert_ne!(left, right, "Standard never took over");
            }
        }
    }

    #[test]
    fn suppresses_steady_noise() {
        let mut processor = Suppressor::new(NoiseSuppressionModel::Standard);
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
            processor.run(&mut chunk);
            if period >= 50 {
                filtered_energy += chunk.iter().map(|x| x * x).sum::<f32>();
            }
        }
        assert!(
            filtered_energy < raw_energy * 0.5,
            "{filtered_energy} vs {raw_energy}"
        );
    }

    #[test]
    fn live_activation_uses_a_warmed_enhanced_model() {
        let mut live = LiveSuppression::default();
        let mut rng = 17_u32;
        let mut activated = false;
        for frame in 0..1000 {
            let mut chunk: [f32; PERIOD] = std::array::from_fn(|_| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                0.01 * (rng as i32 as f32 / i32::MAX as f32)
            });
            let raw: f32 = chunk.iter().map(|x| x * x).sum();
            live.process(&mut chunk, mode(NoiseSuppressionModel::Enhanced));
            let out: f32 = chunk.iter().map(|x| x * x).sum();
            if frame >= 10 && out < raw * 0.1 {
                activated = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(activated, "Enhanced never became active");
    }

    #[test]
    fn enhanced_suppresses_steady_and_transient_noise() {
        let mut processor = Suppressor::new(NoiseSuppressionModel::Enhanced);
        let mut rng = 11_u32;
        let mut raw_steady = 0.0;
        let mut filtered_steady = 0.0;
        for frame in 0..100 {
            let mut chunk: [f32; PERIOD] = std::array::from_fn(|_| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                0.01 * (rng as i32 as f32 / i32::MAX as f32)
            });
            if frame >= 50 {
                raw_steady += chunk.iter().map(|x| x * x).sum::<f32>();
            }
            processor.run(&mut chunk);
            if frame >= 50 {
                filtered_steady += chunk.iter().map(|x| x * x).sum::<f32>();
            }
        }
        assert!(
            filtered_steady < raw_steady * 0.1,
            "steady {filtered_steady} vs {raw_steady}"
        );

        let mut processor = Suppressor::new(NoiseSuppressionModel::Enhanced);
        let mut raw_clicks = 0.0;
        let mut filtered_clicks = 0.0;
        for frame in 0..120 {
            let mut chunk = [0.0; PERIOD];
            if frame >= 10 && frame % 15 == 0 {
                chunk[200] = 0.7;
            } else if frame >= 10 && frame % 15 == 5 {
                for (index, sample) in chunk[200..210].iter_mut().enumerate() {
                    rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                    *sample =
                        0.5 * (rng as i32 as f32 / i32::MAX as f32) * (1.0 - index as f32 / 10.0);
                }
            }
            let click_frame = frame >= 10 && (frame % 15 == 0 || frame % 15 == 5);
            if frame >= 50 && click_frame {
                raw_clicks += chunk.iter().map(|x| x * x).sum::<f32>();
            }
            processor.run(&mut chunk);
            // run() returns the output for the input DELAY_FRAMES earlier.
            let source = frame as isize - DELAY_FRAMES as isize;
            if source >= 50 && click_frame_at(source as usize) {
                filtered_clicks += chunk.iter().map(|x| x * x).sum::<f32>();
            }
        }
        assert!(
            filtered_clicks < raw_clicks * 0.1,
            "clicks {filtered_clicks} vs {raw_clicks}"
        );
    }

    #[test]
    fn enhanced_preserves_quiet_speech_like_signal() {
        let mut processor = Suppressor::new(NoiseSuppressionModel::Enhanced);
        let mut rng = 23_u32;
        let frames = 120;
        let mut input = Vec::with_capacity(frames * PERIOD);
        let mut output = Vec::with_capacity(frames * PERIOD);
        for frame in 0..frames {
            let mut chunk: [f32; PERIOD] = std::array::from_fn(|offset| {
                rng = rng.wrapping_mul(1664525).wrapping_add(1013904223);
                let noise = 0.005 * (rng as i32 as f32 / i32::MAX as f32);
                let t = (frame * PERIOD + offset) as f32 / 48_000.0;
                if (frame / 40) % 2 == 0 {
                    let mut speech = 0.0;
                    for harmonic in 1..=8 {
                        let frequency = 150.0 * harmonic as f32;
                        speech += (frequency * t * std::f32::consts::TAU).sin() / harmonic as f32;
                    }
                    speech *= 0.04 * (0.5 + 0.5 * (4.0 * t * std::f32::consts::TAU).sin()) / 3.0;
                    speech + noise
                } else {
                    noise
                }
            });
            input.extend_from_slice(&chunk);
            processor.run(&mut chunk);
            output.extend_from_slice(&chunk);
        }
        let start = 83 * PERIOD;
        let end = 111 * PERIOD;
        let reference = &input[start..end];
        let enhanced = &output[start + 3 * PERIOD..end + 3 * PERIOD];
        let energy = |signal: &[f32]| signal.iter().map(|x| x * x).sum::<f32>();
        let ratio = (energy(enhanced) / energy(reference)).sqrt();
        let dot: f32 = reference.iter().zip(enhanced).map(|(a, b)| a * b).sum();
        let correlation = dot / (energy(reference) * energy(enhanced)).sqrt();
        assert!(
            (0.5..=1.05).contains(&ratio),
            "speech ratio {ratio} ({})",
            energy(enhanced) / energy(reference)
        );
        assert!(correlation > 0.5, "speech correlation {correlation}");
    }
}
