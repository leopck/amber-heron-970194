//! The assistant's global shortcut as the person presses and reads it: the row on the Devices page (and the Settings
//! page) that shows it and records a new one.
use gpui::{
    AnyView, App, AppContext, Context, FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, Keystroke, ParentElement,
    Render, SharedString, Styled, Window, div, px,
};

use super::screen::keyboard::key_code;
use super::widgets::{ButtonKind, button};
use crate::theme::{size as text_size, theme};

/// The shortcut row, for any page that offers it.
pub fn setting(_: &mut Window, cx: &mut App) -> AnyView {
    cx.new(|cx| ShortcutSetting { recording: false, problem: None, focus: cx.focus_handle() }).into()
}

pub struct ShortcutSetting {
    recording: bool,
    problem: Option<SharedString>,
    focus: FocusHandle,
}

impl ShortcutSetting {
    fn row(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let current = crate::app::shortcut::current(cx).map(|hotkey| label(&hotkey.into_string()));
        let text = match (self.recording, current) {
            (true, _) => "Press the new shortcut…".to_owned(),
            (false, Some(current)) => format!("The assistant opens with {current} in any app."),
            (false, None) => "The assistant's shortcut is not available on this computer.".to_owned(),
        };
        div()
            .id("assistant-shortcut")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| this.record(event, cx)))
            .flex()
            .flex_col()
            .gap(px(6.))
            .pt(px(6.))
            .child(div().text_size(px(text_size::SMALL)).font_weight(FontWeight::BOLD).text_color(t.text_2).child("Assistant shortcut"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_color(t.text).child(text))
                    .child(button(
                        "change-shortcut",
                        if self.recording { "Cancel" } else { "Change" },
                        ButtonKind::Plain,
                        Some(Box::new(cx.listener(|this, _, window, cx| {
                            this.recording = !this.recording;
                            this.problem = None;
                            if this.recording {
                                window.focus(&this.focus, cx);
                            }
                            cx.notify();
                        }))),
                        cx,
                    )),
            )
            .children(self.problem.clone().map(|p| div().text_color(t.err).child(p)))
    }

    fn record(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if !self.recording || event.keystroke.is_modifier_key() {
            return;
        }
        cx.stop_propagation();
        let Some(written) = from_keystroke(&event.keystroke) else {
            self.problem = Some("Hold Ctrl, Alt or Cmd/Win with the key.".into());
            cx.notify();
            return;
        };
        self.recording = false;
        self.problem = match written.parse() {
            Err(e) => Some(format!("Not a shortcut: {e}").into()),
            Ok(hotkey) => match crate::app::shortcut::change(cx, hotkey) {
                Ok(()) => {
                    crate::shell::update_preferences(cx, |preferences| preferences.assistant_shortcut = Some(written.clone()));
                    super::reserve_assistant_shortcut(cx);
                    None
                }
                Err(e) => Some(format!("That shortcut is not available: {e}").into()),
            },
        };
        cx.notify();
    }
}

impl Render for ShortcutSetting {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.row(cx)
    }
}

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
    fn the_written_form_names_a_key_combination_the_device_can_reserve() {
        for written in ["shift+super+Space", "control+alt+KeyK", "shift+control+Digit7"] {
            assert!(agenthub_device::KeyCombo::parse(written).is_ok(), "{written}");
        }
    }

    #[test]
    fn labels_use_the_systems_key_names() {
        let cmd = if cfg!(target_os = "macos") { "Cmd" } else { "Win" };
        assert_eq!(label("shift+super+Space"), format!("Shift+{cmd}+Space"));
        assert_eq!(label("control+KeyK"), "Ctrl+K");
    }
}
