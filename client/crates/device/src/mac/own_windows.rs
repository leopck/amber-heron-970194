//! Keeps injected input out of AgentHub's own windows, so no agent and no other device can answer its questions,
//! change its settings or start its assistant.
use std::ffi::c_void;

use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CFDictionary, CFNumber, CFString, CFType, CGRect};
use objc2_core_graphics::{
    CGRectMakeWithDictionaryRepresentation, CGWindowListCopyWindowInfo, CGWindowListOption,
    kCGWindowAlpha, kCGWindowBounds, kCGWindowNumber, kCGWindowOwnerPID,
};

use crate::error::{DeviceError, Result};
use crate::geometry::OsPoint;
use crate::platform::OsInput;

const REFUSAL: &str = "AgentHub's own windows cannot be used by agents or from another device";

/// Refuses `input` when it would reach one of this app's windows. Releases always pass, so nothing stays pressed;
/// `overlay` are the click-through windows that a click passes through to the app below.
pub(super) fn check(input: &OsInput, overlay: &[u32]) -> Result<()> {
    let ours = match input {
        OsInput::Move(_)
        | OsInput::Button { down: false, .. }
        | OsInput::Key { down: false, .. } => false,
        OsInput::Button { at, .. } | OsInput::Wheel { at, .. } => {
            window_owner_at(*at, overlay) == Some(own_pid())
        }
        OsInput::Key { .. } | OsInput::Text(_) => frontmost_pid() == Some(own_pid()),
    };
    if ours {
        Err(DeviceError::Blocked(REFUSAL.into()))
    } else {
        Ok(())
    }
}

fn own_pid() -> i64 {
    i64::from(std::process::id())
}

fn frontmost_pid() -> Option<i64> {
    NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|app| i64::from(app.processIdentifier()))
}

/// The process that owns the frontmost visible window at `at`, leaving out the `overlay` windows.
fn window_owner_at(at: OsPoint, overlay: &[u32]) -> Option<i64> {
    let option =
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements;
    let windows = CGWindowListCopyWindowInfo(option, 0)?;
    (0..windows.count()).find_map(|i| {
        // SAFETY: the window list holds one CFDictionary per window, front to back.
        let window = unsafe { windows.value_at_index(i).cast::<CFDictionary>().as_ref() }?;
        let number = |key: &CFString| value(window, key)?.downcast_ref::<CFNumber>()?.as_f64();
        let id = number(unsafe { kCGWindowNumber })?;
        if overlay.iter().any(|&o| f64::from(o) == id)
            || number(unsafe { kCGWindowAlpha }) == Some(0.0)
        {
            return None;
        }
        let bounds = value(window, unsafe { kCGWindowBounds })?.downcast_ref::<CFDictionary>()?;
        let mut rect = CGRect::default();
        // SAFETY: `bounds` is the dictionary form of a CGRect.
        if !unsafe { CGRectMakeWithDictionaryRepresentation(Some(bounds), &mut rect) }
            || !contains(rect, at)
        {
            return None;
        }
        number(unsafe { kCGWindowOwnerPID }).map(|pid| pid as i64)
    })
}

fn value<'a>(dictionary: &'a CFDictionary, key: &CFString) -> Option<&'a CFType> {
    // SAFETY: window dictionaries are keyed by CFStrings and hold CF objects.
    unsafe {
        dictionary
            .value((key as *const CFString).cast::<c_void>())
            .cast::<CFType>()
            .as_ref()
    }
}

fn contains(rect: CGRect, at: OsPoint) -> bool {
    at.x >= rect.origin.x
        && at.y >= rect.origin.y
        && at.x < rect.origin.x + rect.size.width
        && at.y < rect.origin.y + rect.size.height
}
