//! How much new text the conversation may shape in one frame.
//!
//! Shaping happens while the list is laid out, on the drawing thread, so a jump that brings a screenful of newly
//! loaded turns into view would shape all of it in one frame (183 ms on a Mac's efficiency cores). New rows are
//! therefore let into the list a few at a time: each frame admits at most [`ShapingBudget::bytes`] of text near the
//! viewport. The budget follows the machine: every frame that shaped new text tells how fast this machine shapes,
//! and the budget is what fits in [`TARGET_MS`] at that speed.

use std::{
    cell::Cell,
    time::{Duration, Instant},
};

/// Drawing-thread time per frame the new text may take. The rest of the 8 ms budget is for everything else.
pub const TARGET_MS: f32 = 4.0;
/// A first guess of how fast text is shaped, in bytes per millisecond, until frames have been measured. Low, as on
/// the slowest machine the app is made for; the budget grows within a few frames on faster ones.
const FIRST_GUESS_BYTES_PER_MS: f32 = 1500.0;
/// Bounds of the budget: always some progress, never a whole long answer at once.
const MIN_BYTES: usize = 600;
const MAX_BYTES: usize = 48 * 1024;
/// Frames that shaped less than this say little about the speed.
const MIN_SAMPLE_BYTES: usize = 400;
/// Weight of the newest frame in the running averages.
const SMOOTHING: f32 = 0.3;

#[derive(Clone, Debug)]
pub struct ShapingBudget {
    bytes_per_ms: f32,
    /// What a frame costs without new text: the part of a frame's time that is not shaping.
    base_ms: f32,
    limited: bool,
}

impl Default for ShapingBudget {
    fn default() -> Self {
        Self { bytes_per_ms: FIRST_GUESS_BYTES_PER_MS, base_ms: 1.0, limited: true }
    }
}

impl ShapingBudget {
    /// No limit: every loaded row is let in at once, as before shaping was spread over frames. For comparing in
    /// `--bench-scroll`.
    pub fn unbounded() -> Self {
        Self { limited: false, ..Self::default() }
    }

    /// Bytes of new text the next frame may shape.
    pub fn bytes(&self) -> usize {
        if !self.limited {
            return usize::MAX;
        }
        ((self.bytes_per_ms * TARGET_MS) as usize).clamp(MIN_BYTES, MAX_BYTES)
    }

    /// A frame was drawn in `took`, after `shaped` bytes of new text were let in.
    pub fn frame_drawn(&mut self, shaped: usize, took: Duration) {
        let ms = took.as_secs_f32() * 1000.0;
        if shaped == 0 {
            self.base_ms += SMOOTHING * (ms - self.base_ms);
            return;
        }
        if shaped < MIN_SAMPLE_BYTES {
            return;
        }
        let shaping_ms = (ms - self.base_ms).max(0.05);
        let observed = shaped as f32 / shaping_ms;
        self.bytes_per_ms += SMOOTHING * (observed - self.bytes_per_ms);
    }
}

/// Times a frame of the conversation from its render to the end of its paint, shared with a paint callback.
#[derive(Default)]
pub struct FrameProbe {
    started: Cell<Option<Instant>>,
    shaping: Cell<usize>,
    measured: Cell<Option<(usize, Duration)>>,
    last: Cell<(usize, Option<Duration>)>,
}

impl FrameProbe {
    /// The frame is being built; `shaped` bytes of new text were let in for it.
    pub fn frame_started(&self, shaped: usize) {
        self.started.set(Some(Instant::now()));
        self.shaping.set(shaped);
    }

    /// The frame is painted.
    pub fn painted(&self) {
        if let Some(started) = self.started.take() {
            let took = started.elapsed();
            self.measured.set(Some((self.shaping.get(), took)));
            self.last.set((self.shaping.get(), Some(took)));
        }
    }

    /// The last painted frame's new text and time, once.
    pub fn take_measurement(&self) -> Option<(usize, Duration)> {
        self.measured.take()
    }

    /// The new text the last painted frame shaped, in bytes, and how long it took; read once per frame.
    pub fn take_last(&self) -> (usize, Option<Duration>) {
        self.last.replace((0, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: f32) -> Duration {
        Duration::from_secs_f32(v / 1000.0)
    }

    #[test]
    fn a_slow_machine_gets_a_small_budget() {
        let mut budget = ShapingBudget::default();
        for _ in 0..20 {
            budget.frame_drawn(0, ms(2.0));
            budget.frame_drawn(4000, ms(42.0));
        }
        assert!(budget.bytes() <= 600, "100 bytes/ms leaves {} bytes", budget.bytes());
    }

    #[test]
    fn a_fast_machine_grows_the_budget_up_to_the_limit() {
        let mut budget = ShapingBudget::default();
        let first = budget.bytes();
        for _ in 0..30 {
            budget.frame_drawn(first, ms(1.2));
        }
        assert_eq!(budget.bytes(), MAX_BYTES);
    }

    #[test]
    fn the_budget_fits_the_target_at_the_measured_speed() {
        let mut budget = ShapingBudget::default();
        for _ in 0..40 {
            budget.frame_drawn(0, ms(1.0));
            budget.frame_drawn(3000, ms(4.0));
        }
        let expected = (1000.0 * TARGET_MS) as usize;
        assert!(budget.bytes().abs_diff(expected) < expected / 10, "{} vs {expected}", budget.bytes());
    }
}
