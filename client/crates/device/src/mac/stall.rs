//! ScreenCaptureKit's stream calls back many times a second while the screen is still, with idle frames. When it
//! misses a change, those calls stop until something else changes; a picture taken apart from the stream then makes
//! it deliver the missed frame (every time on the CI Macs). [`StallWatch`] reports each such silence once. The calls
//! also stop now and then on a still screen; `glance::GlancePace` keeps the pictures those cause rare.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Callbacks this close together count as flowing; on a still screen they come every 10 to 30 ms.
const FLOWING_GAP: Duration = Duration::from_millis(50);
/// Flowing callbacks that stop for this long mean a missed change.
const STALL_AFTER: Duration = Duration::from_millis(100);
/// How often the watch looks.
const STALL_CHECK: Duration = Duration::from_millis(25);

/// When the stream last called back.
#[derive(Default)]
pub(super) struct CallbackClock {
    times: Mutex<Times>,
}

#[derive(Default)]
struct Times {
    last: Option<Instant>,
    gap_before_last: Option<Duration>,
    /// The last callback of the silence a picture was already asked for.
    asked_after: Option<Instant>,
}

impl CallbackClock {
    pub fn record(&self, at: Instant) {
        let mut times = self.times.lock().unwrap_or_else(PoisonError::into_inner);
        times.gap_before_last = times.last.map(|last| at.saturating_duration_since(last));
        times.last = Some(at);
    }

    /// Whether flowing callbacks have stopped for [`STALL_AFTER`] at `now`, the first time this is asked about
    /// this silence.
    fn take_stall(&self, now: Instant) -> bool {
        let mut times = self.times.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(last) = times.last else {
            return false;
        };
        let flowing = times.gap_before_last.is_some_and(|gap| gap <= FLOWING_GAP);
        let silent = now.saturating_duration_since(last) >= STALL_AFTER;
        if !flowing || !silent || times.asked_after == Some(last) {
            return false;
        }
        times.asked_after = Some(last);
        true
    }
}

/// Calls `report` once whenever the stream's callbacks stall, until dropped.
pub(super) struct StallWatch {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl StallWatch {
    pub fn start(clock: Arc<CallbackClock>, report: impl Fn() + Send + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = thread::spawn(move || {
            #[cfg(test)]
            let _running = crate::background::Running::start();
            while !stopped.load(Ordering::Relaxed) {
                thread::park_timeout(STALL_CHECK);
                if clock.take_stall(Instant::now()) {
                    report();
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for StallWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.thread().unpark();
            // A panic in `report` has been reported by the panic hook; nothing is left to clean up.
            thread.join().ok();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    fn flowing_until(start: Instant) -> CallbackClock {
        let clock = CallbackClock::default();
        for n in 0..5 {
            clock.record(start + 20 * MS * n);
        }
        clock
    }

    #[test]
    fn flowing_callbacks_that_stop_ask_for_one_picture() {
        let start = Instant::now();
        let clock = flowing_until(start);
        let last = start + 80 * MS;
        assert!(
            !clock.take_stall(last + 99 * MS),
            "not yet silent long enough"
        );
        assert!(clock.take_stall(last + STALL_AFTER));
        assert!(
            !clock.take_stall(last + 5 * STALL_AFTER),
            "once per silence"
        );
        clock.record(last + 600 * MS);
        clock.record(last + 610 * MS);
        assert!(
            clock.take_stall(last + 610 * MS + STALL_AFTER),
            "a new silence asks again"
        );
    }

    #[test]
    fn a_stream_that_calls_back_only_now_and_then_asks_for_nothing() {
        let start = Instant::now();
        let clock = CallbackClock::default();
        clock.record(start);
        clock.record(start + 400 * MS);
        assert!(!clock.take_stall(start + 2000 * MS));
    }
}
