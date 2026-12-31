use objc2_core_graphics::{
    CGDisplayBounds, CGDisplayCopyDisplayMode, CGDisplayMode, CGMainDisplayID,
};

use crate::error::{DeviceError, Result};
use crate::geometry::{Display, DisplayId, OsPoint, PxSize};

/// The main display (the one with the menu bar) is the shared one. Its pixel size comes from the current display
/// mode, so a Retina display gives its real pixels and a scale of 2.
pub(super) fn main_display() -> Result<Display> {
    let id = CGMainDisplayID();
    let bounds = CGDisplayBounds(id);
    let mode = CGDisplayCopyDisplayMode(id).ok_or_else(|| {
        DeviceError::os("CGDisplayCopyDisplayMode", "no mode for the main display")
    })?;
    let width = CGDisplayMode::pixel_width(Some(&mode));
    let height = CGDisplayMode::pixel_height(Some(&mode));
    if width == 0 || height == 0 || bounds.size.width <= 0.0 {
        return Err(DeviceError::os(
            "CGDisplayBounds",
            "the main display has no size",
        ));
    }
    Ok(Display {
        id: DisplayId(u64::from(id)),
        origin: OsPoint {
            x: bounds.origin.x,
            y: bounds.origin.y,
        },
        size: PxSize {
            width: width as u32,
            height: height as u32,
        },
        scale: width as f64 / bounds.size.width,
    })
}
