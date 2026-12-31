//! [`KeyCode`] (a physical key position, named as in the web's `KeyboardEvent.code`) to the scan code `SendInput` takes.
//!
//! Scan codes rather than virtual keys, so the person's own keyboard layout on the controlled PC decides which character a
//! key produces, the same as when they press it themselves. The values follow Chromium's table for Windows
//! (`ui/events/keycodes/dom/dom_code_data.inc`), which lists the codes after the keyboard driver translated them: that is
//! why Pause is 0x45 and NumLock is 0x45 with the extended flag.

use crate::keys::KeyCode;

/// One key as `SendInput` wants it: a set-1 scan code, with `extended` for the keys that come with an 0xE0 prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScanCode {
    pub code: u16,
    pub extended: bool,
}

const fn plain(code: u16) -> ScanCode {
    ScanCode {
        code,
        extended: false,
    }
}

const fn extended(code: u16) -> ScanCode {
    ScanCode {
        code,
        extended: true,
    }
}

pub fn scan_code(key: KeyCode) -> ScanCode {
    use KeyCode::*;
    match key {
        Escape => plain(0x01),
        Digit1 => plain(0x02),
        Digit2 => plain(0x03),
        Digit3 => plain(0x04),
        Digit4 => plain(0x05),
        Digit5 => plain(0x06),
        Digit6 => plain(0x07),
        Digit7 => plain(0x08),
        Digit8 => plain(0x09),
        Digit9 => plain(0x0A),
        Digit0 => plain(0x0B),
        Minus => plain(0x0C),
        Equal => plain(0x0D),
        Backspace => plain(0x0E),
        Tab => plain(0x0F),
        KeyQ => plain(0x10),
        KeyW => plain(0x11),
        KeyE => plain(0x12),
        KeyR => plain(0x13),
        KeyT => plain(0x14),
        KeyY => plain(0x15),
        KeyU => plain(0x16),
        KeyI => plain(0x17),
        KeyO => plain(0x18),
        KeyP => plain(0x19),
        BracketLeft => plain(0x1A),
        BracketRight => plain(0x1B),
        Enter => plain(0x1C),
        ControlLeft => plain(0x1D),
        KeyA => plain(0x1E),
        KeyS => plain(0x1F),
        KeyD => plain(0x20),
        KeyF => plain(0x21),
        KeyG => plain(0x22),
        KeyH => plain(0x23),
        KeyJ => plain(0x24),
        KeyK => plain(0x25),
        KeyL => plain(0x26),
        Semicolon => plain(0x27),
        Quote => plain(0x28),
        Backquote => plain(0x29),
        ShiftLeft => plain(0x2A),
        Backslash => plain(0x2B),
        KeyZ => plain(0x2C),
        KeyX => plain(0x2D),
        KeyC => plain(0x2E),
        KeyV => plain(0x2F),
        KeyB => plain(0x30),
        KeyN => plain(0x31),
        KeyM => plain(0x32),
        Comma => plain(0x33),
        Period => plain(0x34),
        Slash => plain(0x35),
        ShiftRight => plain(0x36),
        NumpadMultiply => plain(0x37),
        AltLeft => plain(0x38),
        Space => plain(0x39),
        CapsLock => plain(0x3A),
        F1 => plain(0x3B),
        F2 => plain(0x3C),
        F3 => plain(0x3D),
        F4 => plain(0x3E),
        F5 => plain(0x3F),
        F6 => plain(0x40),
        F7 => plain(0x41),
        F8 => plain(0x42),
        F9 => plain(0x43),
        F10 => plain(0x44),
        Pause => plain(0x45),
        ScrollLock => plain(0x46),
        Numpad7 => plain(0x47),
        Numpad8 => plain(0x48),
        Numpad9 => plain(0x49),
        NumpadSubtract => plain(0x4A),
        Numpad4 => plain(0x4B),
        Numpad5 => plain(0x4C),
        Numpad6 => plain(0x4D),
        NumpadAdd => plain(0x4E),
        Numpad1 => plain(0x4F),
        Numpad2 => plain(0x50),
        Numpad3 => plain(0x51),
        Numpad0 => plain(0x52),
        NumpadDecimal => plain(0x53),
        IntlBackslash => plain(0x56),
        F11 => plain(0x57),
        F12 => plain(0x58),
        NumpadEqual => plain(0x59),
        F13 => plain(0x64),
        F14 => plain(0x65),
        F15 => plain(0x66),
        F16 => plain(0x67),
        F17 => plain(0x68),
        F18 => plain(0x69),
        F19 => plain(0x6A),
        F20 => plain(0x6B),
        Lang2 => plain(0x71),
        Lang1 => plain(0x72),
        IntlRo => plain(0x73),
        IntlYen => plain(0x7D),
        NumpadComma => plain(0x7E),
        NumpadEnter => extended(0x1C),
        ControlRight => extended(0x1D),
        AudioVolumeMute => extended(0x20),
        AudioVolumeDown => extended(0x2E),
        AudioVolumeUp => extended(0x30),
        NumpadDivide => extended(0x35),
        PrintScreen => extended(0x37),
        AltRight => extended(0x38),
        NumLock => extended(0x45),
        Home => extended(0x47),
        ArrowUp => extended(0x48),
        PageUp => extended(0x49),
        ArrowLeft => extended(0x4B),
        ArrowRight => extended(0x4D),
        End => extended(0x4F),
        ArrowDown => extended(0x50),
        PageDown => extended(0x51),
        Insert => extended(0x52),
        Delete => extended(0x53),
        MetaLeft => extended(0x5B),
        MetaRight => extended(0x5C),
        ContextMenu => extended(0x5D),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_follow_the_physical_qwerty_rows() {
        assert_eq!(scan_code(KeyCode::KeyQ), plain(0x10));
        assert_eq!(scan_code(KeyCode::KeyA), plain(0x1E));
        assert_eq!(scan_code(KeyCode::KeyZ), plain(0x2C));
        assert_eq!(scan_code(KeyCode::KeyM), plain(0x32));
    }

    #[test]
    fn navigation_keys_carry_the_extended_flag_and_their_numpad_twins_do_not() {
        assert_eq!(scan_code(KeyCode::ArrowLeft), extended(0x4B));
        assert_eq!(scan_code(KeyCode::Numpad4), plain(0x4B));
        assert_eq!(scan_code(KeyCode::Delete), extended(0x53));
        assert_eq!(scan_code(KeyCode::NumpadDecimal), plain(0x53));
        assert_eq!(scan_code(KeyCode::NumpadEnter), extended(0x1C));
        assert_eq!(scan_code(KeyCode::Enter), plain(0x1C));
    }

    #[test]
    fn right_hand_modifiers_differ_from_left_ones() {
        assert_eq!(scan_code(KeyCode::ControlLeft), plain(0x1D));
        assert_eq!(scan_code(KeyCode::ControlRight), extended(0x1D));
        assert_eq!(scan_code(KeyCode::AltRight), extended(0x38));
        assert_eq!(scan_code(KeyCode::ShiftRight), plain(0x36));
        assert_eq!(scan_code(KeyCode::MetaLeft), extended(0x5B));
    }

    #[test]
    fn pause_and_num_lock_use_the_codes_windows_reports_after_translation() {
        assert_eq!(scan_code(KeyCode::Pause), plain(0x45));
        assert_eq!(scan_code(KeyCode::NumLock), extended(0x45));
    }

    #[test]
    fn no_two_keys_share_a_scan_code() {
        let mut seen = std::collections::BTreeMap::new();
        for &key in KeyCode::ALL {
            let scan = scan_code(key);
            if let Some(other) = seen.insert((scan.code, scan.extended), key) {
                panic!("{key:?} and {other:?} share {scan:?}");
            }
        }
    }
}
