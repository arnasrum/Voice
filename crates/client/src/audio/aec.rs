//! Local acoustic echo cancellation using the mixed playback signal as the
//! reference.
//!
//! Delay is acquired with a coarse normalized cross-correlation, then tracked
//! locally against a cached estimate with a bounded periodic reacquire. A
//! scalar NLMS filter covers ~40 ms of room tail after the estimated delay.
//! Prediction coherence and residual energy limit adaptation and suppression
//! when both people speak.
//!
//! Limits: delays beyond 0.5 s are not searched, the scalar filter models
//! ~40 ms of room tail, and residual echo beyond that relies on a conservative
//! single-band suppressor that backs off when near speech is detected.

use std::time::{Duration, Instant};

use super::{FRAME_SAMPLES, OPUS_RATE};

/// Covers ~40 ms of early room reflections after the acquired delay.
const TAPS: usize = 2048;
/// Room tail can misalign the correlation peak slightly later than direct.
const POST_TAPS: usize = 96;
const MIN_DELAY: usize = POST_TAPS;
const MAX_DELAY: usize = OPUS_RATE as usize / 2;
const DECIM: usize = 16;
const COARSE_SAMPLES: usize = FRAME_SAMPLES / DECIM;
const SEARCH_FRAMES: usize = 3;
// Delay range (0.5 s) plus a frame and the filter span fit in the ring.
const RING: usize = 32_768;
const COARSE_RING: usize = RING / DECIM;
const REF_AGE: Duration = Duration::from_millis(120);
const MU: f32 = 0.35;
const MU_NEAR: f32 = 0.03;
const ACQUIRE_CORR2: f32 = 0.05;
const TRACK_CORR2: f32 = 0.04;
const SUSPECT_CORR2: f32 = 0.025;
const TRACK_RADIUS: usize = 12;
const ACQUIRE_COOLDOWN: u64 = 2;
const SUSPECT_COOLDOWN: u64 = 4;
const REACQUIRE_FRAMES: u64 = 25;
const WARM_FRAMES: u32 = 8;
const MAX_REF_SILENCE_FRAMES: u32 = 30;
const SUPPRESS_NEAR_COHERENCE: f32 = 0.98;
const SUPPRESS_NEAR_RESIDUAL: f32 = 0.02;
const SUPPRESS_NEAR_TARGET: f32 = 0.9;
const ADAPT_ECHO_CORR2: f32 = 0.025;
const RES_MAX: f32 = 0.75;
const MIN_SUPPRESS: f32 = 0.25;
// Close slowly to avoid pumping on echo-only audio; reopen quickly so
// double-talk near speech is not held down by a previous suppressor frame.
const SUPPRESS_CLOSE: f32 = 0.0008;
const SUPPRESS_OPEN: f32 = 0.004;

pub(super) struct EchoCanceller {
    ring: Vec<f32>,
    coarse: Vec<f32>,
    mic_coarse: [[f32; COARSE_SAMPLES]; SEARCH_FRAMES],
    mic_coarse_next: usize,
    mic_coarse_len: usize,
    window: Vec<f32>,
    written: u64,
    last_push: Option<Instant>,
    last_capture_reference_end: Option<u64>,
    delay: Option<usize>,
    relock_candidate: Option<usize>,
    taps: Vec<f32>,
    frames: u64,
    last_full_search: u64,
    full_searches: u64,
    frames_locked: u32,
    suppress_gain: f32,
    silent_ref_frames: u32,
    prefix: Vec<f64>,
}

impl EchoCanceller {
    pub(super) fn new() -> Self {
        Self {
            ring: vec![0.0; RING],
            coarse: vec![0.0; COARSE_RING],
            mic_coarse: [[0.0; COARSE_SAMPLES]; SEARCH_FRAMES],
            mic_coarse_next: 0,
            mic_coarse_len: 0,
            window: vec![0.0; TAPS + FRAME_SAMPLES],
            written: 0,
            last_push: None,
            last_capture_reference_end: None,
            delay: None,
            relock_candidate: None,
            taps: vec![0.0; TAPS],
            frames: 0,
            last_full_search: 0,
            full_searches: 0,
            frames_locked: 0,
            suppress_gain: 1.0,
            silent_ref_frames: 0,
            prefix: vec![0.0; 4096],
        }
    }

    pub(super) fn push_reference(&mut self, frame: &[f32; FRAME_SAMPLES]) {
        self.push_reference_at(frame, Instant::now());
    }

    pub(super) fn push_reference_at(&mut self, frame: &[f32; FRAME_SAMPLES], now: Instant) {
        let mut clean = [0.0_f32; FRAME_SAMPLES];
        let mut energy = 0.0_f32;
        for (out, &raw) in clean.iter_mut().zip(frame.iter()) {
            *out = if raw.is_finite() { raw } else { 0.0 };
            energy += *out * *out;
        }
        let resumed = self
            .last_push
            .is_some_and(|last| now.duration_since(last) > REF_AGE);
        let start = self.written as usize % RING;
        if start + FRAME_SAMPLES <= RING {
            self.ring[start..start + FRAME_SAMPLES].copy_from_slice(&clean);
        } else {
            let first = RING - start;
            self.ring[start..].copy_from_slice(&clean[..first]);
            self.ring[..FRAME_SAMPLES - first].copy_from_slice(&clean[first..]);
        }
        let blocks = self.written / DECIM as u64;
        for (index, block) in clean.chunks_exact(DECIM).enumerate() {
            let average = block.iter().sum::<f32>() / DECIM as f32;
            self.coarse[(blocks as usize + index) % COARSE_RING] = average;
        }
        self.written += FRAME_SAMPLES as u64;
        self.last_push = Some(now);
        if energy / FRAME_SAMPLES as f32 > 1e-10 {
            self.silent_ref_frames = 0;
        } else {
            self.silent_ref_frames = self.silent_ref_frames.saturating_add(1);
            if self.silent_ref_frames >= 4 {
                self.suppress_gain = 1.0;
            }
        }
        if resumed {
            self.clear_alignment();
            self.clear_suppression();
        }
    }

    pub(super) fn suspend(&mut self) {
        self.written = 0;
        self.last_push = None;
        self.last_capture_reference_end = None;
        self.mic_coarse_len = 0;
        self.delay = None;
        self.reset_filter();
        self.frames = 0;
        self.last_full_search = 0;
        self.full_searches = 0;
        self.suppress_gain = 1.0;
        self.silent_ref_frames = 0;
    }

    fn get(&self, index: i64) -> f32 {
        if index < 0 || index >= self.written as i64 {
            return 0.0;
        }
        let index = index as u64;
        if self.written - index > RING as u64 {
            return 0.0;
        }
        self.ring[index as usize % RING]
    }

    fn get_coarse(&self, index: i64) -> f32 {
        let written = self.written / DECIM as u64;
        if index < 0 || index >= written as i64 {
            return 0.0;
        }
        let index = index as u64;
        if written - index > COARSE_RING as u64 {
            return 0.0;
        }
        self.coarse[index as usize % COARSE_RING]
    }

    fn record_coarse_mic(&mut self, frame: &[f32; FRAME_SAMPLES]) {
        for (output, block) in self.mic_coarse[self.mic_coarse_next]
            .iter_mut()
            .zip(frame.chunks_exact(DECIM))
        {
            *output = block.iter().sum::<f32>() / DECIM as f32;
        }
        self.mic_coarse_next = (self.mic_coarse_next + 1) % SEARCH_FRAMES;
        self.mic_coarse_len = (self.mic_coarse_len + 1).min(SEARCH_FRAMES);
    }

    /// Full-range coarse search followed by a fine search around its peak.
    fn search_delay(
        &self,
        frame: &[f32; FRAME_SAMPLES],
        mic_energy: f32,
        max_delay: usize,
    ) -> Option<(usize, f32)> {
        let written_blocks = self.written / DECIM as u64;
        let span = SEARCH_FRAMES * COARSE_SAMPLES;
        if written_blocks < span as u64 || self.mic_coarse_len < SEARCH_FRAMES {
            return None;
        }
        // Several consecutive mic frames disambiguate periodic vowel peaks
        // that look like a different room delay in one short frame.
        let coarse_base = written_blocks as i64 - span as i64;
        let (newer, older) = self.mic_coarse.split_at(self.mic_coarse_next);
        let mic = older.iter().chain(newer).flatten();
        let min_blocks = MIN_DELAY.div_ceil(DECIM);
        let max_blocks = max_delay / DECIM;
        if max_blocks < min_blocks {
            return None;
        }
        let mut best_block = None;
        let mut best_score = 0.0_f32;
        for delay_blocks in min_blocks..=max_blocks {
            let start = coarse_base - delay_blocks as i64;
            let mut dot = 0.0_f32;
            let mut reference_energy = 0.0_f32;
            for (index, &sample) in mic.clone().enumerate() {
                let reference = self.get_coarse(start + index as i64);
                dot += sample * reference;
                reference_energy += reference * reference;
            }
            if reference_energy > 1e-7 {
                let score = dot * dot / reference_energy;
                if score > best_score {
                    best_score = score;
                    best_block = Some(delay_blocks);
                }
            }
        }
        let center = best_block? * DECIM;
        let low = center.saturating_sub(2 * DECIM).max(MIN_DELAY);
        let high = (center + 2 * DECIM).min(max_delay);
        let mut best_delay = None;
        let mut best_fine = 0.0_f32;
        for delay in low..=high {
            let base = self.written as i64 - FRAME_SAMPLES as i64 - delay as i64;
            let mut dot = 0.0_f32;
            let mut reference_energy = 0.0_f32;
            for (index, &sample) in frame.iter().enumerate() {
                let reference = self.get(base + index as i64);
                dot += sample * reference;
                reference_energy += reference * reference;
            }
            if reference_energy > 1e-7 {
                let score = dot * dot / reference_energy;
                if score > best_fine {
                    best_fine = score;
                    best_delay = Some(delay);
                }
            }
        }
        let delay = best_delay?;
        let rho2 = if mic_energy > 1e-9 {
            (best_fine / mic_energy).clamp(0.0, 1.0)
        } else {
            0.0
        };
        Some((delay, rho2))
    }

    /// Correlation near the cached delay.
    fn track_delay(
        &self,
        frame: &[f32; FRAME_SAMPLES],
        mic_energy: f32,
        max_delay: usize,
    ) -> (usize, f32, f32, bool) {
        let current = self.delay.unwrap_or(MIN_DELAY);
        let low = current.saturating_sub(TRACK_RADIUS).max(MIN_DELAY);
        let high = (current + TRACK_RADIUS).min(max_delay).max(low);
        let mut best_delay = current;
        let mut best_rho = 0.0_f32;
        let mut current_rho = 0.0_f32;
        for delay in low..=high {
            let base = self.written as i64 - FRAME_SAMPLES as i64 - delay as i64;
            let mut dot = 0.0_f32;
            let mut reference_energy = 0.0_f32;
            for (index, &sample) in frame.iter().enumerate() {
                let reference = self.get(base + index as i64);
                dot += sample * reference;
                reference_energy += reference * reference;
            }
            if reference_energy > 1e-7 {
                let score = dot * dot / reference_energy;
                let rho = if mic_energy > 1e-9 {
                    (score / mic_energy).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                if delay == current {
                    current_rho = rho;
                }
                if rho > best_rho {
                    best_rho = rho;
                    best_delay = delay;
                }
            }
        }
        let edge =
            (best_delay == low && low > MIN_DELAY) || (best_delay == high && high < max_delay);
        (best_delay, best_rho, current_rho, edge)
    }

    // Taps are relative to the acquired delay, so tracking delay drift keeps
    // the room response aligned without shifting the filter.
    fn residual_echo_correlation(
        &mut self,
        residual: &[f32; FRAME_SAMPLES],
        residual_energy: f32,
        delay: usize,
        max_delay: usize,
    ) -> f32 {
        if residual_energy <= 1e-9 {
            return 0.0;
        }
        let low = delay
            .saturating_sub(POST_TAPS + TRACK_RADIUS)
            .max(MIN_DELAY);
        let high = (delay.saturating_add(TAPS)).min(max_delay).max(low);
        let min_start = self.written as i64 - FRAME_SAMPLES as i64 - high as i64;
        let max_start = self.written as i64 - FRAME_SAMPLES as i64 - low as i64;
        let total = (max_start - min_start) as usize + FRAME_SAMPLES;
        if total + 1 > self.prefix.len() {
            return 0.0;
        }
        self.prefix[0] = 0.0;
        for index in 0..total {
            self.prefix[index + 1] =
                self.prefix[index] + f64::from(self.get(min_start + index as i64));
        }
        let mut coarse_residual = [0.0_f32; COARSE_SAMPLES];
        for (index, block) in residual.chunks_exact(DECIM).enumerate() {
            coarse_residual[index] = block.iter().sum::<f32>();
        }
        let mut best = 0.0_f32;
        for candidate in low..=high {
            let start = self.written as i64 - FRAME_SAMPLES as i64 - candidate as i64;
            let offset = (start - min_start) as usize;
            let mut dot = 0.0_f32;
            let mut reference_energy = 0.0_f32;
            for (index, &sample) in coarse_residual.iter().enumerate() {
                let block = offset + index * DECIM;
                let reference = (self.prefix[block + DECIM] - self.prefix[block]) as f32;
                dot += sample * reference;
                reference_energy += reference * reference;
            }
            if reference_energy > 1e-7 {
                best = best.max(dot * dot / reference_energy);
            }
        }
        (best / (residual_energy * DECIM as f32)).clamp(0.0, 1.0)
    }

    fn clear_alignment(&mut self) {
        self.last_capture_reference_end = None;
        self.mic_coarse_len = 0;
        if self.delay.take().is_some() {
            self.reset_filter();
        }
    }

    fn reset_filter(&mut self) {
        self.taps.fill(0.0);
        self.frames_locked = 0;
        self.relock_candidate = None;
    }

    fn set_delay(&mut self, new_delay: usize, reset: bool) {
        if self.delay != Some(new_delay) && (reset || self.delay.is_none()) {
            self.reset_filter();
        }
        self.delay = Some(new_delay);
    }

    fn adapt(&mut self, frame: &[f32; FRAME_SAMPLES], window: &[f32], mic_energy: f32, mu: f32) {
        let mut norm: f64 = window[..TAPS].iter().map(|&x| f64::from(x).powi(2)).sum();
        for (index, &mic) in frame.iter().enumerate() {
            let reference = &window[index..index + TAPS];
            if norm > 1e-7 {
                // NLMS needs the current taps, not the frame's frozen prediction.
                let predicted = self
                    .taps
                    .iter()
                    .zip(reference.iter().rev())
                    .map(|(tap, sample)| tap * sample)
                    .sum::<f32>();
                // A quiet render must not turn independent mic input into a
                // huge coefficient update. Normal speech echo uses render power.
                let step = mu * (mic - predicted) / (norm as f32).max(mic_energy).max(1e-6);
                for (tap, sample) in self.taps.iter_mut().zip(reference.iter().rev()) {
                    *tap += step * sample;
                }
            }
            let add = f64::from(window[index + TAPS]);
            let remove = f64::from(reference[0]);
            norm += add * add - remove * remove;
        }
    }

    fn clear_suppression(&mut self) {
        self.suppress_gain = 1.0;
    }

    fn relax_suppression(&mut self) {
        if !self.suppress_gain.is_finite() {
            self.suppress_gain = 1.0;
        } else {
            self.suppress_gain += (1.0 - self.suppress_gain) * 0.2;
        }
    }

    pub(super) fn process(&mut self, frame: &mut [f32; FRAME_SAMPLES]) {
        self.process_at(frame, Instant::now());
    }

    pub(super) fn process_at(&mut self, frame: &mut [f32; FRAME_SAMPLES], now: Instant) {
        self.frames = self.frames.wrapping_add(1);
        if frame.iter().any(|sample| !sample.is_finite()) {
            for sample in frame.iter_mut() {
                if !sample.is_finite() {
                    *sample = 0.0;
                }
            }
        }
        let Some(last) = self.last_push else {
            return;
        };
        if now.duration_since(last) > REF_AGE {
            self.clear_alignment();
            self.relax_suppression();
            return;
        }
        if let Some(previous_end) = self.last_capture_reference_end {
            let advance = self.written.saturating_sub(previous_end);
            // Delay is relative to the newest render sample. Zero or two
            // render frames can arrive between mic frames without the
            // physical path moving; keep the tap window on the mic clock.
            if advance > 2 * FRAME_SAMPLES as u64 {
                self.clear_alignment();
            } else if let Some(delay) = self.delay {
                let shift = advance as isize - FRAME_SAMPLES as isize;
                if let Some(aligned) = delay.checked_add_signed(shift)
                    && (MIN_DELAY..=MAX_DELAY).contains(&aligned)
                {
                    self.delay = Some(aligned);
                    self.relock_candidate = self
                        .relock_candidate
                        .and_then(|candidate| candidate.checked_add_signed(shift));
                } else {
                    self.clear_alignment();
                }
            }
        }
        self.last_capture_reference_end = Some(self.written);
        self.record_coarse_mic(frame);
        let mic_energy: f32 = frame.iter().map(|sample| sample * sample).sum();
        if !mic_energy.is_finite() {
            return;
        }
        if mic_energy <= 1e-8 {
            self.relax_suppression();
            return;
        }
        if self.silent_ref_frames > MAX_REF_SILENCE_FRAMES
            || self.written < (FRAME_SAMPLES + MIN_DELAY) as u64
        {
            self.relax_suppression();
            return;
        }
        let max_delay = (self.written as usize - FRAME_SAMPLES).min(MAX_DELAY);
        if max_delay < MIN_DELAY {
            self.relax_suppression();
            return;
        }
        let since_search = self.frames.saturating_sub(self.last_full_search);
        let mut raw_corr2;
        let mut need_search = false;
        if self.delay.is_none() {
            if self.full_searches == 0 || since_search >= ACQUIRE_COOLDOWN {
                need_search = true;
            }
            if !need_search {
                self.relax_suppression();
                return;
            }
            self.full_searches = self.full_searches.saturating_add(1);
            self.last_full_search = self.frames;
            let Some((delay, rho2)) = self.search_delay(frame, mic_energy, max_delay) else {
                self.relax_suppression();
                return;
            };
            if rho2 < ACQUIRE_CORR2 {
                self.relax_suppression();
                return;
            }
            self.set_delay(delay, true);
            raw_corr2 = rho2;
            need_search = false;
        } else {
            let current = self.delay.unwrap();
            if current > max_delay {
                self.delay = None;
                self.reset_filter();
                return;
            }
            let (tracked_delay, tracked_rho, current_rho, edge) =
                self.track_delay(frame, mic_energy, max_delay);
            raw_corr2 = current_rho;
            if tracked_delay != current
                && tracked_rho >= TRACK_CORR2
                && tracked_rho > current_rho * 1.08 + 0.002
            {
                self.set_delay(tracked_delay, false);
                raw_corr2 = tracked_rho;
            } else if tracked_delay == current {
                raw_corr2 = tracked_rho;
            }
            let since = self.frames.saturating_sub(self.last_full_search);
            let periodic = since >= REACQUIRE_FRAMES;
            let suspect = raw_corr2 < SUSPECT_CORR2 && since >= SUSPECT_COOLDOWN;
            let edge_due = edge && tracked_rho >= TRACK_CORR2 && since >= SUSPECT_COOLDOWN;
            if periodic || suspect || edge_due {
                need_search = true;
            }
        }

        if need_search {
            self.full_searches = self.full_searches.saturating_add(1);
            self.last_full_search = self.frames;
            let previous_candidate = self.relock_candidate.take();
            if let Some((delay, rho2)) = self.search_delay(frame, mic_energy, max_delay)
                && rho2 >= ACQUIRE_CORR2
            {
                let current = self.delay.unwrap_or(delay);
                if delay != current && (raw_corr2 < TRACK_CORR2 || rho2 > raw_corr2 * 1.15 + 0.01) {
                    let reset = self
                        .delay
                        .is_none_or(|old| old.abs_diff(delay) > TRACK_RADIUS);
                    // A voiced frame can correlate at several distant lags.
                    // Don't discard a learned room path on a single such peak.
                    if reset
                        && self.frames_locked >= WARM_FRAMES
                        && !previous_candidate
                            .is_some_and(|candidate| candidate.abs_diff(delay) <= TRACK_RADIUS)
                    {
                        self.relock_candidate = Some(delay);
                    } else {
                        self.set_delay(delay, reset);
                        raw_corr2 = rho2;
                    }
                }
            }
        }

        let Some(delay) = self.delay else {
            self.relax_suppression();
            return;
        };
        if delay > max_delay {
            self.relax_suppression();
            return;
        }

        let base = self.written as i64 - FRAME_SAMPLES as i64 - delay as i64;
        let start = base - (TAPS as i64 - 1 - POST_TAPS as i64);
        let mut window = std::mem::take(&mut self.window);
        let mut window_energy = 0.0_f32;
        for (offset, slot) in window.iter_mut().enumerate() {
            let index = start + offset as i64;
            let value = if index < 0 || index >= self.written as i64 {
                0.0
            } else {
                let index = index as u64;
                if self.written - index > RING as u64 {
                    0.0
                } else {
                    self.ring[index as usize % RING]
                }
            };
            *slot = value;
            window_energy += value * value;
        }
        if !window_energy.is_finite() {
            self.window = window;
            self.reset_filter();
            self.relax_suppression();
            return;
        }
        if window_energy <= 1e-9 {
            self.window = window;
            self.clear_suppression();
            return;
        }

        // Freeze the audible estimate for this frame so the filter cannot
        // learn to subtract local speech from the very samples it is sending.
        let mut predicted_energy = 0.0_f32;
        let mut pred_mic_dot = 0.0_f32;
        let mut residual_energy = 0.0_f32;
        let mut residual = [0.0; FRAME_SAMPLES];
        for (index, (&mic, error)) in frame.iter().zip(&mut residual).enumerate() {
            let reference = &window[index..index + TAPS];
            let mut predicted = 0.0_f32;
            for (tap, sample) in self.taps.iter().zip(reference.iter().rev()) {
                predicted += tap * sample;
            }
            *error = mic - predicted;
            predicted_energy += predicted * predicted;
            pred_mic_dot += predicted * mic;
            residual_energy += *error * *error;
        }
        if !predicted_energy.is_finite()
            || !pred_mic_dot.is_finite()
            || !residual_energy.is_finite()
        {
            self.window = window;
            self.reset_filter();
            self.relax_suppression();
            return;
        }

        let pred_corr2 = if predicted_energy > 1e-9 && mic_energy > 1e-9 {
            let denominator = predicted_energy.sqrt() * mic_energy.sqrt();
            if denominator > 1e-9 && denominator.is_finite() {
                let r = (pred_mic_dot / denominator).clamp(-1.0, 1.0);
                r * r
            } else {
                0.0
            }
        } else {
            0.0
        };
        let unreliable = residual_energy > 16.0 * mic_energy;
        if unreliable {
            // Don't keep a wildly overpredicting model through double-talk.
            self.reset_filter();
        }
        // A level change can leave the predicted shape right but its gain
        // wrong. Reduce the subtraction to the projection onto the mic; never
        // boost a tentative estimate or subtract one with the wrong polarity.
        let scale = if predicted_energy > 0.0 {
            (pred_mic_dot / predicted_energy).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if scale < 1.0 {
            residual_energy = 0.0;
            for (&mic, error) in frame.iter().zip(&mut residual) {
                *error = mic - scale * (mic - *error);
                residual_energy += *error * *error;
            }
        }
        let dominance = pred_corr2 * (scale * scale * predicted_energy / mic_energy).min(1.0);
        let residual_ratio = residual_energy / mic_energy;
        let warm = self.frames_locked < WARM_FRAMES;
        let residual_echo2 =
            self.residual_echo_correlation(&residual, residual_energy, delay, max_delay);
        let echo_like = residual_echo2 >= ADAPT_ECHO_CORR2;
        // Decimation favors voiced signals: a large coarse match isn't proof
        // that the residual is echo when the full-band prediction disagrees.
        let mixed = residual_echo2 > 1.0 / DECIM as f32
            && residual_ratio > 0.15
            && pred_corr2 < 0.85
            && raw_corr2 < 0.80;
        let near_speech = !warm
            && (!echo_like || mixed)
            && pred_corr2 < SUPPRESS_NEAR_COHERENCE
            && residual_ratio > SUPPRESS_NEAR_RESIDUAL;
        if !near_speech && !unreliable && raw_corr2.max(pred_corr2) >= TRACK_CORR2 {
            let mu = if !warm && !echo_like { MU_NEAR } else { MU };
            self.adapt(frame, &window, mic_energy, mu);
            if self.taps.iter().any(|tap| !tap.is_finite()) {
                self.reset_filter();
            }
        }
        self.window = window;
        self.frames_locked = self.frames_locked.saturating_add(1);
        // A stale room estimate (for example after a volume change) must not
        // send more energy than the microphone put in.
        if residual_energy > mic_energy {
            self.relax_suppression();
            return;
        }

        let mut target = (1.0 - RES_MAX * dominance).clamp(MIN_SUPPRESS, 1.0);
        if near_speech {
            target = target.max(SUPPRESS_NEAR_TARGET);
        }
        let mut gain = if self.suppress_gain.is_finite() {
            self.suppress_gain.clamp(MIN_SUPPRESS, 1.0)
        } else {
            1.0
        };
        for (sample, error) in frame.iter_mut().zip(residual) {
            let alpha = if target < gain {
                SUPPRESS_CLOSE
            } else {
                SUPPRESS_OPEN
            };
            gain += (target - gain) * alpha;
            *sample = error * gain;
        }
        self.suppress_gain = gain;
    }
}

// Deterministic room/device checks; speaker-to-mic results need native hardware.
#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture {
        canceller: EchoCanceller,
        now: Instant,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                canceller: EchoCanceller::new(),
                now: Instant::now(),
            }
        }

        fn push_reference(&mut self, frame: &[f32; FRAME_SAMPLES]) {
            self.canceller.push_reference_at(frame, self.now);
        }

        fn process(&mut self, frame: &mut [f32; FRAME_SAMPLES]) {
            self.canceller.process_at(frame, self.now);
            self.now += Duration::from_millis(20);
        }
    }

    // Direct path plus early reflections out to ~20 ms (some taps past 30 ms
    // would exercise the residual suppressor rather than the filter).
    const ROOM_TAPS: &[(usize, f32)] = &[
        (0, 0.45),
        (23, -0.22),
        (61, 0.16),
        (137, -0.11),
        (293, 0.07),
        (601, -0.04),
        (977, 0.025),
    ];

    fn noise_frame(state: &mut u32, amplitude: f32) -> [f32; FRAME_SAMPLES] {
        let mut frame = [0.0; FRAME_SAMPLES];
        for sample in &mut frame {
            *state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *sample = ((*state >> 8) as f32 / 16_777_216.0 - 0.5) * amplitude;
        }
        frame
    }

    fn energy(frame: &[f32]) -> f32 {
        frame.iter().map(|sample| sample * sample).sum()
    }

    fn echo_frame(
        history: &[f32],
        position: usize,
        delay: usize,
        scale: f32,
    ) -> [f32; FRAME_SAMPLES] {
        echo_frame_with(history, position, delay, scale, ROOM_TAPS)
    }

    fn echo_frame_with(
        history: &[f32],
        position: usize,
        delay: usize,
        scale: f32,
        taps: &[(usize, f32)],
    ) -> [f32; FRAME_SAMPLES] {
        let mut frame = [0.0; FRAME_SAMPLES];
        for (offset, sample) in frame.iter_mut().enumerate() {
            let p = position + offset;
            let mut sum = 0.0_f32;
            for &(tap, gain) in taps {
                let d = delay + tap;
                if p >= d && p - d < history.len() {
                    sum += gain * history[p - d];
                }
            }
            *sample = sum * scale;
        }
        frame
    }

    #[test]
    fn render_resume_relearns_instead_of_using_pre_gap_mic_frames() {
        let mut echo = Fixture::new();
        let mut rng = 39;
        let mut history = Vec::new();
        let mut resume_input = 0.0;
        let mut resume_residual = 0.0;
        for index in 0..54 {
            if index == 26 {
                // No capture or render callbacks ran during the gap.
                echo.now += REF_AGE;
            }
            let render = noise_frame(&mut rng, 0.8);
            echo.push_reference(&render);
            history.extend(render);
            let mut mic = echo_frame(&history, index * FRAME_SAMPLES, 2500, 1.0);
            let dry = mic;
            echo.process(&mut mic);
            if (26..28).contains(&index) {
                assert_eq!(mic, dry, "used the old echo model on newly resumed audio");
            }
            if index >= 44 {
                resume_input += energy(&dry);
                resume_residual += energy(&mic);
            }
        }
        assert!(
            resume_residual < resume_input * 0.15,
            "echo failed to settle after render resumed"
        );
    }

    #[test]
    fn cancels_echo_when_render_callbacks_arrive_in_pairs() {
        let mut echo = Fixture::new();
        let mut rng = 12;
        let (mut input, mut residual) = (0.0, 0.0);
        let mut history = Vec::new();
        for index in 0..70 {
            if index % 2 == 0 {
                for _ in 0..2 {
                    let reference = noise_frame(&mut rng, 1.0);
                    echo.push_reference(&reference);
                    history.extend(reference);
                }
            }
            let mut mic = echo_frame_with(&history, index * FRAME_SAMPLES, 2400, 1.0, &[(0, 0.4)]);
            let dry = energy(&mic);
            echo.process(&mut mic);
            if index >= 30 {
                input += dry;
                residual += energy(&mic);
            }
        }
        assert!(
            residual < input * 0.15,
            "render scheduling left {residual} of {input} echo energy"
        );
    }

    #[test]
    fn cancels_correlated_voiced_echo_and_preserves_overlapping_speech() {
        let mut echo = Fixture::new();
        let mut phase = 0.0_f32;
        let mut near_phase = 0.0_f32;
        let mut history = Vec::new();
        let (mut input_energy, mut residual_energy) = (0.0, 0.0);
        let (mut near_energy, mut near_projection) = (0.0, 0.0);
        let (mut recovery_input, mut recovery_residual) = (0.0, 0.0);
        for index in 0..130 {
            let position = index * FRAME_SAMPLES;
            let reference = std::array::from_fn(|sample| {
                let t = (position + sample) as f32 / OPUS_RATE as f32;
                let pitch = 125.0 + 27.0 * (t * 9.1).sin() + 11.0 * (t * 16.7).sin();
                let turn = std::f32::consts::TAU;
                phase = (phase + turn * pitch / OPUS_RATE as f32) % turn;
                let envelope = 0.20 + 0.11 * (t * 18.3).sin();
                envelope
                    * (phase.sin()
                        + 0.47 * (2.0 * phase).sin()
                        + 0.31 * (3.0 * phase).sin()
                        + 0.13 * (5.0 * phase).sin())
            });
            history.extend(reference);
            echo.push_reference(&reference);
            let mut mic = echo_frame_with(
                &history,
                position,
                1800,
                1.0,
                &[(0, 0.35), (80, -0.12), (490, 0.08)],
            );
            let overlap = (65..105).contains(&index);
            let near: [f32; FRAME_SAMPLES] = if overlap {
                std::array::from_fn(|sample| {
                    let t = (position + sample) as f32 / OPUS_RATE as f32;
                    let turn = std::f32::consts::TAU;
                    let pitch = 179.0 + 31.0 * (t * 13.3).sin();
                    near_phase = (near_phase + turn * pitch / OPUS_RATE as f32) % turn;
                    let envelope = 0.06 + 0.03 * (t * 21.7).sin();
                    envelope * (near_phase.sin() + 0.4 * (2.0 * near_phase).sin())
                })
            } else {
                [0.0; FRAME_SAMPLES]
            };
            for (sample, near) in mic.iter_mut().zip(near) {
                *sample += near;
            }
            let dry = energy(&mic);
            echo.process(&mut mic);
            assert!(
                mic.iter().all(|x| x.abs() <= 1.0),
                "echo made normal microphone PCM exceed full scale in frame {index}"
            );
            if overlap {
                near_energy += energy(&near);
                near_projection += mic
                    .iter()
                    .zip(near)
                    .map(|(sample, near)| sample * near)
                    .sum::<f32>();
            } else if (35..65).contains(&index) {
                input_energy += dry;
                residual_energy += energy(&mic);
            } else if index >= 120 {
                // Give the filter 300 ms to reacquire after the overlap.
                recovery_input += dry;
                recovery_residual += energy(&mic);
            }
        }
        assert!(
            residual_energy < input_energy * 0.15,
            "voiced echo residual {residual_energy} of {input_energy}"
        );
        assert!(
            recovery_residual < recovery_input * 0.15,
            "voiced echo did not settle after overlap: {recovery_residual} of {recovery_input}"
        );
        let near_gain = near_projection / near_energy;
        assert!(
            near_gain > 0.63,
            "overlap attenuated voiced near speech: {near_gain}"
        );
    }

    #[test]
    fn cancels_delayed_room_echo_with_bounded_reacquire() {
        let mut echo = Fixture::new();
        let mut state = 7_u32;
        let delay = 2_500;
        let mut history = Vec::new();
        let (mut echo_energy, mut residual_energy) = (0.0_f32, 0.0_f32);
        for frame_index in 0..36 {
            let reference = noise_frame(&mut state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let mut mic = echo_frame(&history, frame_index * FRAME_SAMPLES, delay, 1.0);
            let input = energy(&mic);
            echo.process(&mut mic);
            if frame_index >= 18 {
                echo_energy += input;
                residual_energy += energy(&mic);
            }
        }
        assert!(
            residual_energy < echo_energy * 0.1,
            "residual {residual_energy} did not drop below 10% of echo {echo_energy}"
        );
        assert!(
            echo.canceller.full_searches <= 5,
            "ran {} full searches in 36 frames",
            echo.canceller.full_searches
        );
        let tracked = echo.canceller.delay.expect("delay should stay locked");
        assert!(
            (tracked as i64 - delay as i64).abs() <= TRACK_RADIUS as i64,
            "tracked delay {tracked} drifted from {delay}"
        );
    }

    #[test]
    fn cancels_late_room_tail_inside_filter() {
        let late_room = [
            (0, 0.45),
            (23, -0.22),
            (61, 0.16),
            (137, -0.11),
            (293, 0.07),
            (601, -0.04),
            (977, 0.025),
            (1_900, 0.06),
        ];
        let mut echo = Fixture::new();
        let mut state = 97_u32;
        let delay = 1_600;
        let mut history = Vec::new();
        let (mut echo_energy, mut residual_energy) = (0.0_f32, 0.0_f32);
        for frame_index in 0..48 {
            let reference = noise_frame(&mut state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let mut mic = echo_frame_with(
                &history,
                frame_index * FRAME_SAMPLES,
                delay,
                1.0,
                &late_room,
            );
            let input = energy(&mic);
            echo.process(&mut mic);
            if frame_index >= 28 {
                echo_energy += input;
                residual_energy += energy(&mic);
            }
        }
        assert!(
            residual_energy < echo_energy * 0.15,
            "late room tail residual {residual_energy} of {echo_energy}"
        );
    }

    #[test]
    fn double_talk_preserves_echo_dominant_near_speech() {
        let mut echo = Fixture::new();
        let (mut ref_state, mut near_state) = (101_u32, 211_u32);
        let delay = 1_800;
        let mut history = Vec::new();
        let (mut near_energy, mut near_projection, mut out_energy) = (0.0_f32, 0.0_f32, 0.0_f32);
        let (mut echo_only_energy, mut echo_only_residual) = (0.0_f32, 0.0_f32);
        for frame_index in 0..44 {
            let reference = noise_frame(&mut ref_state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let mut mic = echo_frame(&history, frame_index * FRAME_SAMPLES, delay, 1.0);
            let near = if (18..31).contains(&frame_index) {
                noise_frame(&mut near_state, 0.08)
            } else {
                [0.0; FRAME_SAMPLES]
            };
            for (mic, near) in mic.iter_mut().zip(near.iter()) {
                *mic += *near;
            }
            let input = energy(&mic);
            echo.process(&mut mic);
            if (18..31).contains(&frame_index) {
                near_energy += energy(&near);
                near_projection += mic
                    .iter()
                    .zip(near.iter())
                    .map(|(out, near)| out * near)
                    .sum::<f32>();
                out_energy += energy(&mic);
            } else if frame_index >= 37 {
                echo_only_energy += input;
                echo_only_residual += energy(&mic);
            }
        }
        let near_gain = near_projection / near_energy;
        let coherence = near_projection * near_projection / (out_energy * near_energy);
        assert!(
            near_gain > 0.55 && coherence > 0.55,
            "echo-dominant near speech gain {near_gain}, coherence {coherence}"
        );
        assert!(
            echo_only_residual < echo_only_energy * 0.15,
            "filter did not recover after echo-dominant double-talk: {echo_only_residual} of {echo_only_energy}"
        );
    }

    #[test]
    fn double_talk_preserves_near_speech_and_recovers() {
        let mut echo = Fixture::new();
        let (mut ref_state, mut near_state) = (13_u32, 29_u32);
        let delay = 1_800;
        let mut history = Vec::new();
        let (mut near_energy, mut near_projection, mut out_energy) = (0.0_f32, 0.0_f32, 0.0_f32);
        let (mut echo_only_energy, mut echo_only_residual) = (0.0_f32, 0.0_f32);
        for frame_index in 0..38 {
            let reference = noise_frame(&mut ref_state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let mut mic = echo_frame(&history, frame_index * FRAME_SAMPLES, delay, 1.0);
            let near = if (12..27).contains(&frame_index) {
                noise_frame(&mut near_state, 0.5)
            } else {
                [0.0; FRAME_SAMPLES]
            };
            for (mic, near) in mic.iter_mut().zip(near.iter()) {
                *mic += *near;
            }
            let input = energy(&mic);
            echo.process(&mut mic);
            if (12..27).contains(&frame_index) {
                near_energy += energy(&near);
                near_projection += mic
                    .iter()
                    .zip(near.iter())
                    .map(|(out, near)| out * near)
                    .sum::<f32>();
                out_energy += energy(&mic);
            } else if frame_index >= 32 {
                echo_only_energy += input;
                echo_only_residual += energy(&mic);
            }
        }
        let near_gain = near_projection / near_energy;
        assert!(
            near_gain > 0.7 && near_gain < 1.15,
            "near speech gain was {near_gain}, not preserved"
        );
        let coherence = near_projection * near_projection / (out_energy * near_energy);
        assert!(
            coherence > 0.75,
            "near speech coherence {coherence} dropped during double-talk"
        );
        assert!(
            echo_only_residual < echo_only_energy * 0.15,
            "filter did not recover after double-talk: residual {echo_only_residual} of {echo_only_energy}"
        );
    }

    #[test]
    fn tracks_delay_drift() {
        let mut echo = Fixture::new();
        let mut state = 31_u32;
        let base_delay = 1_800;
        let drift = 2;
        let mut history = Vec::new();
        let (mut echo_energy, mut residual_energy) = (0.0_f32, 0.0_f32);
        for frame_index in 0..30 {
            let reference = noise_frame(&mut state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let delay = base_delay + frame_index * drift;
            let mut mic = echo_frame(&history, frame_index * FRAME_SAMPLES, delay, 1.0);
            let input = energy(&mic);
            echo.process(&mut mic);
            if frame_index >= 14 {
                echo_energy += input;
                residual_energy += energy(&mic);
            }
        }
        assert!(
            residual_energy < echo_energy * 0.12,
            "drifting echo residual {residual_energy} of {echo_energy}"
        );
        let final_delay = base_delay + 29 * drift;
        let tracked = echo.canceller.delay.expect("delay should track drift");
        assert!(
            (tracked as i64 - final_delay as i64).abs() <= TRACK_RADIUS as i64,
            "tracked delay {tracked} did not follow drift to {final_delay}"
        );
    }

    #[test]
    fn adapts_to_abrupt_volume_and_delay_changes() {
        let mut echo = Fixture::new();
        let mut state = 41_u32;
        let base_delay = 1_600;
        let mut history = Vec::new();
        let (mut echo_energy, mut residual_energy) = (0.0_f32, 0.0_f32);
        for frame_index in 0..40 {
            let reference = noise_frame(&mut state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let scale = if frame_index < 12 {
                1.0
            } else if frame_index < 25 {
                2.0
            } else {
                0.5
            };
            let mut mic = echo_frame(&history, frame_index * FRAME_SAMPLES, base_delay, scale);
            let input = energy(&mic);
            echo.process(&mut mic);
            if (8..12).contains(&frame_index)
                || (16..25).contains(&frame_index)
                || (29..40).contains(&frame_index)
            {
                echo_energy += input;
                residual_energy += energy(&mic);
            }
            assert!(mic.iter().all(|sample| sample.is_finite()));
        }
        assert!(
            residual_energy < echo_energy * 0.2,
            "abrupt volume changes left residual {residual_energy} of {echo_energy}"
        );

        let mut echo = Fixture::new();
        let mut history = Vec::new();
        let (mut echo_energy, mut residual_energy) = (0.0_f32, 0.0_f32);
        for frame_index in 0..36 {
            let reference = noise_frame(&mut state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let delay = if frame_index < 16 { 1_500 } else { 3_000 };
            let mut mic = echo_frame(&history, frame_index * FRAME_SAMPLES, delay, 1.0);
            let input = energy(&mic);
            echo.process(&mut mic);
            if frame_index >= 26 {
                echo_energy += input;
                residual_energy += energy(&mic);
            }
        }
        assert!(
            residual_energy < echo_energy * 0.2,
            "abrupt route/delay change left residual {residual_energy} of {echo_energy}"
        );
    }

    #[test]
    fn silence_suspend_reuse_and_nonfinite_input_are_safe() {
        let mut echo = Fixture::new();
        let mut state = 53_u32;
        let delay = 1_400;
        let mut history = Vec::new();
        for frame_index in 0..10 {
            let reference = noise_frame(&mut state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let mut mic = echo_frame(&history, frame_index * FRAME_SAMPLES, delay, 1.0);
            echo.process(&mut mic);
        }
        let near = noise_frame(&mut state, 0.4);
        for _ in 0..6 {
            echo.push_reference(&[0.0; FRAME_SAMPLES]);
        }
        let mut mic = near;
        echo.process(&mut mic);
        assert_eq!(mic, near, "far-end silence changed near speech");
        echo.canceller.suspend();
        let mut mic = near;
        echo.process(&mut mic);
        assert_eq!(mic, near, "suspended AEC changed near speech");

        let mut history = Vec::new();
        let (mut echo_energy, mut residual_energy) = (0.0_f32, 0.0_f32);
        for frame_index in 0..18 {
            let reference = noise_frame(&mut state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let mut mic = echo_frame(&history, frame_index * FRAME_SAMPLES, delay, 1.0);
            let input = energy(&mic);
            echo.process(&mut mic);
            if frame_index >= 10 {
                echo_energy += input;
                residual_energy += energy(&mic);
            }
        }
        assert!(
            residual_energy < echo_energy * 0.15,
            "reused AEC residual {residual_energy} of {echo_energy}"
        );

        let mut bad_ref = [f32::NAN; FRAME_SAMPLES];
        bad_ref[0] = f32::INFINITY;
        echo.push_reference(&bad_ref);
        let mut bad_mic = [f32::NAN; FRAME_SAMPLES];
        echo.process(&mut bad_mic);
        assert!(bad_mic.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn adapts_to_speaker_change_at_same_delay() {
        let other = [
            (0, 0.30),
            (31, 0.25),
            (89, -0.18),
            (171, 0.12),
            (389, -0.09),
            (733, 0.05),
        ];
        let mut echo = Fixture::new();
        let mut state = 71_u32;
        let delay = 1_600;
        let mut history = Vec::new();
        let (mut echo_energy, mut residual_energy, mut worst) = (0.0_f32, 0.0_f32, 0.0_f32);
        for frame_index in 0..48 {
            let reference = noise_frame(&mut state, 0.8);
            history.extend_from_slice(&reference);
            echo.push_reference(&reference);
            let taps: &[(usize, f32)] = if frame_index < 20 { ROOM_TAPS } else { &other };
            let mut mic = echo_frame_with(&history, frame_index * FRAME_SAMPLES, delay, 1.0, taps);
            let input = energy(&mic);
            echo.process(&mut mic);
            let ratio = energy(&mic) / input.max(1e-9);
            worst = worst.max(ratio);
            if frame_index >= 35 {
                echo_energy += input;
                residual_energy += energy(&mic);
            }
            assert!(mic.iter().all(|sample| sample.is_finite()));
        }
        assert!(
            residual_energy < echo_energy * 0.12,
            "speaker change residual {residual_energy} of {echo_energy}"
        );
        assert!(
            worst < 1.5,
            "speaker change transient amplified echo to {worst}"
        );
    }
}
