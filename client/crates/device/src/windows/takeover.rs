//! Which events seen by the low-level hooks are the person's own: everything except what this crate injected.

use crate::platform::{KeyKind, PersonInput};

/// `dwExtraInfo` of every event `input.rs` injects ("AHUB" in ASCII). An injected event with another value (an
/// on-screen keyboard, a remote-support tool) still counts as the person's: someone is using the computer by other
/// means. It fits in 32 bits, which is all a 32-bit hook sees, and stays clear of the pen and touch signature Windows
/// keeps in the same field (0xFF5157xx).
pub const INJECTED_MARK: usize = 0x4148_5542;

// Message numbers from WinUser.h, as plain numbers so the rules below are testable on any OS.
const WM_KEYDOWN: u32 = 0x0100;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_MOUSEMOVE: u32 = 0x0200;
const VK_ESCAPE: u32 = 0x1B;

/// How a hook saw an event: `injected` is the hook's injected flag, `extra_info` the event's `dwExtraInfo`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Origin {
    pub injected: bool,
    pub extra_info: usize,
}

impl Origin {
    /// Only an event that Windows flags as injected and that carries the mark came from this crate; a real device
    /// cannot set the mark, and the flag cannot be cleared by an injector.
    fn is_ours(self) -> bool {
        self.injected && self.extra_info == INJECTED_MARK
    }
}

/// The person's input for a low-level mouse hook message, or `None` for this crate's own.
pub fn mouse_report(message: u32, origin: Origin) -> Option<PersonInput> {
    if origin.is_ours() {
        return None;
    }
    Some(if message == WM_MOUSEMOVE {
        PersonInput::MouseMoved
    } else {
        PersonInput::MouseUsed
    })
}

/// The person's input for a low-level keyboard hook message, or `None` for this crate's own and for key releases.
pub fn key_report(message: u32, virtual_key: u32, origin: Origin) -> Option<PersonInput> {
    if origin.is_ours() || !matches!(message, WM_KEYDOWN | WM_SYSKEYDOWN) {
        return None;
    }
    Some(PersonInput::KeyDown(if virtual_key == VK_ESCAPE {
        KeyKind::Escape
    } else {
        KeyKind::Other
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const HARDWARE: Origin = Origin {
        injected: false,
        extra_info: 0,
    };
    const OURS: Origin = Origin {
        injected: true,
        extra_info: INJECTED_MARK,
    };
    const OTHER_INJECTOR: Origin = Origin {
        injected: true,
        extra_info: 0,
    };
    const WM_LBUTTONDOWN: u32 = 0x0201;
    const WM_MOUSEWHEEL: u32 = 0x020A;
    const WM_KEYUP: u32 = 0x0101;
    const VK_A: u32 = 0x41;

    #[test]
    fn events_this_crate_injected_are_not_the_person() {
        assert_eq!(mouse_report(WM_MOUSEMOVE, OURS), None);
        assert_eq!(mouse_report(WM_LBUTTONDOWN, OURS), None);
        assert_eq!(key_report(WM_KEYDOWN, VK_ESCAPE, OURS), None);
    }

    #[test]
    fn real_mouse_movement_clicks_and_wheel_turns_are_the_person() {
        assert_eq!(
            mouse_report(WM_MOUSEMOVE, HARDWARE),
            Some(PersonInput::MouseMoved)
        );
        assert_eq!(
            mouse_report(WM_LBUTTONDOWN, HARDWARE),
            Some(PersonInput::MouseUsed)
        );
        assert_eq!(
            mouse_report(WM_MOUSEWHEEL, HARDWARE),
            Some(PersonInput::MouseUsed)
        );
    }

    #[test]
    fn key_presses_are_reported_with_escape_told_apart_and_releases_ignored() {
        assert_eq!(
            key_report(WM_KEYDOWN, VK_ESCAPE, HARDWARE),
            Some(PersonInput::KeyDown(KeyKind::Escape))
        );
        assert_eq!(
            key_report(WM_SYSKEYDOWN, VK_A, HARDWARE),
            Some(PersonInput::KeyDown(KeyKind::Other))
        );
        assert_eq!(key_report(WM_KEYUP, VK_A, HARDWARE), None);
    }

    #[test]
    fn a_hardware_event_with_our_mark_and_another_injector_without_it_both_count() {
        let spoofed = Origin {
            injected: false,
            extra_info: INJECTED_MARK,
        };
        assert_eq!(
            mouse_report(WM_MOUSEMOVE, spoofed),
            Some(PersonInput::MouseMoved)
        );
        assert_eq!(
            key_report(WM_KEYDOWN, VK_A, OTHER_INJECTOR),
            Some(PersonInput::KeyDown(KeyKind::Other))
        );
    }
}
