//! The shared display (the primary monitor) and the virtual desktop around it, in physical pixels.

use windows::Win32::Foundation::{POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
    MONITORINFO, MONITORINFOEXW, MonitorFromPoint,
};
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EDD_GET_DEVICE_INTERFACE_NAME, GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};
use windows::core::PCWSTR;

use super::geometry::{PixelRect, monitor_id_hash};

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
    /// The same number for the same physical monitor, whatever its size or position: two equally large monitors that
    /// swap places as the primary one get different numbers.
    pub id: u64,
}

fn wide_text(units: &[u16]) -> String {
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

/// The device interface name of the first monitor attached to the adapter output `device` (`\\.\DISPLAYn`), which
/// names the physical monitor and its port; `None` when Windows lists no monitor there.
fn monitor_interface_name(device: &[u16; 32]) -> Option<String> {
    let mut monitor = DISPLAY_DEVICEW {
        cb: size_of::<DISPLAY_DEVICEW>() as u32,
        ..Default::default()
    };
    // SAFETY: `device` is NUL-terminated (it comes from MONITORINFOEXW) and `monitor` is a properly sized out-parameter.
    let found = unsafe {
        EnumDisplayDevicesW(
            PCWSTR(device.as_ptr()),
            0,
            &mut monitor,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
    };
    let name = wide_text(&monitor.DeviceID);
    (found.as_bool() && !name.is_empty()).then_some(name)
}

/// The number of `handle`'s monitor: a hash of its device interface name, or of its `\\.\DISPLAYn` name when it has
/// none (a virtual or remote display).
fn monitor_id(handle: HMONITOR) -> Result<u64, DisplayError> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `info` is a MONITORINFOEXW whose size field says so, as GetMonitorInfoW requires for the device name.
    unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo).ok()? };
    let name = monitor_interface_name(&info.szDevice).unwrap_or_else(|| wide_text(&info.szDevice));
    Ok(monitor_id_hash(&name))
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
            id: monitor_id(handle)?,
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
