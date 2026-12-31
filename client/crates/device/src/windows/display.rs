//! The shared display (the primary monitor) and the virtual desktop around it, in physical pixels.

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use super::geometry::PixelRect;

/// Makes the current thread per-monitor DPI aware (v2) until dropped, so every coordinate Windows hands it is a physical
/// pixel. Scoped rather than set once, because the trait's methods run on threads this module does not own.
pub struct PhysicalPixels {
    previous: DPI_AWARENESS_CONTEXT,
}

impl PhysicalPixels {
    pub fn enter() -> Self {
        // SAFETY: changes only this thread's awareness; the previous value is restored on drop.
        let previous =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        Self { previous }
    }
}

impl Drop for PhysicalPixels {
    fn drop(&mut self) {
        if !self.previous.is_invalid() {
            // SAFETY: restores the context this thread had before `enter`.
            unsafe { SetThreadDpiAwarenessContext(self.previous) };
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Windows did not describe the primary display: {0}")]
pub struct DisplayError(#[from] windows::core::Error);

/// A monitor in physical pixels of the virtual desktop. Windows scales apps on it by its DPI setting, but this module
/// never sees that scaling: its threads are per-monitor DPI aware.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Monitor {
    pub handle: HMONITOR,
    pub bounds: PixelRect,
}

pub fn pixel_rect(rect: RECT) -> PixelRect {
    PixelRect {
        left: rect.left,
        top: rect.top,
        right: rect.right,
        bottom: rect.bottom,
    }
}

/// The primary monitor: the one with the taskbar's clock and the origin of the virtual desktop.
pub fn primary_monitor() -> Result<Monitor, DisplayError> {
    // SAFETY: plain queries; `info` is a properly sized out-parameter. The caller holds a `PhysicalPixels` scope.
    unsafe {
        let handle = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        GetMonitorInfoW(handle, &mut info).ok()?;
        Ok(Monitor {
            handle,
            bounds: pixel_rect(info.rcMonitor),
        })
    }
}

/// The bounding box of all monitors. The caller must hold a [`PhysicalPixels`] scope.
pub fn virtual_desktop() -> PixelRect {
    // SAFETY: plain queries without pointers.
    unsafe {
        let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
        PixelRect {
            left,
            top,
            right: left + GetSystemMetrics(SM_CXVIRTUALSCREEN),
            bottom: top + GetSystemMetrics(SM_CYVIRTUALSCREEN),
        }
    }
}
