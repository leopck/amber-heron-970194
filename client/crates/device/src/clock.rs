//! Time for settle detection, so tests can run it on a clock of their own instead of real time.
use std::time::{Duration, Instant};

use crate::error::StopReason;
use crate::interrupt::Interrupt;

pub(crate) trait Clock: Send + Sync {
    fn now(&self) -> Instant;

    /// Waits `duration`, or less when `interrupt` stops the call.
    fn sleep(&self, duration: Duration, interrupt: &Interrupt) -> Result<(), StopReason>;
}

pub(crate) struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep(&self, duration: Duration, interrupt: &Interrupt) -> Result<(), StopReason> {
        interrupt.sleep(duration)
    }
}
