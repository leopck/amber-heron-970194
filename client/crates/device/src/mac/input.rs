//! Input through CGEvent, posted at the HID level as if it came from a mouse and keyboard. Every event carries
//! [`INJECTED_MARK`], which is how the event tap in `watch` tells it apart from the person's own input.
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation,
    CGEventType, CGMouseButton, CGScrollEventUnit,
};

use super::keycodes::virtual_key;
use crate::error::{DeviceError, Result};
use crate::geometry::OsPoint;
use crate::keys::KeyCode;
use crate::platform::{MouseButton, OsInput};

/// Written into `kCGEventSourceUserData` of every injected event ("AGHUB" in ASCII).
pub(super) const INJECTED_MARK: i64 = 0x41_4748_5542;

/// CGEventKeyboardSetUnicodeString takes at most this many UTF-16 units per event.
const MAX_UNITS_PER_EVENT: usize = 20;

/// The button number of the middle button in `kCGMouseEventButtonNumber`.
const MIDDLE_BUTTON_NUMBER: i64 = 2;

/// What injected input holds down, so that later events carry the right modifier flags and drag types.
#[derive(Default)]
pub(super) struct Injector {
    buttons: Vec<MouseButton>,
    modifiers: Vec<KeyCode>,
}

impl Injector {
    pub fn inject(&mut self, input: &OsInput) -> Result<()> {
        let source = CGEventSource::new(CGEventSourceStateID::Private)
            .ok_or_else(|| DeviceError::os("CGEventSourceCreate", "no event source"))?;
        CGEventSource::set_user_data(Some(&source), INJECTED_MARK);
        match input {
            OsInput::Move(at) => self.post_move(&source, *at),
            OsInput::Button {
                at,
                button,
                down,
                clicks,
            } => self.post_button(&source, *at, *button, *down, *clicks),
            OsInput::Wheel { at, dx, dy } => self.post_wheel(&source, *at, *dx, *dy),
            OsInput::Key { key, down } => self.post_key(&source, *key, *down),
            OsInput::Text(text) => post_text(&source, text),
        }
    }

    fn post_move(&self, source: &CGEventSource, at: OsPoint) -> Result<()> {
        let (kind, button) = match self.buttons.first() {
            Some(MouseButton::Left) => (CGEventType::LeftMouseDragged, MouseButton::Left),
            Some(MouseButton::Right) => (CGEventType::RightMouseDragged, MouseButton::Right),
            Some(MouseButton::Middle) => (CGEventType::OtherMouseDragged, MouseButton::Middle),
            None => (CGEventType::MouseMoved, MouseButton::Left),
        };
        let event = mouse_event(source, kind, at, button)?;
        self.post(&event);
        Ok(())
    }

    fn post_button(
        &mut self,
        source: &CGEventSource,
        at: OsPoint,
        button: MouseButton,
        down: bool,
        clicks: u8,
    ) -> Result<()> {
        let kind = match (button, down) {
            (MouseButton::Left, true) => CGEventType::LeftMouseDown,
            (MouseButton::Left, false) => CGEventType::LeftMouseUp,
            (MouseButton::Right, true) => CGEventType::RightMouseDown,
            (MouseButton::Right, false) => CGEventType::RightMouseUp,
            (MouseButton::Middle, true) => CGEventType::OtherMouseDown,
            (MouseButton::Middle, false) => CGEventType::OtherMouseUp,
        };
        let event = mouse_event(source, kind, at, button)?;
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::MouseEventClickState,
            i64::from(clicks.max(1)),
        );
        self.buttons.retain(|&b| b != button);
        if down {
            self.buttons.push(button);
        }
        self.post(&event);
        Ok(())
    }

    fn post_wheel(&self, source: &CGEventSource, at: OsPoint, dx: i32, dy: i32) -> Result<()> {
        // CG counts positive as up and left, the wire as down and right.
        let event = CGEvent::new_scroll_wheel_event2(
            Some(source),
            CGScrollEventUnit::Pixel,
            2,
            -dy,
            -dx,
            0,
        )
        .ok_or_else(|| DeviceError::os("CGEventCreateScrollWheelEvent2", "no event"))?;
        CGEvent::set_location(Some(&event), point(at));
        self.post(&event);
        Ok(())
    }

    fn post_key(&mut self, source: &CGEventSource, key: KeyCode, down: bool) -> Result<()> {
        let code =
            virtual_key(key).ok_or_else(|| DeviceError::UnknownKey(key.code().to_owned()))?;
        let event = CGEvent::new_keyboard_event(Some(source), code, down)
            .ok_or_else(|| DeviceError::os("CGEventCreateKeyboardEvent", "no event"))?;
        if is_modifier(key) {
            self.modifiers.retain(|&m| m != key);
            if down {
                self.modifiers.push(key);
            }
            CGEvent::set_type(Some(&event), CGEventType::FlagsChanged);
        }
        self.post(&event);
        Ok(())
    }

    /// Posts `event` with the flags of the modifiers that injected input holds.
    fn post(&self, event: &CGEvent) {
        CGEvent::set_flags(Some(event), modifier_flags(&self.modifiers));
        CGEvent::set_integer_value_field(
            Some(event),
            CGEventField::EventSourceUserData,
            INJECTED_MARK,
        );
        CGEvent::post(CGEventTapLocation::HIDEventTap, Some(event));
    }
}

fn mouse_event(
    source: &CGEventSource,
    kind: CGEventType,
    at: OsPoint,
    button: MouseButton,
) -> Result<CFRetained<CGEvent>> {
    let cg_button = match button {
        MouseButton::Left => CGMouseButton::Left,
        MouseButton::Right => CGMouseButton::Right,
        MouseButton::Middle => CGMouseButton::Center,
    };
    let event = CGEvent::new_mouse_event(Some(source), kind, point(at), cg_button)
        .ok_or_else(|| DeviceError::os("CGEventCreateMouseEvent", "no event"))?;
    if button == MouseButton::Middle {
        CGEvent::set_integer_value_field(
            Some(&event),
            CGEventField::MouseEventButtonNumber,
            MIDDLE_BUTTON_NUMBER,
        );
    }
    Ok(event)
}

/// Types `text` as characters, independent of the keyboard layout. Modifiers are left out, so a held Command
/// cannot turn text into shortcuts.
fn post_text(source: &CGEventSource, text: &str) -> Result<()> {
    for chunk in utf16_chunks(text, MAX_UNITS_PER_EVENT) {
        for down in [true, false] {
            let event = CGEvent::new_keyboard_event(Some(source), 0, down)
                .ok_or_else(|| DeviceError::os("CGEventCreateKeyboardEvent", "no event"))?;
            // SAFETY: `chunk` is a live slice of `chunk.len()` UTF-16 units.
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(&event), chunk.len() as _, chunk.as_ptr())
            };
            CGEvent::set_flags(Some(&event), CGEventFlags::empty());
            CGEvent::set_integer_value_field(
                Some(&event),
                CGEventField::EventSourceUserData,
                INJECTED_MARK,
            );
            CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
        }
    }
    Ok(())
}

/// Modifier keys go to macOS as FlagsChanged events, not key presses.
fn is_modifier(key: KeyCode) -> bool {
    matches!(
        key,
        KeyCode::ShiftLeft
            | KeyCode::ShiftRight
            | KeyCode::ControlLeft
            | KeyCode::ControlRight
            | KeyCode::AltLeft
            | KeyCode::AltRight
            | KeyCode::MetaLeft
            | KeyCode::MetaRight
    )
}

fn point(at: OsPoint) -> CGPoint {
    CGPoint { x: at.x, y: at.y }
}

fn modifier_flags(modifiers: &[KeyCode]) -> CGEventFlags {
    modifiers.iter().fold(CGEventFlags::empty(), |flags, key| {
        flags
            | match key {
                KeyCode::ShiftLeft | KeyCode::ShiftRight => CGEventFlags::MaskShift,
                KeyCode::ControlLeft | KeyCode::ControlRight => CGEventFlags::MaskControl,
                KeyCode::AltLeft | KeyCode::AltRight => CGEventFlags::MaskAlternate,
                KeyCode::MetaLeft | KeyCode::MetaRight => CGEventFlags::MaskCommand,
                _ => CGEventFlags::empty(),
            }
    })
}

/// Splits `text` into pieces of at most `max` UTF-16 units without cutting a character in two.
fn utf16_chunks(text: &str, max: usize) -> Vec<Vec<u16>> {
    let mut chunks: Vec<Vec<u16>> = Vec::new();
    let mut units = [0u16; 2];
    for c in text.chars() {
        let encoded = c.encode_utf16(&mut units);
        match chunks.last_mut() {
            Some(chunk) if chunk.len() + encoded.len() <= max => chunk.extend_from_slice(encoded),
            _ => chunks.push(encoded.to_vec()),
        }
    }
    chunks
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_text_is_split_into_pieces_of_twenty_units() {
        let text = "a".repeat(45);
        let lengths: Vec<usize> = utf16_chunks(&text, MAX_UNITS_PER_EVENT)
            .iter()
            .map(Vec::len)
            .collect();
        assert_eq!(lengths, vec![20, 20, 5]);
    }

    #[test]
    fn a_character_outside_the_basic_plane_is_never_cut_in_two() {
        let text = format!("{}👋b", "a".repeat(19));
        let chunks = utf16_chunks(&text, MAX_UNITS_PER_EVENT);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), 19);
        assert_eq!(String::from_utf16(&chunks[1]).unwrap(), "👋b");
        let joined: Vec<u16> = chunks.concat();
        assert_eq!(String::from_utf16(&joined).unwrap(), text);
    }

    #[test]
    fn chinese_and_malay_text_round_trips() {
        let text = "Terima kasih, 谢谢你们的帮助!";
        let joined: Vec<u16> = utf16_chunks(text, MAX_UNITS_PER_EVENT).concat();
        assert_eq!(String::from_utf16(&joined).unwrap(), text);
    }

    #[test]
    fn held_modifiers_become_event_flags() {
        assert_eq!(modifier_flags(&[]), CGEventFlags::empty());
        assert_eq!(
            modifier_flags(&[KeyCode::MetaLeft, KeyCode::ShiftRight]),
            CGEventFlags::MaskCommand | CGEventFlags::MaskShift
        );
        assert_eq!(
            modifier_flags(&[KeyCode::AltRight, KeyCode::ControlLeft]),
            CGEventFlags::MaskAlternate | CGEventFlags::MaskControl
        );
    }
}
