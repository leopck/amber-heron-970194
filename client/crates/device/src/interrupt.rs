use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use agenthub_core::host::CancelToken;

use crate::error::StopReason;

/// core's [`CancelToken`] has no wake-up hook, so waits look at it this often.
const CANCEL_CHECK: Duration = Duration::from_millis(20);

/// Stops one running call: fired by core (`call.cancel`) or by the person (takeover, Esc twice). The first reason
/// wins.
pub(crate) struct Interrupt {
    reason: Mutex<Option<StopReason>>,
    wake: Condvar,
    cancel: CancelToken,
}

impl Interrupt {
    pub fn new(cancel: CancelToken) -> Self {
        Self {
            reason: Mutex::new(None),
            wake: Condvar::new(),
            cancel,
        }
    }

    pub fn stop(&self, reason: StopReason) {
        let mut current = self.reason.lock().unwrap_or_else(PoisonError::into_inner);
        current.get_or_insert(reason);
        self.wake.notify_all();
    }

    pub fn check(&self) -> Result<(), StopReason> {
        if self.cancel.is_cancelled() {
            self.stop(StopReason::Cancelled);
        }
        match *self.reason.lock().unwrap_or_else(PoisonError::into_inner) {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }

    /// Waits for `duration`, or less when the call is stopped meanwhile.
    pub fn sleep(&self, duration: Duration) -> Result<(), StopReason> {
        let deadline = Instant::now() + duration;
        loop {
            self.check()?;
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            let reason = self.reason.lock().unwrap_or_else(PoisonError::into_inner);
            if reason.is_none() {
                drop(
                    self.wake
                        .wait_timeout(reason, left.min(CANCEL_CHECK))
                        .unwrap_or_else(PoisonError::into_inner),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::thread;

    use super::*;

    #[test]
    fn a_sleep_ends_early_when_the_person_takes_over() {
        let interrupt = Arc::new(Interrupt::new(CancelToken::new()));
        let stopper = Arc::clone(&interrupt);
        let started = Instant::now();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            stopper.stop(StopReason::PersonMoved);
        });
        assert_eq!(
            interrupt.sleep(Duration::from_secs(5)),
            Err(StopReason::PersonMoved)
        );
        assert!(started.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_cancelled_token_stops_the_call() {
        let cancel = CancelToken::new();
        let interrupt = Interrupt::new(cancel.clone());
        assert_eq!(interrupt.check(), Ok(()));
        cancel.cancel();
        assert_eq!(
            interrupt.sleep(Duration::from_secs(5)),
            Err(StopReason::Cancelled)
        );
    }

    #[test]
    fn the_first_reason_is_kept() {
        let interrupt = Interrupt::new(CancelToken::new());
        interrupt.stop(StopReason::PersonTyped);
        interrupt.stop(StopReason::EscapeTwice);
        assert_eq!(interrupt.check(), Err(StopReason::PersonTyped));
    }
}
