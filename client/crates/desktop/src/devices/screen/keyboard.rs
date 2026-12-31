//! Turns this computer's key presses into the `key` input of docs/DEVICES.md. A key that types a character without a
//! command modifier is left to the system: its text reaches the window's input handler (`composition`), after any
//! input method or dead key composed it, so any keyboard layout and input method types what the person sees.
//! Everything else (shortcuts, Enter, arrows, F-keys) goes as key presses by `KeyboardEvent.code`, with the
//! modifiers pressed first. Every key this side pressed on the other device is remembered, so all of them can be
//! released at once.
use agenthub_core::{InputEvent, Platform};
use gpui::{KeyDownEvent, Keystroke, Modifiers};

/// The modifiers as keys of the controlled device. They go down in the order of [`MODIFIER_CODES`] and up in the
/// reverse order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct RemoteModifiers {
    control: bool,
    alt: bool,
    shift: bool,
    meta: bool,
}

const MODIFIER_CODES: [&str; 4] = ["ControlLeft", "AltLeft", "ShiftLeft", "MetaLeft"];

impl RemoteModifiers {
    fn as_array(self) -> [bool; 4] {
        [self.control, self.alt, self.shift, self.meta]
    }

    /// `held` as the controlled device should see it. Between a Mac and Windows the command keys swap: Cmd+C on a
    /// Mac is Ctrl+C on Windows, and Ctrl+C on Windows is Cmd+C on a Mac.
    fn mapped(held: &Modifiers, viewer: Platform, target: Platform) -> Self {
        let swap = viewer != target && (viewer == Platform::Mac || target == Platform::Mac);
        let (control, meta) = match (swap, viewer) {
            (false, _) => (held.control, held.platform),
            (true, Platform::Mac) => (held.control || held.platform, false),
            (true, _) => (held.platform, held.control),
        };
        Self { control, alt: held.alt, shift: held.shift, meta }
    }
}

/// What a key press does on the device.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyPress {
    /// It types a character: the key sends nothing, its text comes through the input handler.
    Types,
    /// These key presses (none for a key the device does not know).
    Keys(Vec<InputEvent>),
}

/// What a change of the modifiers should do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyOutcome {
    pub events: Vec<InputEvent>,
    /// The person pressed and released Ctrl and Alt together with nothing else: give the keyboard back.
    pub release_keyboard: bool,
}

/// Tracks Ctrl+Alt pressed together and released with no other key, the gesture that gives the keyboard back.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ReleaseGesture {
    #[default]
    Idle,
    Armed,
    Spoiled,
}

/// The keyboard of one control session.
#[derive(Debug)]
pub struct Keyboard {
    viewer: Platform,
    target: Platform,
    /// Modifiers this side pressed on the device and has not released.
    sent_modifiers: RemoteModifiers,
    /// Other keys this side pressed on the device, by code, in the order pressed.
    pressed: Vec<&'static str>,
    gesture: ReleaseGesture,
}

impl Keyboard {
    pub fn new(viewer: Platform, target: Platform) -> Self {
        Self { viewer, target, sent_modifiers: RemoteModifiers::default(), pressed: Vec::new(), gesture: ReleaseGesture::Idle }
    }

    pub fn key_down(&mut self, event: &KeyDownEvent) -> KeyPress {
        if self.gesture == ReleaseGesture::Armed {
            self.gesture = ReleaseGesture::Spoiled;
        }
        let keystroke = &event.keystroke;
        if types_text(event) {
            return KeyPress::Types;
        }
        let Some(code) = key_code(&keystroke.key) else { return KeyPress::Keys(Vec::new()) };
        let mut events = self.sync_modifiers(&keystroke.modifiers);
        events.push(InputEvent::Key { code: code.into(), down: true });
        if !self.pressed.contains(&code) {
            self.pressed.push(code);
        }
        KeyPress::Keys(events)
    }

    pub fn key_up(&mut self, keystroke: &Keystroke) -> Vec<InputEvent> {
        let Some(code) = key_code(&keystroke.key) else { return Vec::new() };
        let Some(at) = self.pressed.iter().position(|&p| p == code) else { return Vec::new() };
        self.pressed.remove(at);
        vec![InputEvent::Key { code: code.into(), down: false }]
    }

    /// Modifiers went down or up. Releases are passed on at once; presses only with the next key or click, so
    /// holding Shift to type a capital letter presses nothing on the device.
    pub fn modifiers_changed(&mut self, held: &Modifiers) -> KeyOutcome {
        let release_keyboard = self.note_gesture(held);
        let wanted = RemoteModifiers::mapped(held, self.viewer, self.target);
        let mut events = Vec::new();
        // macOS sends no key-up for a key released while Cmd is held: its release is the Cmd release.
        if self.sent_modifiers.meta && !wanted.meta || self.sent_modifiers.control && !wanted.control {
            events.extend(self.release_keys());
        }
        events.extend(self.release_modifiers_not_in(wanted));
        KeyOutcome { events, release_keyboard }
    }

    /// Presses the held modifiers on the device before a click, so Shift-click and Cmd-click work.
    pub fn before_click(&mut self, held: &Modifiers) -> Vec<InputEvent> {
        self.sync_modifiers(held)
    }

    /// Releases everything this side holds down on the device: keys first, then modifiers.
    pub fn release_all(&mut self) -> Vec<InputEvent> {
        self.gesture = ReleaseGesture::Idle;
        let mut events = self.release_keys();
        events.extend(self.release_modifiers_not_in(RemoteModifiers::default()));
        events
    }

    fn release_keys(&mut self) -> Vec<InputEvent> {
        self.pressed.drain(..).rev().map(|code| InputEvent::Key { code: code.into(), down: false }).collect()
    }

    fn sync_modifiers(&mut self, held: &Modifiers) -> Vec<InputEvent> {
        let wanted = RemoteModifiers::mapped(held, self.viewer, self.target);
        let mut events = self.release_modifiers_not_in(wanted);
        let sent = self.sent_modifiers.as_array();
        for ((code, want), was) in MODIFIER_CODES.iter().zip(wanted.as_array()).zip(sent) {
            if want && !was {
                events.push(InputEvent::Key { code: (*code).into(), down: true });
            }
        }
        self.sent_modifiers = wanted;
        events
    }

    fn release_modifiers_not_in(&mut self, wanted: RemoteModifiers) -> Vec<InputEvent> {
        let sent = self.sent_modifiers.as_array();
        let keep = wanted.as_array();
        let mut events = Vec::new();
        let mut still = [false; 4];
        for index in (0..MODIFIER_CODES.len()).rev() {
            if sent[index] && !keep[index] {
                events.push(InputEvent::Key { code: MODIFIER_CODES[index].into(), down: false });
            } else {
                still[index] = sent[index];
            }
        }
        self.sent_modifiers = RemoteModifiers { control: still[0], alt: still[1], shift: still[2], meta: still[3] };
        events
    }

    fn note_gesture(&mut self, held: &Modifiers) -> bool {
        let only_control_alt = held.control && held.alt && !held.shift && !held.platform && !held.function;
        let none = !held.modified();
        match self.gesture {
            _ if none => {
                let released = self.gesture == ReleaseGesture::Armed;
                self.gesture = ReleaseGesture::Idle;
                return released;
            }
            ReleaseGesture::Idle | ReleaseGesture::Armed if only_control_alt => self.gesture = ReleaseGesture::Armed,
            ReleaseGesture::Armed if held.shift || held.platform || held.function => self.gesture = ReleaseGesture::Spoiled,
            _ => {}
        }
        false
    }
}

/// Whether a key press types a visible character: without Ctrl, Cmd or Fn, or one the layout makes with them
/// (AltGr on Windows is Ctrl+Alt). A dead key counts: it starts composing an accented letter.
fn types_text(event: &KeyDownEvent) -> bool {
    let keystroke = &event.keystroke;
    let modifiers = &keystroke.modifiers;
    if (modifiers.control || modifiers.platform || modifiers.function) && !event.prefer_character_input {
        return false;
    }
    keystroke.key_char.as_deref().is_some_and(|text| !text.is_empty() && !text.chars().any(char::is_control))
}

const FUNCTION_KEYS: [&str; 20] =
    ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10", "F11", "F12", "F13", "F14", "F15", "F16", "F17", "F18", "F19", "F20"];
const LETTER_KEYS: [&str; 26] = [
    "KeyA", "KeyB", "KeyC", "KeyD", "KeyE", "KeyF", "KeyG", "KeyH", "KeyI", "KeyJ", "KeyK", "KeyL", "KeyM", "KeyN", "KeyO",
    "KeyP", "KeyQ", "KeyR", "KeyS", "KeyT", "KeyU", "KeyV", "KeyW", "KeyX", "KeyY", "KeyZ",
];
const DIGIT_KEYS: [&str; 10] = ["Digit0", "Digit1", "Digit2", "Digit3", "Digit4", "Digit5", "Digit6", "Digit7", "Digit8", "Digit9"];

/// The `KeyboardEvent.code` of a gpui key name, by its place on a US keyboard. Shifted symbols name their key.
pub fn key_code(key: &str) -> Option<&'static str> {
    let named = match key {
        "enter" => "Enter",
        "tab" => "Tab",
        "space" => "Space",
        "backspace" => "Backspace",
        "escape" => "Escape",
        "delete" => "Delete",
        "insert" => "Insert",
        "home" => "Home",
        "end" => "End",
        "pageup" => "PageUp",
        "pagedown" => "PageDown",
        "up" => "ArrowUp",
        "down" => "ArrowDown",
        "left" => "ArrowLeft",
        "right" => "ArrowRight",
        _ => return single_character_code(key).or_else(|| function_key_code(key)),
    };
    Some(named)
}

fn function_key_code(key: &str) -> Option<&'static str> {
    let n: usize = key.strip_prefix('f')?.parse().ok()?;
    FUNCTION_KEYS.get(n.checked_sub(1)?).copied()
}

fn single_character_code(key: &str) -> Option<&'static str> {
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else { return None };
    let c = c.to_ascii_lowercase();
    if c.is_ascii_lowercase() {
        return Some(LETTER_KEYS[(c as u8 - b'a') as usize]);
    }
    if let Some(digit) = c.to_digit(10) {
        return Some(DIGIT_KEYS[digit as usize]);
    }
    Some(match c {
        '!' => "Digit1",
        '@' => "Digit2",
        '#' => "Digit3",
        '$' => "Digit4",
        '%' => "Digit5",
        '^' => "Digit6",
        '&' => "Digit7",
        '*' => "Digit8",
        '(' => "Digit9",
        ')' => "Digit0",
        '-' | '_' => "Minus",
        '=' | '+' => "Equal",
        '[' | '{' => "BracketLeft",
        ']' | '}' => "BracketRight",
        '\\' | '|' => "Backslash",
        ';' | ':' => "Semicolon",
        '\'' | '"' => "Quote",
        ',' | '<' => "Comma",
        '.' | '>' => "Period",
        '/' | '?' => "Slash",
        '`' | '~' => "Backquote",
        ' ' => "Space",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stroke(key: &str, key_char: Option<&str>, modifiers: Modifiers) -> Keystroke {
        Keystroke { modifiers, key: key.into(), key_char: key_char.map(Into::into) }
    }

    fn down(key: &str, key_char: Option<&str>, modifiers: Modifiers) -> KeyDownEvent {
        KeyDownEvent { keystroke: stroke(key, key_char, modifiers), is_held: false, prefer_character_input: false }
    }

    fn key(code: &str, down: bool) -> InputEvent {
        InputEvent::Key { code: code.into(), down }
    }

    fn keys(events: KeyPress) -> Vec<InputEvent> {
        match events {
            KeyPress::Keys(events) => events,
            KeyPress::Types => panic!("the key was left to the input handler"),
        }
    }

    fn cmd() -> Modifiers {
        Modifiers { platform: true, ..Modifiers::default() }
    }

    #[test]
    fn keys_that_type_characters_in_any_layout_are_left_to_the_input_handler() {
        let mut keyboard = Keyboard::new(Platform::Mac, Platform::Mac);
        let shift = Modifiers { shift: true, ..Modifiers::default() };
        assert_eq!(keyboard.key_down(&down("a", Some("A"), shift)), KeyPress::Types);
        let option = Modifiers { alt: true, ..Modifiers::default() };
        assert_eq!(keyboard.key_down(&down("s", Some("ß"), option)), KeyPress::Types);
        assert_eq!(keyboard.key_down(&down("q", Some("ๆ"), Modifiers::default())), KeyPress::Types);
        assert_eq!(keyboard.key_down(&down("space", Some(" "), Modifiers::default())), KeyPress::Types);
        assert!(keyboard.key_up(&stroke("a", Some("A"), shift)).is_empty(), "text pressed no key on the device");
        assert!(keyboard.modifiers_changed(&Modifiers::default()).events.is_empty(), "Shift was never pressed there");
    }

    #[test]
    fn a_windows_dead_key_is_left_to_the_input_handler() {
        let mut keyboard = Keyboard::new(Platform::Windows, Platform::Windows);
        let dead = KeyDownEvent { keystroke: stroke("'", Some("´"), Modifiers::default()), is_held: false, prefer_character_input: true };
        assert_eq!(keyboard.key_down(&dead), KeyPress::Types);
    }

    #[test]
    fn a_shortcut_presses_its_modifier_first_and_releases_it_last() {
        let mut keyboard = Keyboard::new(Platform::Mac, Platform::Mac);
        let mut events = keys(keyboard.key_down(&down("c", None, cmd())));
        events.extend(keyboard.key_up(&stroke("c", None, cmd())));
        events.extend(keyboard.modifiers_changed(&Modifiers::default()).events);
        assert_eq!(events, vec![key("MetaLeft", true), key("KeyC", true), key("KeyC", false), key("MetaLeft", false)]);
    }

    #[test]
    fn enter_tab_and_arrows_go_as_keys() {
        let mut keyboard = Keyboard::new(Platform::Windows, Platform::Windows);
        assert_eq!(keys(keyboard.key_down(&down("enter", Some("\n"), Modifiers::default()))), vec![key("Enter", true)]);
        assert_eq!(keys(keyboard.key_down(&down("tab", Some("\t"), Modifiers::default()))), vec![key("Tab", true)]);
        assert_eq!(keys(keyboard.key_down(&down("left", None, Modifiers::default()))), vec![key("ArrowLeft", true)]);
        assert_eq!(keys(keyboard.key_down(&down("f12", None, Modifiers::default()))), vec![key("F12", true)]);
        assert_eq!(keyboard.release_all(), vec![key("F12", false), key("ArrowLeft", false), key("Tab", false), key("Enter", false)]);
    }

    #[test]
    fn command_keys_swap_between_a_mac_and_windows() {
        let mut from_mac = Keyboard::new(Platform::Mac, Platform::Windows);
        assert_eq!(keys(from_mac.key_down(&down("v", None, cmd())))[0], key("ControlLeft", true));
        let control = Modifiers { control: true, ..Modifiers::default() };
        let mut from_windows = Keyboard::new(Platform::Windows, Platform::Mac);
        assert_eq!(keys(from_windows.key_down(&down("v", None, control)))[0], key("MetaLeft", true));
        let mut same = Keyboard::new(Platform::Windows, Platform::Windows);
        assert_eq!(keys(same.key_down(&down("v", None, control)))[0], key("ControlLeft", true));
    }

    #[test]
    fn a_key_released_while_cmd_is_held_is_released_with_cmd() {
        let mut keyboard = Keyboard::new(Platform::Mac, Platform::Mac);
        keyboard.key_down(&down("z", None, cmd()));
        let shift_cmd = Modifiers { shift: true, ..cmd() };
        keyboard.key_down(&down("z", None, shift_cmd));
        let released = keyboard.modifiers_changed(&Modifiers::default()).events;
        assert_eq!(released, vec![key("KeyZ", false), key("MetaLeft", false), key("ShiftLeft", false)]);
    }

    #[test]
    fn focus_loss_releases_every_held_key_and_modifier_once() {
        let mut keyboard = Keyboard::new(Platform::Mac, Platform::Mac);
        let shift = Modifiers { shift: true, ..Modifiers::default() };
        keyboard.key_down(&down("down", None, shift));
        keyboard.before_click(&Modifiers { alt: true, ..shift });
        assert_eq!(keyboard.release_all(), vec![key("ArrowDown", false), key("ShiftLeft", false), key("AltLeft", false)]);
        assert!(keyboard.release_all().is_empty());
    }

    #[test]
    fn ctrl_and_alt_tapped_together_give_the_keyboard_back() {
        let mut keyboard = Keyboard::new(Platform::Windows, Platform::Windows);
        let control = Modifiers { control: true, ..Modifiers::default() };
        let both = Modifiers { alt: true, ..control };
        assert!(!keyboard.modifiers_changed(&control).release_keyboard);
        assert!(!keyboard.modifiers_changed(&both).release_keyboard);
        assert!(!keyboard.modifiers_changed(&control).release_keyboard);
        assert!(keyboard.modifiers_changed(&Modifiers::default()).release_keyboard);
    }

    #[test]
    fn ctrl_alt_with_another_key_is_a_shortcut_for_the_device() {
        let mut keyboard = Keyboard::new(Platform::Windows, Platform::Windows);
        let both = Modifiers { control: true, alt: true, ..Modifiers::default() };
        keyboard.modifiers_changed(&both);
        let events = keys(keyboard.key_down(&down("t", None, both)));
        assert_eq!(events, vec![key("ControlLeft", true), key("AltLeft", true), key("KeyT", true)]);
        assert!(!keyboard.modifiers_changed(&Modifiers::default()).release_keyboard);
    }

    #[test]
    fn altgr_characters_are_left_to_the_input_handler() {
        let mut keyboard = Keyboard::new(Platform::Windows, Platform::Windows);
        let altgr = Modifiers { control: true, alt: true, ..Modifiers::default() };
        let event = KeyDownEvent { keystroke: stroke("q", Some("@"), altgr), is_held: false, prefer_character_input: true };
        assert_eq!(keyboard.key_down(&event), KeyPress::Types);
        assert!(!keyboard.modifiers_changed(&Modifiers::default()).release_keyboard, "typing is not the release gesture");
    }

    #[test]
    fn key_names_map_to_us_positions() {
        assert_eq!(key_code("A"), Some("KeyA"));
        assert_eq!(key_code("7"), Some("Digit7"));
        assert_eq!(key_code("?"), Some("Slash"));
        assert_eq!(key_code("pagedown"), Some("PageDown"));
        assert_eq!(key_code("f20"), Some("F20"));
        assert_eq!(key_code("f0"), None);
        assert_eq!(key_code("é"), None);
    }
}
