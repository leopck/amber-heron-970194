//! Input injection with `SendInput`: absolute pointer positions over the whole virtual desktop, keys as scan codes, text
//! as UTF-16 units. A batch goes in with one call, so the person's own input cannot land in the middle of it.

use windows::Win32::Foundation::POINT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE,
    MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};

use super::display::{PhysicalPixels, virtual_desktop};
use super::geometry::{PixelRect, horizontal_wheel_data, normalized_point, vertical_wheel_data};
use super::input_target::{self, InputRefusal};
use super::keys::scan_code;
use super::takeover::INJECTED_MARK;
use crate::geometry::OsPoint;
use crate::keys::KeyCode;
use crate::platform::{MouseButton, OsInput};

#[derive(Debug, thiserror::Error)]
pub enum InjectError {
    #[error(transparent)]
    Refused(#[from] InputRefusal),
    #[error("Windows accepted only {sent} of {total} input events: {cause}")]
    Dropped {
        sent: u32,
        total: usize,
        cause: windows::core::Error,
    },
}

/// Injects `events` in order, after checking that Windows will deliver them: input for an app running as administrator
/// or for the secure desktop is refused here instead of vanishing.
pub fn inject(events: &[OsInput]) -> Result<(), InjectError> {
    let _pixels = PhysicalPixels::enter();
    check_targets(events)?;
    let batch = Batch::new();
    let inputs: Vec<INPUT> = events
        .iter()
        .flat_map(|event| batch.inputs(event))
        .collect();
    send(&inputs)
}

/// Checks where presses, wheel turns, keys and text would go. Moves and releases always pass: a release only ends what
/// a press started, and must not leave a button or key held down because the pointer now rests on a refused window.
fn check_targets(events: &[OsInput]) -> Result<(), InputRefusal> {
    let mut keyboard_checked = false;
    for event in events {
        match event {
            OsInput::Move(_)
            | OsInput::Button { down: false, .. }
            | OsInput::Key { down: false, .. } => {}
            OsInput::Button { at, .. } | OsInput::Wheel { at, .. } => {
                input_target::check_pointer_target(pixel_point(*at))?
            }
            OsInput::Key { .. } | OsInput::Text(_) if !keyboard_checked => {
                input_target::check_keyboard_target()?;
                keyboard_checked = true;
            }
            OsInput::Key { .. } | OsInput::Text(_) => {}
        }
    }
    Ok(())
}

fn send(inputs: &[INPUT]) -> Result<(), InjectError> {
    if inputs.is_empty() {
        return Ok(());
    }
    // SAFETY: `inputs` is a valid slice of fully initialised INPUT structures of the size passed.
    let sent = unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
    if sent as usize == inputs.len() {
        return Ok(());
    }
    Err(InjectError::Dropped {
        sent,
        total: inputs.len(),
        cause: windows::core::Error::from_thread(),
    })
}

/// A virtual-desktop pixel from an OS point; on Windows OS units are already pixels.
fn pixel_point(point: OsPoint) -> POINT {
    POINT {
        x: point.x.round() as i32,
        y: point.y.round() as i32,
    }
}

/// What every event of one batch shares: the virtual desktop it is aimed at and the person's button layout.
struct Batch {
    desktop: PixelRect,
    /// Left-handed setting: the physical right button is the primary one.
    buttons_swapped: bool,
}

impl Batch {
    fn new() -> Self {
        // SAFETY: plain query.
        let buttons_swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        Self {
            desktop: virtual_desktop(),
            buttons_swapped,
        }
    }

    fn inputs(&self, event: &OsInput) -> Vec<INPUT> {
        match event {
            OsInput::Move(at) => vec![self.pointer(*at, MOUSE_EVENT_FLAGS(0), 0)],
            OsInput::Button {
                at, button, down, ..
            } => vec![self.pointer(*at, self.button_flag(*button, *down), 0)],
            OsInput::Wheel { at, dx, dy } => self.wheel(*at, *dx, *dy),
            OsInput::Key { key, down } => vec![key_input(*key, *down)],
            OsInput::Text(text) => text
                .encode_utf16()
                .flat_map(|unit| [unicode_input(unit, true), unicode_input(unit, false)])
                .collect(),
        }
    }

    /// A pointer event at `at`, moving there first in the same event so the action lands where it was aimed.
    fn pointer(&self, at: OsPoint, flags: MOUSE_EVENT_FLAGS, wheel: i32) -> INPUT {
        let point = pixel_point(at);
        let (dx, dy) = normalized_point(point.x, point.y, self.desktop);
        mouse_input(MOUSEINPUT {
            dx,
            dy,
            // A negative wheel amount travels in this unsigned field as its two's complement, as Windows expects.
            mouseData: wheel as u32,
            dwFlags: flags | MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
            time: 0,
            dwExtraInfo: INJECTED_MARK,
        })
    }

    fn wheel(&self, at: OsPoint, dx: i32, dy: i32) -> Vec<INPUT> {
        let mut inputs = Vec::with_capacity(2);
        if dy != 0 {
            inputs.push(self.pointer(at, MOUSEEVENTF_WHEEL, vertical_wheel_data(dy)));
        }
        if dx != 0 {
            inputs.push(self.pointer(at, MOUSEEVENTF_HWHEEL, horizontal_wheel_data(dx)));
        }
        inputs
    }

    /// The physical button for a logical one: the web's "left" is the primary button, which is the physical right one
    /// when the person swapped them.
    fn button_flag(&self, button: MouseButton, down: bool) -> MOUSE_EVENT_FLAGS {
        let physical = match (button, self.buttons_swapped) {
            (MouseButton::Left, true) => MouseButton::Right,
            (MouseButton::Right, true) => MouseButton::Left,
            (other, _) => other,
        };
        match (physical, down) {
            (MouseButton::Left, true) => MOUSEEVENTF_LEFTDOWN,
            (MouseButton::Left, false) => MOUSEEVENTF_LEFTUP,
            (MouseButton::Middle, true) => MOUSEEVENTF_MIDDLEDOWN,
            (MouseButton::Middle, false) => MOUSEEVENTF_MIDDLEUP,
            (MouseButton::Right, true) => MOUSEEVENTF_RIGHTDOWN,
            (MouseButton::Right, false) => MOUSEEVENTF_RIGHTUP,
        }
    }
}

fn mouse_input(mi: MOUSEINPUT) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi },
    }
}

fn keyboard_input(scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    let ki = KEYBDINPUT {
        wVk: VIRTUAL_KEY(0),
        wScan: scan,
        dwFlags: flags,
        time: 0,
        dwExtraInfo: INJECTED_MARK,
    };
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki },
    }
}

fn key_input(key: KeyCode, down: bool) -> INPUT {
    let scan = scan_code(key);
    let mut flags = KEYEVENTF_SCANCODE;
    if scan.extended {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    keyboard_input(scan.code, flags)
}

fn unicode_input(unit: u16, down: bool) -> INPUT {
    let flags = if down {
        KEYEVENTF_UNICODE
    } else {
        KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
    };
    keyboard_input(unit, flags)
}
