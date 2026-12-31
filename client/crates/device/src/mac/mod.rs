//! macOS: ScreenCaptureKit for the screen, CGEvent for input, the Accessibility API for elements.
mod capture;
mod display;
mod elements;
mod input;
mod keycodes;
#[cfg(test)]
mod live_tests;
mod open;
mod permissions;
mod watch;

use std::sync::{Arc, Mutex, PoisonError};

use crate::error::Result;
use crate::geometry::Display;
use crate::platform::{
    CaptureStream, Focus, Foreground, FrameReceiver, OpenTarget, OsInput, Permission, Permissions,
    PersonInput, PersonWatch, Platform,
};

pub(crate) struct MacPlatform {
    injector: Mutex<input::Injector>,
}

impl MacPlatform {
    pub fn new() -> Self {
        Self {
            injector: Mutex::new(input::Injector::default()),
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
        Ok(Box::new(capture::MacCapture::start(display, frames)?))
    }

    fn inject(&self, events: &[OsInput]) -> Result<()> {
        let mut injector = self.injector.lock().unwrap_or_else(PoisonError::into_inner);
        events.iter().try_for_each(|event| injector.inject(event))
    }

    fn foreground(&self, display: &Display, limit: usize) -> Result<Foreground> {
        elements::foreground(display, limit)
    }

    fn focus(&self) -> Result<Focus> {
        elements::focus()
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
