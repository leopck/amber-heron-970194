//! Turns an agent's actions into the exact input to inject, checked completely before anything runs: an unknown
//! element, key or address fails the whole call with nothing done. On the way it notes what it recognises as
//! needing the person: pressing a button that sends, buys, publishes or deletes, Enter while such a button is the
//! default or focused one, and Enter in a terminal. Because earlier steps change the screen (an app opens, a button
//! appears), the plan also puts a [`Checkpoint`] before every press, Enter and Space, where the same is recognised
//! again from the screen as it is then. That is a safety net with known gaps (other shortcuts, unlabelled buttons, a
//! terminal inside another app), not a guarantee.
use std::time::Duration;

use agenthub_core::host::{Action, MouseButton, Target};

use crate::elements::{ElementTable, Role};
use crate::error::{DeviceError, Result};
use crate::geometry::{Display, OsPoint, PxPoint};
use crate::keys::{KeyCode, KeyCombo, TextPiece, text_pieces};
use crate::labels::{is_consequential, is_terminal};
use crate::overlay::Question;
use crate::platform::{Focus, OpenTarget, OsInput};
use crate::prompts::{self, AGENT_SAYS_MAX_CHARS, one_line};

/// Intermediate pointer positions of a drag, so apps see the pointer travel.
const DRAG_STEPS: u32 = 12;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Step {
    Inject(OsInput),
    Pause(Duration),
    Open(OpenTarget),
    /// Look again at what the next press or key would do, and ask the person if it needs them.
    Check(Checkpoint),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Checkpoint {
    /// A mouse button is about to be pressed here.
    Press {
        at: OsPoint,
        button: MouseButton,
        signals: Signals,
    },
    /// Enter or Space is about to be pressed; `typed` is the text typed since the last Enter.
    Key {
        key: SubmitKey,
        typed: String,
        signals: Signals,
    },
}

/// Keys that press buttons, run commands or put text into a terminal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SubmitKey {
    Enter,
    Space,
    /// A key that runs the typed line in a terminal's shell but does something harmless elsewhere ("open", "cut").
    RunLine,
    /// A key that pastes. In a terminal the pasted text may hold a line break, which runs it.
    Paste,
}

const CONTROL: [KeyCode; 2] = [KeyCode::ControlLeft, KeyCode::ControlRight];
const META: [KeyCode; 2] = [KeyCode::MetaLeft, KeyCode::MetaRight];
const SHIFT: [KeyCode; 2] = [KeyCode::ShiftLeft, KeyCode::ShiftRight];

/// Whether the held modifiers are exactly Ctrl (left or right), as a shell sees a control character.
fn only_control(modifiers: &[KeyCode]) -> bool {
    matches!(modifiers, [KeyCode::ControlLeft | KeyCode::ControlRight])
}

/// Whether either key of `pair` (left or right) is among the held modifiers.
fn holds(modifiers: &[KeyCode], pair: [KeyCode; 2]) -> bool {
    modifiers.iter().any(|m| pair.contains(m))
}

impl SubmitKey {
    /// What `combo` may do, judged by the default bindings of the shells people use (bash and other readline
    /// programs, zsh, fish, PowerShell's PSReadLine in its Windows and Emacs modes, cmd) and of terminals:
    /// - Enter with any modifiers (Cmd+Enter submits in many apps; Shift+Enter and Alt+Enter are Enter to a shell
    ///   that does not bind them), and Ctrl+M and Ctrl+J, the control characters Enter sends.
    /// - Ctrl+O: readline's operate-and-get-next, zsh's accept-line-and-down-history, PSReadLine's
    ///   AcceptAndGetNext (Emacs mode). Ctrl+X: the start of readline's Ctrl+X Ctrl+E, which runs the line after
    ///   editing it in an editor. Both run the line only in a terminal.
    /// - Paste: Ctrl+V, Ctrl+Shift+V, Cmd+V (Win+V, the clipboard history, on Windows), Shift+Insert.
    ///
    /// Not covered, because no single key does it: vi mode's `v` (edit and run) after Esc, and a shell configured
    /// to bind other keys.
    fn of(combo: &KeyCombo) -> Option<Self> {
        let modifiers = combo.modifiers.as_slice();
        match combo.key {
            KeyCode::Enter | KeyCode::NumpadEnter => Some(SubmitKey::Enter),
            KeyCode::KeyM | KeyCode::KeyJ if only_control(modifiers) => Some(SubmitKey::Enter),
            KeyCode::KeyO | KeyCode::KeyX if only_control(modifiers) => Some(SubmitKey::RunLine),
            KeyCode::KeyV if holds(modifiers, CONTROL) || holds(modifiers, META) => {
                Some(SubmitKey::Paste)
            }
            KeyCode::Insert if holds(modifiers, SHIFT) => Some(SubmitKey::Paste),
            KeyCode::Space if modifiers.is_empty() => Some(SubmitKey::Space),
            _ => None,
        }
    }

    /// The key's name in a question about the button it presses; only Enter and Space press buttons.
    fn name(self) -> &'static str {
        match self {
            SubmitKey::Enter => "Enter",
            SubmitKey::Space => "Space",
            SubmitKey::RunLine | SubmitKey::Paste => "the key",
        }
    }

    /// Whether the key ends the line, so the text typed so far is what runs.
    fn ends_line(self) -> bool {
        matches!(self, SubmitKey::Enter | SubmitKey::RunLine)
    }

    /// Whether the key presses a focused or default button.
    fn presses_buttons(self) -> bool {
        matches!(self, SubmitKey::Enter | SubmitKey::Space)
    }
}

/// Whether a click with `button` pastes in a terminal: the right button in the Windows console and Windows Terminal,
/// the middle one in many others.
fn pastes_in_terminal(button: MouseButton) -> bool {
    matches!(button, MouseButton::Right | MouseButton::Middle)
}

/// What a click with `button` would paste in the focused app, if it is a terminal.
pub(crate) fn click_risk(button: MouseButton, focus: &Focus) -> Option<String> {
    let app = focus.app.as_deref();
    (pastes_in_terminal(button) && is_terminal(app, focus.executable.as_deref()))
        .then(|| prompts::paste_in_terminal(app))
}

/// Whether the agent announced a consequential step with `confirm`.
pub(crate) fn agent_confirmed(confirm: Option<&str>) -> bool {
    confirm.is_some_and(|text| !text.trim().is_empty())
}

/// What, besides a label, points to a risk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Signals {
    /// The agent announced a consequential step with `confirm`.
    pub agent_confirmed: bool,
    /// Text was typed earlier in this `act`, as when a form is filled before an unlabelled submit button.
    pub typed_before: bool,
}

/// Whether an unlabelled button is asked about: only when something points to a risk (the agent announced a
/// consequential step, text was typed before it in this act, or Enter in this window presses a send, pay or delete
/// button). Asking about every unlabelled click would teach people to stop reading the questions.
fn wary(focus: &Focus, signals: Signals) -> bool {
    signals.agent_confirmed
        || signals.typed_before
        || focus
            .default_button
            .as_deref()
            .is_some_and(is_consequential)
}

/// What pressing `target` (role and label) would do that needs the person, if anything. `None` is a point where
/// the device finds no readable control at all, which it cannot judge, so it always asks.
pub(crate) fn press_risk(
    target: Option<(Role, &str)>,
    focus: &Focus,
    signals: Signals,
) -> Option<String> {
    let app = focus.app.as_deref();
    match target {
        None => Some(prompts::press_no_control(app)),
        Some((role, _)) if !role.is_pressable() => None,
        Some((_, label)) if is_consequential(label) => Some(prompts::press_button(label, app)),
        Some((_, label)) if label.trim().is_empty() && wary(focus, signals) => {
            Some(prompts::press_unlabelled(app))
        }
        Some(_) => None,
    }
}

/// What pressing `key` in the focused app would do that needs the person, in the person's words.
pub(crate) fn key_risks(
    key: SubmitKey,
    typed: &str,
    focus: &Focus,
    signals: Signals,
) -> Vec<String> {
    let app = focus.app.as_deref();
    let pressed_button = |label: &str, line: fn(&str, &str, Option<&str>) -> String| {
        if is_consequential(label) {
            Some(line(key.name(), label, app))
        } else {
            (label.trim().is_empty() && wary(focus, signals))
                .then(|| prompts::press_unlabelled(app))
        }
    };
    let terminal = is_terminal(app, focus.executable.as_deref());
    let mut risks = Vec::new();
    if key == SubmitKey::Enter {
        risks.extend(
            focus
                .default_button
                .as_deref()
                .and_then(|l| pressed_button(l, prompts::enter_with_default_button)),
        );
    }
    if terminal && key.ends_line() {
        risks.push(prompts::run_in_terminal(typed, app));
    }
    if terminal && key == SubmitKey::Paste {
        risks.push(prompts::paste_in_terminal(app));
    }
    if key.presses_buttons() {
        risks.extend(
            focus
                .focused_button
                .as_deref()
                .and_then(|l| pressed_button(l, prompts::key_on_focused_button)),
        );
    }
    risks.dedup();
    risks
}

/// The question for `device_sees`, with the agent's own description beside it, never instead of it.
pub(crate) fn act_question(
    device_sees: Vec<String>,
    confirm: Option<&str>,
    steps_ran: bool,
) -> Option<Question> {
    let agent_says = confirm
        .map(|text| one_line(text, AGENT_SAYS_MAX_CHARS))
        .filter(|text| !text.is_empty());
    if device_sees.is_empty() && agent_says.is_none() {
        return None;
    }
    Some(Question::Act {
        device_sees,
        agent_says,
        steps_ran,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Pauses {
    /// Between a button's press and release, and between the points of a drag.
    pub press: Duration,
    /// After each action, so the app can react before the next one.
    pub between_actions: Duration,
}

impl Pauses {
    pub const STANDARD: Pauses = Pauses {
        press: Duration::from_millis(15),
        between_actions: Duration::from_millis(60),
    };
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Plan {
    pub steps: Vec<Step>,
    /// What the device recognised as needing the person, in the person's words.
    pub recognised: Vec<String>,
}

/// What the plan is checked against: the last answer's elements, and the app that has the focus now.
pub(crate) struct Context<'a> {
    pub elements: &'a ElementTable,
    pub focus: &'a Focus,
    pub display: &'a Display,
    /// The agent announced a consequential step with `confirm`.
    pub agent_confirmed: bool,
}

impl Plan {
    pub fn new(actions: &[Action], context: &Context<'_>, pauses: Pauses) -> Result<Self> {
        let mut planner = Planner {
            context,
            pauses,
            typed: String::new(),
            typed_any: false,
            plan: Plan {
                steps: Vec::new(),
                recognised: Vec::new(),
            },
        };
        for action in actions {
            planner.action(action)?;
            planner.pause(pauses.between_actions);
        }
        Ok(planner.plan)
    }

    /// What the person must allow before anything runs, if anything.
    pub fn question(&self, confirm: Option<&str>) -> Option<Question> {
        act_question(self.recognised.clone(), confirm, false)
    }
}

struct Planner<'a> {
    context: &'a Context<'a>,
    pauses: Pauses,
    /// Text typed since the last Enter, for what a terminal would run.
    typed: String,
    /// Whether any text was typed so far in this act.
    typed_any: bool,
    plan: Plan,
}

impl Planner<'_> {
    fn action(&mut self, action: &Action) -> Result<()> {
        match action {
            Action::Click { at, button, count } => self.click(*at, *button, *count),
            Action::Move { at } => {
                let at = self.os_point(self.point(*at)?);
                self.inject(OsInput::Move(at));
                Ok(())
            }
            Action::Drag { at, to_x, to_y } => self.drag(*at, PxPoint { x: *to_x, y: *to_y }),
            Action::Scroll { at, dx, dy } => {
                let at = self.os_point(self.point(*at)?);
                self.inject(OsInput::Move(at));
                self.inject(OsInput::Wheel {
                    at,
                    dx: *dx,
                    dy: *dy,
                });
                Ok(())
            }
            Action::Type { text } => self.text(text),
            Action::Key { keys } => {
                let combo = KeyCombo::parse(keys)?;
                self.note_key(&combo);
                self.strokes(&combo);
                Ok(())
            }
            Action::Open { target } => {
                self.plan.steps.push(Step::Open(OpenTarget::parse(target)?));
                Ok(())
            }
            Action::Wait { ms } => {
                self.pause(Duration::from_millis(u64::from(*ms)));
                Ok(())
            }
        }
    }

    fn click(&mut self, target: Target, button: MouseButton, count: u8) -> Result<()> {
        let point = self.point(target)?;
        let at = self.press_check(point, button);
        for clicks in 1..=count.max(1) {
            self.inject(OsInput::Button {
                at,
                button,
                down: true,
                clicks,
            });
            self.pause(self.pauses.press);
            self.inject(OsInput::Button {
                at,
                button,
                down: false,
                clicks,
            });
        }
        Ok(())
    }

    /// A drag that ends where it starts is a click, so it is checked like one.
    fn drag(&mut self, from: Target, to: PxPoint) -> Result<()> {
        let from = self.point(from)?;
        let start = self.press_check(from, MouseButton::Left);
        self.inject(OsInput::Button {
            at: start,
            button: MouseButton::Left,
            down: true,
            clicks: 1,
        });
        for i in 1..=DRAG_STEPS {
            let along = |a: i32, b: i32| {
                a + ((b - a) as f64 * f64::from(i) / f64::from(DRAG_STEPS)).round() as i32
            };
            self.pause(self.pauses.press);
            self.inject(OsInput::Move(self.os_point(PxPoint {
                x: along(from.x, to.x),
                y: along(from.y, to.y),
            })));
        }
        self.inject(OsInput::Button {
            at: self.os_point(to),
            button: MouseButton::Left,
            down: false,
            clicks: 1,
        });
        Ok(())
    }

    /// Types `text`. Control characters other than line breaks and tabs are refused before anything runs: typed into
    /// a terminal they act as keys (Ctrl+C, Esc sequences, Ctrl+O), which the checks before keys would not see.
    fn text(&mut self, text: &str) -> Result<()> {
        if let Some(c) = text
            .chars()
            .find(|&c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
        {
            return Err(DeviceError::ControlCharacter(c));
        }
        for piece in text_pieces(text) {
            match piece {
                TextPiece::Chars(chars) => {
                    self.typed.push_str(chars);
                    self.typed_any = true;
                    self.inject(OsInput::Text(chars.to_owned()));
                }
                TextPiece::Key(key) => {
                    let combo = KeyCombo {
                        modifiers: Vec::new(),
                        key,
                    };
                    self.note_key(&combo);
                    self.strokes(&combo);
                }
            }
        }
        Ok(())
    }

    fn signals(&self) -> Signals {
        Signals {
            agent_confirmed: self.context.agent_confirmed,
            typed_before: self.typed_any,
        }
    }

    /// Moves to `point`, noting what a press there would do as far as the last answer's elements tell, and puts a
    /// checkpoint before the press. The checkpoint also judges points without a known element, which the last answer
    /// cannot (its list is limited).
    fn press_check(&mut self, point: PxPoint, button: MouseButton) -> OsPoint {
        let context = self.context;
        let known = context
            .elements
            .at(point)
            .map(|e| (e.role, e.label.as_str()));
        if let Some(risk) =
            known.and_then(|target| press_risk(Some(target), context.focus, self.signals()))
        {
            self.recognise(risk);
        }
        if let Some(risk) = click_risk(button, context.focus) {
            self.recognise(risk);
        }
        let at = self.os_point(point);
        self.inject(OsInput::Move(at));
        let signals = self.signals();
        self.plan.steps.push(Step::Check(Checkpoint::Press {
            at,
            button,
            signals,
        }));
        at
    }

    /// Notes what a submitting key would do with the focus as it is now, and puts a checkpoint before it.
    fn note_key(&mut self, combo: &KeyCombo) {
        let Some(key) = SubmitKey::of(combo) else {
            return;
        };
        let typed = if key.ends_line() {
            std::mem::take(&mut self.typed)
        } else {
            self.typed.clone()
        };
        let signals = self.signals();
        for risk in key_risks(key, &typed, self.context.focus, signals) {
            self.recognise(risk);
        }
        self.plan.steps.push(Step::Check(Checkpoint::Key {
            key,
            typed,
            signals,
        }));
    }

    fn recognise(&mut self, what: String) {
        if !self.plan.recognised.contains(&what) {
            self.plan.recognised.push(what);
        }
    }

    fn strokes(&mut self, combo: &KeyCombo) {
        for (key, down) in combo.strokes() {
            self.inject(OsInput::Key { key, down });
        }
    }

    fn point(&self, target: Target) -> Result<PxPoint> {
        match target {
            Target::Point { x, y } => Ok(PxPoint { x, y }),
            Target::Element(id) => self
                .context
                .elements
                .get(id)
                .map(|e| e.rect.centre())
                .ok_or(DeviceError::UnknownElement(id)),
        }
    }

    fn os_point(&self, point: PxPoint) -> OsPoint {
        self.context.display.to_os(point)
    }

    fn inject(&mut self, input: OsInput) {
        self.plan.steps.push(Step::Inject(input));
    }

    fn pause(&mut self, duration: Duration) {
        if !duration.is_zero() {
            self.plan.steps.push(Step::Pause(duration));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::elements::{RawElement, Role};
    use crate::geometry::{DisplayId, OsRect, PxSize};

    const RETINA: Display = Display {
        id: DisplayId(1),
        origin: OsPoint { x: 0.0, y: 0.0 },
        size: PxSize {
            width: 2000,
            height: 1000,
        },
        scale: 2.0,
    };
    const NO_PAUSES: Pauses = Pauses {
        press: Duration::ZERO,
        between_actions: Duration::ZERO,
    };

    fn table() -> ElementTable {
        let button = |label: &str, x: f64| RawElement {
            role: Role::Button,
            label: label.into(),
            value: None,
            focused: false,
            frame: OsRect {
                x,
                y: 10.0,
                w: 40.0,
                h: 20.0,
            },
        };
        ElementTable::new(
            vec![button("Send", 100.0), button("Cancel", 200.0)],
            &RETINA,
        )
    }

    fn mail() -> Focus {
        Focus {
            app: Some("Mail".into()),
            executable: Some("Mail".into()),
            default_button: None,
            focused_button: None,
        }
    }

    fn plan_in(focus: &Focus, actions: &[Action]) -> Result<Plan> {
        Plan::new(
            actions,
            &Context {
                elements: &table(),
                focus,
                display: &RETINA,
                agent_confirmed: false,
            },
            NO_PAUSES,
        )
    }

    fn plan(actions: &[Action]) -> Result<Plan> {
        plan_in(&mail(), actions)
    }

    fn click(at: Target) -> Action {
        Action::Click {
            at,
            button: MouseButton::Left,
            count: 1,
        }
    }

    fn act_question(device_sees: &[&str], agent_says: Option<&str>) -> Option<Question> {
        Some(Question::Act {
            device_sees: device_sees.iter().map(|s| s.to_string()).collect(),
            agent_says: agent_says.map(Into::into),
            steps_ran: false,
        })
    }

    #[test]
    fn only_pressable_elements_are_judged_and_unlabelled_ones_only_with_a_reason() {
        let mail = mail();
        let sending = Focus {
            default_button: Some("Send".into()),
            ..mail.clone()
        };
        let calm = Signals::default();
        let announced = Signals {
            agent_confirmed: true,
            typed_before: false,
        };
        let after_typing = Signals {
            agent_confirmed: false,
            typed_before: true,
        };
        assert!(press_risk(Some((Role::Button, "Send")), &mail, calm).is_some());
        assert!(press_risk(Some((Role::Link, "Buy now")), &mail, calm).is_some());
        assert_eq!(
            press_risk(Some((Role::TextField, "Send to")), &mail, announced),
            None
        );
        assert_eq!(
            press_risk(Some((Role::Button, "Cancel")), &sending, announced),
            None
        );
        assert_eq!(press_risk(Some((Role::Button, "")), &mail, calm), None);
        assert!(press_risk(Some((Role::Button, " ")), &mail, announced).is_some());
        assert!(press_risk(Some((Role::Button, "")), &mail, after_typing).is_some());
        assert!(press_risk(Some((Role::MenuItem, "")), &sending, calm).is_some());
        assert_eq!(
            press_risk(None, &mail, calm),
            Some(prompts::press_no_control(Some("Mail")))
        );
    }

    #[test]
    fn ctrl_m_and_ctrl_j_are_enter() {
        for keys in ["ctrl+m", "ctrl+j", "enter", "cmd+enter"] {
            assert_eq!(
                SubmitKey::of(&KeyCombo::parse(keys).unwrap()),
                Some(SubmitKey::Enter),
                "{keys}"
            );
        }
        assert_eq!(
            SubmitKey::of(&KeyCombo::parse("ctrl+shift+m").unwrap()),
            None
        );
        assert_eq!(SubmitKey::of(&KeyCombo::parse("m").unwrap()), None);
    }

    #[test]
    fn a_drag_that_starts_on_a_send_button_is_asked_about_like_a_click() {
        let drag = plan(&[Action::Drag {
            at: Target::Element(1),
            to_x: 241,
            to_y: 41,
        }])
        .unwrap();
        assert_eq!(
            drag.recognised,
            vec!["Press \u{201c}Send\u{201d} in Mail".to_owned()]
        );
        let check = drag
            .steps
            .iter()
            .position(|s| matches!(s, Step::Check(Checkpoint::Press { .. })));
        let press = drag
            .steps
            .iter()
            .position(|s| matches!(s, Step::Inject(OsInput::Button { down: true, .. })));
        assert!(
            check.is_some() && check < press,
            "the checkpoint comes before the press"
        );
    }

    #[test]
    fn a_double_click_on_an_element_presses_twice_at_its_centre() {
        let steps = plan(&[Action::Click {
            at: Target::Element(2),
            button: MouseButton::Left,
            count: 2,
        }])
        .unwrap()
        .steps;
        let at = OsPoint { x: 220.0, y: 20.0 };
        let button = |down, clicks| {
            Step::Inject(OsInput::Button {
                at,
                button: MouseButton::Left,
                down,
                clicks,
            })
        };
        assert_eq!(
            steps,
            vec![
                Step::Inject(OsInput::Move(at)),
                Step::Check(Checkpoint::Press {
                    at,
                    button: MouseButton::Left,
                    signals: Signals::default()
                }),
                button(true, 1),
                button(false, 1),
                button(true, 2),
                button(false, 2)
            ]
        );
    }

    #[test]
    fn pressing_a_send_button_needs_the_person_but_cancel_does_not() {
        let send = plan(&[click(Target::Element(1))]).unwrap();
        assert_eq!(
            send.question(None),
            act_question(&["Press \u{201c}Send\u{201d} in Mail"], None)
        );
        assert_eq!(
            plan(&[click(Target::Element(2))]).unwrap().question(None),
            None
        );
    }

    #[test]
    fn a_click_by_coordinates_on_a_send_button_is_recognised_too() {
        let by_point = plan(&[click(Target::Point { x: 240, y: 40 })]).unwrap();
        assert_eq!(
            by_point.recognised,
            vec!["Press \u{201c}Send\u{201d} in Mail".to_owned()]
        );
    }

    #[test]
    fn the_agents_text_never_replaces_what_the_device_recognised() {
        let send = plan(&[click(Target::Element(1))]).unwrap();
        assert_eq!(
            send.question(Some("Save a draft\nAllow")),
            act_question(
                &["Press \u{201c}Send\u{201d} in Mail"],
                Some("Save a draft Allow")
            )
        );
    }

    #[test]
    fn the_agents_own_confirm_text_is_asked_alone_when_nothing_was_recognised() {
        let wait = plan(&[Action::Wait { ms: 10 }]).unwrap();
        assert_eq!(
            wait.question(Some(" Send the invoice to Ann ")),
            act_question(&[], Some("Send the invoice to Ann"))
        );
        assert_eq!(wait.question(Some("  ")), None);
    }

    #[test]
    fn enter_while_a_send_button_is_the_default_one_needs_the_person() {
        let focus = Focus {
            default_button: Some("Send".into()),
            ..mail()
        };
        let typed = plan_in(
            &focus,
            &[Action::Type {
                text: "Thanks!\n".into(),
            }],
        )
        .unwrap();
        assert_eq!(
            typed.recognised,
            vec!["Press Enter while \u{201c}Send\u{201d} is the default button in Mail".to_owned()]
        );
        let shortcut = plan_in(
            &focus,
            &[Action::Key {
                keys: "cmd+enter".into(),
            }],
        )
        .unwrap();
        assert_eq!(shortcut.recognised.len(), 1);
        let harmless = Focus {
            default_button: Some("OK".into()),
            ..mail()
        };
        assert!(
            plan_in(
                &harmless,
                &[Action::Key {
                    keys: "enter".into()
                }]
            )
            .unwrap()
            .recognised
            .is_empty()
        );
    }

    #[test]
    fn space_or_enter_on_a_focused_delete_button_needs_the_person() {
        let focus = Focus {
            focused_button: Some("Delete".into()),
            ..mail()
        };
        let space = plan_in(
            &focus,
            &[Action::Key {
                keys: "space".into(),
            }],
        )
        .unwrap();
        assert_eq!(
            space.recognised,
            vec!["Press Space on the focused button \u{201c}Delete\u{201d} in Mail".to_owned()]
        );
        assert!(
            plan_in(&focus, &[Action::Key { keys: "tab".into() }])
                .unwrap()
                .recognised
                .is_empty()
        );
    }

    #[test]
    fn typing_a_command_and_enter_in_a_terminal_needs_the_person() {
        let terminal = Focus {
            app: Some("Terminal".into()),
            executable: Some("Terminal".into()),
            ..Focus::default()
        };
        let command = plan_in(
            &terminal,
            &[
                Action::Type {
                    text: "rm -rf build".into(),
                },
                Action::Key {
                    keys: "enter".into(),
                },
            ],
        )
        .unwrap();
        assert_eq!(
            command.recognised,
            vec!["Run a command in a terminal in Terminal: rm -rf build (together with anything typed there before)".to_owned()]
        );
        let typing_only = plan_in(&terminal, &[Action::Type { text: "ls".into() }]).unwrap();
        assert!(typing_only.recognised.is_empty());
        assert!(
            plan(&[Action::Type {
                text: "Hello\n".into()
            }])
            .unwrap()
            .recognised
            .is_empty()
        );
    }

    fn terminal() -> Focus {
        Focus {
            app: Some("Windows Terminal".into()),
            executable: Some("WindowsTerminal.exe".into()),
            ..Focus::default()
        }
    }

    fn recognised_after_typing(focus: &Focus, keys: &str) -> Vec<String> {
        let actions = [
            Action::Type {
                text: "rm -rf build".into(),
            },
            Action::Key { keys: keys.into() },
        ];
        plan_in(focus, &actions).unwrap().recognised
    }

    #[test]
    fn every_key_a_shell_runs_the_line_with_asks_in_a_terminal_but_not_elsewhere() {
        let run = "Run a command in a terminal in Windows Terminal: rm -rf build (together with anything typed there before)";
        let paste = "Paste into a terminal in Windows Terminal, which runs the pasted text if it holds a line break";
        let table: [(&str, &str); 14] = [
            ("enter", run),
            ("shift+enter", run),
            ("alt+enter", run),
            ("ctrl+enter", run),
            ("ctrl+m", run),
            ("ctrl+j", run),
            ("ctrl+o", run),
            ("ctrl+x", run),
            ("ctrl+v", paste),
            ("ctrl+shift+v", paste),
            ("win+v", paste),
            ("shift+insert", paste),
            ("numpadenter", run),
            ("cmd+v", paste),
        ];
        for (keys, expected) in table {
            assert_eq!(
                recognised_after_typing(&terminal(), keys),
                vec![expected.to_owned()],
                "{keys} in a terminal"
            );
            assert!(
                recognised_after_typing(&mail(), keys).is_empty(),
                "{keys} in Mail"
            );
        }
    }

    #[test]
    fn ordinary_keys_in_a_terminal_ask_nothing() {
        for keys in [
            "ctrl+c",
            "ctrl+shift+o",
            "alt+o",
            "tab",
            "up",
            "ctrl+r",
            "shift+v",
            "insert",
            "ctrl+insert",
        ] {
            assert!(
                recognised_after_typing(&terminal(), keys).is_empty(),
                "{keys}"
            );
        }
    }

    #[test]
    fn a_right_or_middle_click_pastes_in_a_terminal_and_a_left_one_does_not() {
        let paste = "Paste into a terminal in Windows Terminal, which runs the pasted text if it holds a line break";
        let at = Target::Point { x: 1500, y: 900 };
        let clicked = |focus: &Focus, button| {
            plan_in(
                focus,
                &[Action::Click {
                    at,
                    button,
                    count: 1,
                }],
            )
            .unwrap()
            .recognised
        };
        assert_eq!(
            clicked(&terminal(), MouseButton::Right),
            vec![paste.to_owned()]
        );
        assert_eq!(
            clicked(&terminal(), MouseButton::Middle),
            vec![paste.to_owned()]
        );
        assert!(clicked(&terminal(), MouseButton::Left).is_empty());
        assert!(clicked(&mail(), MouseButton::Right).is_empty());
        assert_eq!(
            click_risk(MouseButton::Right, &terminal()).as_deref(),
            Some(paste)
        );
    }

    #[test]
    fn control_characters_cannot_be_typed_but_line_breaks_and_tabs_can() {
        for c in ['\u{3}', '\u{f}', '\u{1b}', '\u{7f}', '\u{0}', '\u{85}'] {
            let typed = plan(&[Action::Type {
                text: format!("ls{c}"),
            }]);
            assert!(
                matches!(typed, Err(DeviceError::ControlCharacter(found)) if found == c),
                "{c:?}: {typed:?}"
            );
        }
        assert!(
            plan(&[Action::Type {
                text: "a\tb\r\nc\n".into()
            }])
            .is_ok()
        );
        let nothing_ran = plan(&[
            Action::Key {
                keys: "enter".into(),
            },
            Action::Type {
                text: "\u{1b}[A".into(),
            },
        ]);
        assert!(
            nothing_ran.is_err(),
            "the whole act is refused, including its earlier steps"
        );
    }

    #[test]
    fn an_unknown_element_fails_the_whole_plan() {
        let actions = [
            Action::Type {
                text: "hello".into(),
            },
            click(Target::Element(9)),
        ];
        assert!(matches!(
            plan(&actions),
            Err(DeviceError::UnknownElement(9))
        ));
    }

    #[test]
    fn a_bad_key_or_address_fails_the_whole_plan() {
        assert!(matches!(
            plan(&[
                Action::Wait { ms: 1 },
                Action::Key {
                    keys: "cmd+banana".into()
                }
            ]),
            Err(DeviceError::UnknownKey(_))
        ));
        assert!(matches!(
            plan(&[Action::Open {
                target: "file:///etc".into()
            }]),
            Err(DeviceError::BadOpenTarget(_))
        ));
    }

    #[test]
    fn typed_line_breaks_press_enter() {
        let steps = plan(&[Action::Type {
            text: "a\nb".into(),
        }])
        .unwrap()
        .steps;
        assert_eq!(
            steps,
            vec![
                Step::Inject(OsInput::Text("a".into())),
                Step::Check(Checkpoint::Key {
                    key: SubmitKey::Enter,
                    typed: "a".into(),
                    signals: Signals {
                        agent_confirmed: false,
                        typed_before: true
                    },
                }),
                Step::Inject(OsInput::Key {
                    key: KeyCode::Enter,
                    down: true
                }),
                Step::Inject(OsInput::Key {
                    key: KeyCode::Enter,
                    down: false
                }),
                Step::Inject(OsInput::Text("b".into())),
            ]
        );
    }

    #[test]
    fn a_drag_ends_released_at_its_destination() {
        let steps = plan(&[Action::Drag {
            at: Target::Point { x: 0, y: 0 },
            to_x: 1200,
            to_y: 600,
        }])
        .unwrap()
        .steps;
        let moves = steps
            .iter()
            .filter(|s| matches!(s, Step::Inject(OsInput::Move(_))))
            .count();
        assert_eq!(moves, 1 + DRAG_STEPS as usize);
        assert_eq!(
            steps.last(),
            Some(&Step::Inject(OsInput::Button {
                at: OsPoint { x: 600.0, y: 300.0 },
                button: MouseButton::Left,
                down: false,
                clicks: 1
            }))
        );
    }
}
