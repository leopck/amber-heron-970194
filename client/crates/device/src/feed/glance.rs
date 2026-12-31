//! Small pictures of a screen a viewer watches, to catch changes ScreenCaptureKit's stream missed. They are taken
//! soon after the stream reported a stall, which on macOS is how a missed change shows, and at least every
//! [`MAX_GAP`]. Each picture that finds nothing doubles the time before the next one, up to [`MAX_GAP`]; a picture that
//! finds a change, or injected input, brings it back to [`MIN_GAP`]. A still screen thus costs one small picture every
//! [`MAX_GAP`], whatever makes the stream stall. A picture that differs from the one before while no frame arrived in
//! between runs the full comparison of `ScreenFeed::compare_with_picture`.
use std::sync::atomic::Ordering;
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::ScreenFeed;
use crate::compare::changed_tiles;
use crate::platform::CapturedFrame;

/// Taking a picture apart from the stream makes it deliver a frame of what it missed, within this time.
const BROUGHT_WITHIN: Duration = Duration::from_millis(100);
/// The pause between starts of a capture lost while a viewer watches.
const RESTORE_GAP: Duration = Duration::from_millis(500);
/// How often the glancing thread looks whether a picture is due or the viewer left.
const GLANCE_CHECK: Duration = Duration::from_millis(25);
const MIN_GAP: Duration = Duration::from_millis(100);
pub(crate) const MAX_GAP: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct GlancePace {
    last_started: Option<Instant>,
    gap: Duration,
}

impl Default for GlancePace {
    fn default() -> Self {
        Self {
            last_started: None,
            gap: MIN_GAP,
        }
    }
}

impl GlancePace {
    /// Whether a picture is due at `now`, given whether the stream stalled since the last one.
    fn is_due(&self, now: Instant, stalled: bool) -> bool {
        let Some(last) = self.last_started else {
            return true;
        };
        let since = now.saturating_duration_since(last);
        since >= MAX_GAP || (stalled && since >= self.gap)
    }

    fn started(&mut self, at: Instant) {
        self.last_started = Some(at);
    }

    /// Notes what the picture started last found.
    fn finished(&mut self, found_change: bool) {
        self.gap = if found_change {
            MIN_GAP
        } else {
            (self.gap * 2).min(MAX_GAP)
        };
    }

    fn input_injected(&mut self) {
        self.gap = MIN_GAP;
    }
}

impl ScreenFeed {
    /// Glances at the screen while the viewer of `generation` watches; see the module documentation.
    pub(super) fn glance_while_watched(&self, generation: u64) {
        #[cfg(test)]
        let _running = crate::background::Running::start();
        let (mut pace, mut last) = (GlancePace::default(), LastGlance::default());
        let mut next_restore = Instant::now();
        while self.viewer_generation.load(Ordering::SeqCst) == generation {
            if Instant::now() >= next_restore {
                self.restore_for_viewer();
                next_restore = Instant::now() + RESTORE_GAP;
            }
            if self.input_since_glance.swap(false, Ordering::Relaxed) {
                pace.input_injected();
            }
            let now = Instant::now();
            if !pace.is_due(now, self.frames.stalled.load(Ordering::Relaxed)) {
                thread::sleep(GLANCE_CHECK);
                continue;
            }
            self.frames.stalled.store(false, Ordering::Relaxed);
            pace.started(now);
            pace.finished(self.glance(&mut last));
        }
    }

    /// Takes a small picture; runs the full comparison when it differs from the last one while no frame arrived in
    /// between. Returns whether the screen turned out to have changed: through that comparison, or in the frame
    /// the picture made the stream deliver.
    fn glance(&self, last: &mut LastGlance) -> bool {
        let started = Instant::now();
        let arrivals = self.arrivals();
        let before = self.newest_frame();
        let small = {
            let mut capture = self.lock();
            self.follow_display(&mut capture);
            match &capture.stream {
                Some(running) => running.stream.small_picture(),
                None => return false,
            }
        };
        // A picture that fails is like none: the stream's own frames remain.
        let Ok(Some(small)) = small else {
            return false;
        };
        if last.is_unexplained(&small, arrivals) {
            let _checking = self.checking.lock().unwrap_or_else(PoisonError::into_inner);
            self.compare_with_picture().ok();
        }
        *last = LastGlance {
            small: Some(small),
            arrivals,
        };
        thread::sleep((started + BROUGHT_WITHIN).saturating_duration_since(Instant::now()));
        self.newest_changed_since(before.as_ref())
    }

    /// Whether the newest frame differs from `before` by more than rounding.
    fn newest_changed_since(&self, before: Option<&Arc<dyn CapturedFrame>>) -> bool {
        match (before, self.newest_frame()) {
            (Some(before), Some(now)) => {
                !Arc::ptr_eq(before, &now)
                    && !changed_tiles(&before.frame(), &now.frame()).is_empty()
            }
            _ => false,
        }
    }
}

/// The last small picture while a viewer watches, with the frames that had arrived when it was taken.
#[derive(Default)]
struct LastGlance {
    small: Option<Arc<dyn CapturedFrame>>,
    arrivals: u64,
}

impl LastGlance {
    /// Whether `small` shows a change that no frame since the last picture accounts for.
    fn is_unexplained(&self, small: &Arc<dyn CapturedFrame>, arrivals: u64) -> bool {
        arrivals == self.arrivals
            && self
                .small
                .as_ref()
                .is_some_and(|last| !changed_tiles(&last.frame(), &small.frame()).is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// The times, in ms from the start, at which pictures are taken over `until` when the stream stalls all the
    /// time and the pictures find nothing.
    fn taken_while_stalling(pace: &mut GlancePace, start: Instant, until: Duration) -> Vec<u128> {
        let mut taken = Vec::new();
        let mut now = start;
        while now <= start + until {
            if pace.is_due(now, true) {
                pace.started(now);
                pace.finished(false);
                taken.push((now - start).as_millis());
            }
            now += 10 * MS;
        }
        taken
    }

    #[test]
    fn a_stream_that_keeps_stalling_on_a_still_screen_gets_ever_fewer_pictures() {
        let taken = taken_while_stalling(&mut GlancePace::default(), Instant::now(), 12_000 * MS);
        assert_eq!(taken, vec![0, 200, 600, 1400, 3000, 6000, 9000, 12_000]);
    }

    #[test]
    fn without_stalls_a_picture_comes_every_max_gap() {
        let start = Instant::now();
        let mut pace = GlancePace::default();
        pace.started(start);
        assert!(!pace.is_due(start + MAX_GAP - MS, false));
        assert!(pace.is_due(start + MAX_GAP, false));
    }

    #[test]
    fn a_found_change_or_input_makes_the_next_stall_count_at_once() {
        let start = Instant::now();
        let mut pace = GlancePace::default();
        taken_while_stalling(&mut pace, start, 5000 * MS);
        let last = start + 3000 * MS;
        assert!(!pace.is_due(last + 200 * MS, true));
        pace.input_injected();
        assert!(pace.is_due(last + 200 * MS, true));
        pace.started(last + 200 * MS);
        pace.finished(true);
        assert!(pace.is_due(last + 300 * MS, true));
    }
}
