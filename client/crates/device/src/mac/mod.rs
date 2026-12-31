//! macOS: ScreenCaptureKit for the screen, CGEvent for input, the Accessibility API for elements.
mod capture;
mod display;
mod elements;
#[cfg(test)]
mod hand_check;
mod input;
mod keycodes;
#[cfg(test)]
mod live_tests;
mod open;
mod own_windows;
mod permissions;
mod stall;
mod watch;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use objc2_core_media::CMClock;

use crate::elements::RawElement;
use crate::error::Result;
use crate::geometry::{Display, OsPoint};
use crate::platform::{
    CaptureStream, Focus, Foreground, FrameReceiver, OpenTarget, OsInput, Permission, Permissions,
    PersonInput, PersonWatch, Platform,
};

/// The CGWindowIDs to leave out of every capture, asked for when a capture starts.
pub(crate) type ExcludedWindows = Box<dyn Fn() -> Vec<u32> + Send + Sync>;

/// The `Instant` of a moment given in host time units (mach_absolute_time), as ScreenCaptureKit reports it.
pub(super) fn instant_at_host_time(host_time: u64) -> Instant {
    // SAFETY: CoreMedia's host time clock and conversion take no pointers.
    let then = unsafe { CMClock::make_host_time_from_system_units(host_time).seconds() };
    instant_at_host_seconds(then)
}

/// The `Instant` of a moment given in host time seconds, as `CACurrentMediaTime` gives it.
pub(super) fn instant_at_host_seconds(then: f64) -> Instant {
    // SAFETY: as above.
    let now_seconds = unsafe { CMClock::host_time_clock().time().seconds() };
    let now = Instant::now();
    let ago = Duration::from_secs_f64((now_seconds - then).max(0.0));
    now.checked_sub(ago).unwrap_or(now)
}

pub(crate) struct MacPlatform {
    injector: Mutex<input::Injector>,
    excluded_windows: ExcludedWindows,
    pass_through_windows: ExcludedWindows,
}

impl MacPlatform {
    /// `excluded_windows` are left out of captures; clicks pass through `pass_through_windows` to the app below.
    pub fn new(excluded_windows: ExcludedWindows, pass_through_windows: ExcludedWindows) -> Self {
        Self {
            injector: Mutex::new(input::Injector::default()),
            excluded_windows,
            pass_through_windows,
        }
    }
}

impl Platform for MacPlatform {
    fn permissions(&self) -> Permissions {
        permissions::current()
    }

    fn request_permission(&self, permission: Permission) {
        permissions::request(permission);
    }

    fn display(&self) -> Result<Display> {
        display::main_display()
    }

    fn start_capture(
        &self,
        display: &Display,
        frames: Arc<dyn FrameReceiver>,
    ) -> Result<Box<dyn CaptureStream>> {
        Ok(Box::new(capture::MacCapture::start(
            display,
            &(self.excluded_windows)(),
            frames,
        )?))
    }

    fn inject(&self, events: &[OsInput]) -> Result<()> {
        let overlay = (self.pass_through_windows)();
        let mut injector = self.injector.lock().unwrap_or_else(PoisonError::into_inner);
        events.iter().try_for_each(|event| {
            own_windows::check(event, &overlay)?;
            injector.inject(event)
        })
    }

    fn foreground(&self, display: &Display, limit: usize) -> Result<Foreground> {
        elements::foreground(display, limit)
    }

    fn focus(&self) -> Result<Focus> {
        elements::focus()
    }

    fn element_at(&self, at: OsPoint) -> Result<Option<RawElement>> {
        elements::element_at(at)
    }

    fn open(&self, target: &OpenTarget) -> Result<()> {
        open::open(target)
    }

    fn watch_person(
        &self,
        report: Arc<dyn Fn(PersonInput) + Send + Sync>,
    ) -> Result<Box<dyn PersonWatch>> {
        Ok(Box::new(watch::EventTapWatch::start(report)?))
    }
}
