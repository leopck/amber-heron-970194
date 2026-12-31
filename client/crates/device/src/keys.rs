//! Keys by physical position, named as in the web's `KeyboardEvent.code`, plus the combinations agents write
//! (`cmd+s`, `ctrl+shift+t`, `enter`). Each platform maps a [`KeyCode`] to its own key number.
use crate::error::{DeviceError, Result};

macro_rules! key_codes {
    ($($name:ident),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum KeyCode { $($name),* }

        impl KeyCode {
            pub const ALL: &'static [KeyCode] = &[$(KeyCode::$name),*];

            /// The `KeyboardEvent.code` name.
            pub fn code(self) -> &'static str {
                match self { $(KeyCode::$name => stringify!($name)),* }
            }
        }
    };
}

key_codes! {
    KeyA, KeyB, KeyC, KeyD, KeyE, KeyF, KeyG, KeyH, KeyI, KeyJ, KeyK, KeyL, KeyM,
    KeyN, KeyO, KeyP, KeyQ, KeyR, KeyS, KeyT, KeyU, KeyV, KeyW, KeyX, KeyY, KeyZ,
    Digit0, Digit1, Digit2, Digit3, Digit4, Digit5, Digit6, Digit7, Digit8, Digit9,
    Minus, Equal, BracketLeft, BracketRight, Backslash, IntlBackslash, Semicolon, Quote, Backquote,
    Comma, Period, Slash, IntlRo, IntlYen,
    Enter, Escape, Backspace, Tab, Space, CapsLock, ContextMenu,
    ShiftLeft, ShiftRight, ControlLeft, ControlRight, AltLeft, AltRight, MetaLeft, MetaRight,
    ArrowUp, ArrowDown, ArrowLeft, ArrowRight, Home, End, PageUp, PageDown, Insert, Delete,
    F1, F2, F3, F4, F5, F6, F7, F8, F9, F10, F11, F12, F13, F14, F15, F16, F17, F18, F19, F20,
    Numpad0, Numpad1, Numpad2, Numpad3, Numpad4, Numpad5, Numpad6, Numpad7, Numpad8, Numpad9,
    NumpadAdd, NumpadSubtract, NumpadMultiply, NumpadDivide, NumpadDecimal, NumpadEnter, NumpadEqual,
    NumpadComma, NumLock, ScrollLock, Pause, PrintScreen,
    AudioVolumeUp, AudioVolumeDown, AudioVolumeMute, Lang1, Lang2,
}

impl KeyCode {
    /// Parses a `KeyboardEvent.code` such as `KeyA` or `ShiftLeft`.
    pub fn from_code(code: &str) -> Result<Self> {
        KeyCode::ALL
            .iter()
            .copied()
            .find(|key| key.code() == code)
            .ok_or_else(|| DeviceError::UnknownKey(code.to_owned()))
    }
}

/// Modifiers held while `key` is pressed, in the order they go down.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyCombo {
    pub modifiers: Vec<KeyCode>,
    pub key: KeyCode,
}

impl KeyCombo {
    /// Parses what an agent writes: names joined with `+`, any case (`cmd+shift+t`, `Enter`, `ctrl+plus`).
    pub fn parse(keys: &str) -> Result<Self> {
        let unknown = || DeviceError::UnknownKey(keys.to_owned());
        let lower = keys.trim().to_lowercase();
        // A trailing "++" is the plus key itself.
        let (names, plus_key) = match lower.strip_suffix("++") {
            Some(rest) => (rest, true),
            None => (lower.as_str(), false),
        };
        let mut parts: Vec<&str> = names.split('+').map(str::trim).collect();
        let last = if plus_key {
            "plus"
        } else {
            parts.pop().filter(|p| !p.is_empty()).ok_or_else(unknown)?
        };
        let mut modifiers = parts
            .into_iter()
            .filter(|p| !p.is_empty())
            .map(modifier_named)
            .collect::<Option<Vec<_>>>()
            .ok_or_else(unknown)?;
        let key = key_named(last).ok_or_else(unknown)?;
        if last == "plus" && !modifiers.contains(&KeyCode::ShiftLeft) {
            modifiers.push(KeyCode::ShiftLeft);
        }
        Ok(Self { modifiers, key })
    }

    /// The presses and releases that make this combination.
    pub fn strokes(&self) -> Vec<(KeyCode, bool)> {
        let downs = self
            .modifiers
            .iter()
            .map(|&m| (m, true))
            .chain([(self.key, true), (self.key, false)]);
        downs
            .chain(self.modifiers.iter().rev().map(|&m| (m, false)))
            .collect()
    }
}

/// The key agents mean by "cmd": they write cmd+c for copy everywhere, which is Ctrl+C on Windows.
const COMMAND: KeyCode = if cfg!(windows) {
    KeyCode::ControlLeft
} else {
    KeyCode::MetaLeft
};

fn modifier_named(name: &str) -> Option<KeyCode> {
    Some(match name {
        "cmd" | "command" => COMMAND,
        "meta" | "super" | "win" | "windows" => KeyCode::MetaLeft,
        "ctrl" | "control" => KeyCode::ControlLeft,
        "alt" | "option" | "opt" => KeyCode::AltLeft,
        "shift" => KeyCode::ShiftLeft,
        _ => return None,
    })
}

fn key_named(name: &str) -> Option<KeyCode> {
    named_key(name)
        .or_else(|| single_character_key(name))
        .or_else(|| {
            KeyCode::ALL
                .iter()
                .copied()
                .find(|key| key.code().eq_ignore_ascii_case(name))
        })
        .or_else(|| modifier_named(name))
}

fn named_key(name: &str) -> Option<KeyCode> {
    Some(match name {
        "enter" | "return" => KeyCode::Enter,
        "esc" | "escape" => KeyCode::Escape,
        "tab" => KeyCode::Tab,
        "space" | "spacebar" => KeyCode::Space,
        "backspace" => KeyCode::Backspace,
        "delete" | "del" => KeyCode::Delete,
        "insert" | "ins" => KeyCode::Insert,
        "up" => KeyCode::ArrowUp,
        "down" => KeyCode::ArrowDown,
        "left" => KeyCode::ArrowLeft,
        "right" => KeyCode::ArrowRight,
        "pgup" => KeyCode::PageUp,
        "pgdn" => KeyCode::PageDown,
        "plus" => KeyCode::Equal,
        "minus" => KeyCode::Minus,
        "menu" => KeyCode::ContextMenu,
        _ => return None,
    })
}

/// The key that types `name` on a US layout without Shift.
fn single_character_key(name: &str) -> Option<KeyCode> {
    let mut chars = name.chars();
    let (c, None) = (chars.next()?, chars.next()) else {
        return None;
    };
    let index = |base: char| (c as u32 - base as u32) as usize;
    Some(match c {
        'a'..='z' => KeyCode::ALL[index('a')],
        '0'..='9' => KeyCode::ALL[KeyCode::Digit0 as usize + index('0')],
        '-' => KeyCode::Minus,
        '=' => KeyCode::Equal,
        '[' => KeyCode::BracketLeft,
        ']' => KeyCode::BracketRight,
        '\\' => KeyCode::Backslash,
        ';' => KeyCode::Semicolon,
        '\'' => KeyCode::Quote,
        '`' => KeyCode::Backquote,
        ',' => KeyCode::Comma,
        '.' => KeyCode::Period,
        '/' => KeyCode::Slash,
        ' ' => KeyCode::Space,
        _ => return None,
    })
}

/// A piece of text to type: characters go in as text, line breaks and tabs as key presses, because many apps
/// ignore a typed "\n".
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextPiece<'a> {
    Chars(&'a str),
    Key(KeyCode),
}

pub fn text_pieces(text: &str) -> Vec<TextPiece<'_>> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let key = match c {
            '\n' => KeyCode::Enter,
            '\r' => {
                if chars.peek().is_some_and(|&(_, next)| next == '\n') {
                    chars.next();
                }
                KeyCode::Enter
            }
            '\t' => KeyCode::Tab,
            _ => continue,
        };
        if start < i {
            pieces.push(TextPiece::Chars(&text[start..i]));
        }
        pieces.push(TextPiece::Key(key));
        start = chars.peek().map_or(text.len(), |&(next, _)| next);
    }
    if start < text.len() {
        pieces.push(TextPiece::Chars(&text[start..]));
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::*;

    #[test]
    fn web_codes_parse_to_their_keys() {
        assert_eq!(KeyCode::from_code("KeyA").unwrap(), KeyA);
        assert_eq!(KeyCode::from_code("Digit7").unwrap(), Digit7);
        assert_eq!(KeyCode::from_code("ShiftRight").unwrap(), ShiftRight);
        assert_eq!(KeyCode::from_code("NumpadEnter").unwrap(), NumpadEnter);
        for &key in KeyCode::ALL {
            assert_eq!(KeyCode::from_code(key.code()).unwrap(), key);
        }
    }

    #[test]
    fn unknown_web_codes_are_refused() {
        assert!(
            matches!(KeyCode::from_code("keya"), Err(DeviceError::UnknownKey(code)) if code == "keya")
        );
        assert!(KeyCode::from_code("Hyper").is_err());
    }

    #[test]
    fn a_combination_presses_modifiers_first_and_releases_them_last() {
        let combo = KeyCombo::parse("ctrl+shift+t").unwrap();
        assert_eq!(
            combo,
            KeyCombo {
                modifiers: vec![ControlLeft, ShiftLeft],
                key: KeyT
            }
        );
        assert_eq!(
            combo.strokes(),
            vec![
                (ControlLeft, true),
                (ShiftLeft, true),
                (KeyT, true),
                (KeyT, false),
                (ShiftLeft, false),
                (ControlLeft, false)
            ]
        );
    }

    #[test]
    fn agents_key_names_map_to_codes() {
        let key = |keys: &str| KeyCombo::parse(keys).unwrap();
        assert_eq!(key("enter").key, Enter);
        assert_eq!(key("Return").key, Enter);
        assert_eq!(key("escape").key, Escape);
        assert_eq!(
            key("ctrl+c"),
            KeyCombo {
                modifiers: vec![ControlLeft],
                key: KeyC
            }
        );
        assert_eq!(
            key("option+left"),
            KeyCombo {
                modifiers: vec![AltLeft],
                key: ArrowLeft
            }
        );
        assert_eq!(key("alt+f4").key, F4);
        assert_eq!(key("cmd+5").key, Digit5);
        assert_eq!(key("cmd+/").key, Slash);
        assert_eq!(key("pagedown").key, PageDown);
        assert_eq!(key("numpad5").key, Numpad5);
        assert_eq!(key("shift").key, ShiftLeft);
        assert_eq!(key(" cmd + s ").key, KeyS);
    }

    #[test]
    fn cmd_is_the_command_key_on_a_mac_and_ctrl_on_windows() {
        let expected = if cfg!(windows) { ControlLeft } else { MetaLeft };
        assert_eq!(
            KeyCombo::parse("cmd+c").unwrap(),
            KeyCombo {
                modifiers: vec![expected],
                key: KeyC
            }
        );
        assert_eq!(
            KeyCombo::parse("win+d").unwrap(),
            KeyCombo {
                modifiers: vec![MetaLeft],
                key: KeyD
            }
        );
    }

    #[test]
    fn the_plus_key_is_shift_and_equal() {
        assert_eq!(
            KeyCombo::parse("alt++").unwrap(),
            KeyCombo {
                modifiers: vec![AltLeft, ShiftLeft],
                key: Equal
            }
        );
        assert_eq!(
            KeyCombo::parse("ctrl+plus").unwrap(),
            KeyCombo {
                modifiers: vec![ControlLeft, ShiftLeft],
                key: Equal
            }
        );
    }

    #[test]
    fn unknown_names_are_refused() {
        for keys in ["", "cmd+", "hyper+a", "cmd+banana", "+"] {
            assert!(
                matches!(KeyCombo::parse(keys), Err(DeviceError::UnknownKey(_))),
                "{keys:?}"
            );
        }
    }

    #[test]
    fn line_breaks_and_tabs_become_key_presses() {
        assert_eq!(
            text_pieces("Hi\r\nthere\tyou\n"),
            vec![
                TextPiece::Chars("Hi"),
                TextPiece::Key(Enter),
                TextPiece::Chars("there"),
                TextPiece::Key(Tab),
                TextPiece::Chars("you"),
                TextPiece::Key(Enter)
            ]
        );
        assert_eq!(text_pieces("你好 👋"), vec![TextPiece::Chars("你好 👋")]);
        assert_eq!(
            text_pieces("\n\n"),
            vec![TextPiece::Key(Enter), TextPiece::Key(Enter)]
        );
        assert!(text_pieces("").is_empty());
    }
}
