use objc2_application_services::{
    AXIsProcessTrusted, AXIsProcessTrustedWithOptions, kAXTrustedCheckOptionPrompt,
};
use objc2_core_foundation::{CFBoolean, CFDictionary};
use objc2_core_graphics::{CGPreflightScreenCaptureAccess, CGRequestScreenCaptureAccess};

use crate::platform::{Permission, Permissions};

/// Screen Recording and Accessibility, as macOS has them now. Neither call prompts.
pub(super) fn current() -> Permissions {
    // SAFETY: AXIsProcessTrusted takes no arguments and only reads this process's trust.
    let control = unsafe { AXIsProcessTrusted() };
    Permissions {
        screen_capture: CGPreflightScreenCaptureAccess(),
        control,
    }
}

/// Shows macOS's own prompt, which leads to the right page of System Settings.
pub(super) fn request(permission: Permission) {
    match permission {
        Permission::ScreenCapture => {
            CGRequestScreenCaptureAccess();
        }
        Permission::Control => {
            // SAFETY: kAXTrustedCheckOptionPrompt is a CFString constant, and the dictionary holds CF objects only.
            unsafe {
                let options = CFDictionary::from_slices(
                    &[kAXTrustedCheckOptionPrompt],
                    &[CFBoolean::new(true)],
                );
                AXIsProcessTrustedWithOptions(Some(options.as_opaque()));
            }
        }
    }
}
