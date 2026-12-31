//! When to take a small picture of a screen a viewer watches (see `feed`): soon after the capture's stream reported a
//! stall, which on macOS is how a missed change shows, and at least every [`MAX_GAP`]. Each picture that finds
//! nothing doubles the time before the next one, up to [`MAX_GAP`]; a picture that finds a change, or injected input,
//! brings it back to [`MIN_GAP`]. A still screen thus costs one small picture every [`MAX_GAP`], whatever makes the
//! stream stall.
use std::time::{Duration, Instant};

pub(crate) const MIN_GAP: Duration = Duration::from_millis(100);
pub(crate) const MAX_GAP: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct GlancePace {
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
    pub fn is_due(&self, now: Instant, stalled: bool) -> bool {
        let Some(last) = self.last_started else {
            return true;
        };
        let since = now.saturating_duration_since(last);
        since >= MAX_GAP || (stalled && since >= self.gap)
    }

    pub fn started(&mut self, at: Instant) {
        self.last_started = Some(at);
    }

    /// Notes what the picture started last found.
    pub fn finished(&mut self, found_change: bool) {
        self.gap = if found_change {
            MIN_GAP
        } else {
            (self.gap * 2).min(MAX_GAP)
        };
    }

    pub fn input_injected(&mut self) {
        self.gap = MIN_GAP;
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
