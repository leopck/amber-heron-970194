//! The assistant's global shortcut as the person presses and reads it on the Devices page.
use gpui::Keystroke;

use super::screen::keyboard::key_code;

/// The shortcut `keystroke` stands for, as global-hotkey writes it (`shift+super+Space`). `None` for a key that
/// cannot be a global shortcut: without Ctrl, Alt or Cmd/Win it would take ordinary typing away from every app.
pub fn from_keystroke(keystroke: &Keystroke) -> Option<String> {
    let m = &keystroke.modifiers;
    if !(m.control || m.alt || m.platform) {
        return None;
    }
    let code = key_code(&keystroke.key)?;
    let mut text = String::new();
    for (held, name) in [(m.shift, "shift"), (m.control, "control"), (m.alt, "alt"), (m.platform, "super")] {
        if held {
            text.push_str(name);
            text.push('+');
        }
    }
    text.push_str(code);
    Some(text)
}

/// `shift+super+Space` as this system's people name it: `Shift+Cmd+Space` on a Mac, `Shift+Win+Space` on Windows.
pub fn label(shortcut: &str) -> String {
    shortcut
        .split('+')
        .map(|part| match part.to_ascii_lowercase().as_str() {
            "super" | "cmd" | "command" => if cfg!(target_os = "macos") { "Cmd" } else { "Win" }.to_owned(),
            "control" | "ctrl" => "Ctrl".to_owned(),
            "alt" | "option" => if cfg!(target_os = "macos") { "Option" } else { "Alt" }.to_owned(),
            "shift" => "Shift".to_owned(),
            _ => part.strip_prefix("Key").or_else(|| part.strip_prefix("Digit")).unwrap_or(part).to_owned(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::Modifiers;

    fn stroke(key: &str, modifiers: Modifiers) -> Keystroke {
        Keystroke { modifiers, key: key.into(), key_char: None }
    }

    #[test]
    fn a_shortcut_needs_ctrl_alt_or_cmd() {
        let shift_cmd = Modifiers { shift: true, platform: true, ..Modifiers::default() };
        assert_eq!(from_keystroke(&stroke("space", shift_cmd)).as_deref(), Some("shift+super+Space"));
        let ctrl_alt = Modifiers { control: true, alt: true, ..Modifiers::default() };
        assert_eq!(from_keystroke(&stroke("k", ctrl_alt)).as_deref(), Some("control+alt+KeyK"));
        assert_eq!(from_keystroke(&stroke("k", Modifiers { shift: true, ..Modifiers::default() })), None);
        assert_eq!(from_keystroke(&stroke("é", ctrl_alt)), None);
    }

    #[test]
    fn the_written_form_parses_as_a_hotkey() {
        let shift_cmd = Modifiers { shift: true, platform: true, ..Modifiers::default() };
        let written = from_keystroke(&stroke("a", shift_cmd)).unwrap();
        let parsed: global_hotkey::hotkey::HotKey = written.parse().unwrap();
        assert_eq!(parsed.into_string(), written);
    }

    #[test]
    fn labels_use_the_systems_key_names() {
        let cmd = if cfg!(target_os = "macos") { "Cmd" } else { "Win" };
        assert_eq!(label("shift+super+Space"), format!("Shift+{cmd}+Space"));
        assert_eq!(label("control+KeyK"), "Ctrl+K");
    }
}
