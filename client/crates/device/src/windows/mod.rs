//! Windows 10 (2004 and later) and 11: DXGI desktop duplication, `SendInput`, UI Automation and low-level hooks.
//!
//! The modules without Windows APIs (key codes, coordinates, element choice, takeover rules, frame copies, app names)
//! also build on other systems so that their unit tests run anywhere.
// Off Windows only those modules' tests use them.
#![cfg_attr(not(windows), allow(dead_code))]

mod app_names;
mod elements;
mod frame_pool;
mod geometry;
mod integrity;
mod keys;
mod takeover;

#[cfg(windows)]
mod apps;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod display;
#[cfg(windows)]
mod duplication;
#[cfg(windows)]
mod graphics_capture;
#[cfg(windows)]
mod hooks;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod input_target;
#[cfg(windows)]
mod process;
#[cfg(windows)]
mod uia;

#[cfg(all(windows, test))]
mod live_tests;

#[cfg(windows)]
pub(crate) use platform::WindowsPlatform;

#[cfg(windows)]
mod platform {
    use std::sync::Arc;

    use super::apps::{self, OpenError};
    use super::capture::{Capture, CaptureError};
    use super::display::{PhysicalPixels, primary_monitor};
    use super::frame_pool::FramePool;
    use super::hooks::{HookError, HookWatch};
    use super::input::{self, InjectError};
    use super::uia::{Automation, UiaError};
    use windows::Win32::Foundation::POINT;

    use crate::elements::RawElement;
    use crate::error::{DeviceError, Result};
    use crate::geometry::{Display, DisplayId, OsPoint, PxSize};
    use crate::platform::{
        CaptureMethod, CaptureStream, Focus, Foreground, FrameReceiver, OpenTarget, OsInput,
        Permission, Permissions, PersonInput, PersonWatch, Platform,
    };

    /// Pixels per OS unit: this process's threads work in physical pixels (per-monitor DPI awareness), so both are one.
    const PIXELS_PER_UNIT: f64 = 1.0;

    pub(crate) struct WindowsPlatform {
        automation: Automation,
    }

    impl WindowsPlatform {
        pub(crate) fn new() -> Result<Self> {
            Ok(Self {
                automation: Automation::default(),
            })
        }
    }

    impl CaptureStream for Capture {
        fn method(&self) -> CaptureMethod {
            Capture::method(self)
        }
    }

    fn capture_error(error: CaptureError) -> DeviceError {
        match error {
            CaptureError::SecureDesktop | CaptureError::Rotated | CaptureError::Busy => {
                DeviceError::Blocked(error.to_string())
            }
            other => DeviceError::os("desktop duplication", other),
        }
    }

    fn inject_error(error: InjectError) -> DeviceError {
        match error {
            InjectError::Refused(refusal) => DeviceError::Blocked(refusal.to_string()),
            dropped @ InjectError::Dropped { .. } => DeviceError::os("SendInput", dropped),
        }
    }

    fn uia_error(error: UiaError) -> DeviceError {
        DeviceError::os("UI Automation", error)
    }

    fn open_error(error: OpenError) -> DeviceError {
        match error {
            OpenError::NotFound(name) => DeviceError::AppNotFound(name),
            other => DeviceError::os("ShellExecute", other),
        }
    }

    impl Platform for WindowsPlatform {
        /// Windows asks no permission for capture, input or UI Automation. What it does refuse (apps running as
        /// administrator, the secure desktop) depends on the moment and comes back as `DeviceError::Blocked`.
        fn permissions(&self) -> Permissions {
            Permissions {
                screen_capture: true,
                control: true,
            }
        }

        /// Nothing to show: Windows has no setting for what `permissions` reports.
        fn request_permission(&self, _permission: Permission) {}

        fn display(&self) -> Result<Display> {
            let _pixels = PhysicalPixels::enter();
            let monitor =
                primary_monitor().map_err(|error| DeviceError::os("GetMonitorInfo", error))?;
            let bounds = monitor.bounds;
            Ok(Display {
                origin: OsPoint {
                    x: f64::from(bounds.left),
                    y: f64::from(bounds.top),
                },
                size: PxSize {
                    width: bounds.width() as u32,
                    height: bounds.height() as u32,
                },
                scale: PIXELS_PER_UNIT,
                id: DisplayId(monitor.id),
            })
        }

        fn start_capture(
            &self,
            _display: &Display,
            frames: Arc<dyn FrameReceiver>,
        ) -> Result<Box<dyn CaptureStream>> {
            let mut pool = FramePool::default();
            let capture = Capture::start(move |frame| frames.receive(pool.copy(frame)))
                .map_err(capture_error)?;
            Ok(Box::new(capture))
        }

        fn inject(&self, events: &[OsInput]) -> Result<()> {
            input::inject(events).map_err(inject_error)
        }

        fn foreground(&self, display: &Display, limit: usize) -> Result<Foreground> {
            self.automation
                .foreground(display.os_bounds(), limit)
                .map_err(uia_error)
        }

        fn focus(&self) -> Result<Focus> {
            self.automation.focus().map_err(uia_error)
        }

        fn element_at(&self, at: OsPoint) -> Result<Option<RawElement>> {
            // OS units are virtual-desktop pixels on Windows.
            let point = POINT {
                x: at.x.round() as i32,
                y: at.y.round() as i32,
            };
            self.automation.element_at(point).map_err(uia_error)
        }

        fn open(&self, target: &OpenTarget) -> Result<()> {
            match target {
                OpenTarget::App(name) => apps::open_app(name),
                OpenTarget::Web(url) => apps::open_url(url),
            }
            .map_err(open_error)
        }

        fn watch_person(
            &self,
            report: Arc<dyn Fn(PersonInput) + Send + Sync>,
        ) -> Result<Box<dyn PersonWatch>> {
            let watch = HookWatch::start(report)
                .map_err(|error: HookError| DeviceError::os("SetWindowsHookEx", error))?;
            Ok(Box::new(watch))
        }
    }
}
