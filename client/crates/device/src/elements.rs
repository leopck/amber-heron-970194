//! The numbered element list an agent gets, and the lookups `act` and `show` do in it.
use agenthub_core::host::Element as WireElement;

use crate::geometry::{Display, OsRect, PxPoint, PxRect};
use crate::labels;

/// At most this many elements are reported.
pub const MAX_ELEMENTS: usize = 150;
const MAX_TEXT_CHARS: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Button,
    Link,
    MenuItem,
    Tab,
    CheckBox,
    RadioButton,
    /// Only the Accessibility API reports this role; UI Automation has no honest equivalent.
    #[cfg_attr(windows, allow(dead_code))]
    Switch,
    TextField,
    /// Its value is never read or reported.
    PasswordField,
    /// Only the Accessibility API reports this role; UI Automation has no honest equivalent.
    #[cfg_attr(windows, allow(dead_code))]
    SearchField,
    ComboBox,
    /// Only the Accessibility API reports this role: on Windows split buttons count as buttons, because their main
    /// part acts at once and its label must pass the check for consequential buttons.
    #[cfg_attr(windows, allow(dead_code))]
    PopUpButton,
    Slider,
    Stepper,
    /// Only the Accessibility API reports this role; UI Automation has no honest equivalent.
    #[cfg_attr(windows, allow(dead_code))]
    Disclosure,
    ListItem,
    /// Only UI Automation reports cells; macOS tables are reported by row.
    #[cfg_attr(not(any(windows, test)), allow(dead_code))]
    Cell,
}

impl Role {
    pub fn name(self) -> &'static str {
        match self {
            Role::Button => "button",
            Role::Link => "link",
            Role::MenuItem => "menu item",
            Role::Tab => "tab",
            Role::CheckBox => "checkbox",
            Role::RadioButton => "radio button",
            Role::Switch => "switch",
            Role::TextField => "text field",
            Role::PasswordField => "password field",
            Role::SearchField => "search field",
            Role::ComboBox => "combo box",
            Role::PopUpButton => "pop-up button",
            Role::Slider => "slider",
            Role::Stepper => "stepper",
            Role::Disclosure => "disclosure",
            Role::ListItem => "list item",
            Role::Cell => "cell",
        }
    }

    /// Roles a person presses to make something happen, as opposed to fields and choices.
    pub fn is_pressable(self) -> bool {
        matches!(self, Role::Button | Role::Link | Role::MenuItem)
    }
}

/// An element as a platform reports it, in OS units.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct RawElement {
    pub role: Role,
    pub label: String,
    /// `None` for password fields, always.
    pub value: Option<String>,
    pub focused: bool,
    pub frame: OsRect,
}

/// An element in the last answer, in screen pixels. Its id is its position in the list, from 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Element {
    pub role: Role,
    pub label: String,
    pub value: Option<String>,
    pub focused: bool,
    pub rect: PxRect,
}

impl Element {
    fn from_raw(raw: RawElement, display: &Display) -> Option<Self> {
        let rect = display.rect_to_px(raw.frame)?;
        let value = if raw.role == Role::PasswordField {
            None
        } else {
            raw.value.map(|v| shorten(&v))
        };
        Some(Self {
            role: raw.role,
            label: shorten(&raw.label),
            value,
            focused: raw.focused,
            rect,
        })
    }

    /// Whether pressing this element sends, buys, publishes or deletes something, judged by its label.
    pub fn is_consequential(&self) -> bool {
        self.role.is_pressable() && labels::is_consequential(&self.label)
    }
}

fn shorten(text: &str) -> String {
    let text = text.trim();
    match text.char_indices().nth(MAX_TEXT_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// The elements of the last `look` or `act` answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ElementTable {
    elements: Vec<Element>,
}

impl ElementTable {
    /// Keeps the elements that lie on `display`, at most [`MAX_ELEMENTS`].
    pub fn new(raw: Vec<RawElement>, display: &Display) -> Self {
        let elements = raw
            .into_iter()
            .filter_map(|e| Element::from_raw(e, display))
            .take(MAX_ELEMENTS)
            .collect();
        Self { elements }
    }

    pub fn get(&self, id: u32) -> Option<&Element> {
        self.elements.get((id as usize).checked_sub(1)?)
    }

    /// The smallest element under `point`: the one a click there most likely hits.
    pub fn at(&self, point: PxPoint) -> Option<&Element> {
        self.elements
            .iter()
            .filter(|e| e.rect.contains(point))
            .min_by_key(|e| e.rect.area())
    }

    pub fn to_wire(&self) -> Vec<WireElement> {
        (1..)
            .zip(&self.elements)
            .map(|(id, e)| wire_element(id, e))
            .collect()
    }
}

fn wire_element(id: u32, e: &Element) -> WireElement {
    WireElement {
        id,
        role: e.role.name().to_owned(),
        label: Some(e.label.clone()).filter(|l| !l.is_empty()),
        value: e.value.clone().filter(|v| !v.is_empty()),
        focused: e.focused,
        x: e.rect.x,
        y: e.rect.y,
        w: e.rect.w,
        h: e.rect.h,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::{OsPoint, PxSize};

    const RETINA: Display = Display {
        origin: OsPoint { x: 0.0, y: 0.0 },
        size: PxSize {
            width: 2000,
            height: 1000,
        },
        scale: 2.0,
    };

    fn raw(
        role: Role,
        label: &str,
        value: Option<&str>,
        frame: (f64, f64, f64, f64),
    ) -> RawElement {
        let (x, y, w, h) = frame;
        RawElement {
            role,
            label: label.into(),
            value: value.map(Into::into),
            focused: false,
            frame: OsRect { x, y, w, h },
        }
    }

    #[test]
    fn a_password_value_is_never_kept_even_when_a_platform_sends_one() {
        let table = ElementTable::new(
            vec![raw(
                Role::PasswordField,
                "Password",
                Some("hunter2"),
                (10.0, 10.0, 100.0, 20.0),
            )],
            &RETINA,
        );
        assert_eq!(table.get(1).unwrap().value, None);
        let wire = table.to_wire();
        assert_eq!(wire[0].value, None);
        assert_eq!(wire[0].role, "password field");
    }

    #[test]
    fn ids_count_from_one_over_the_elements_on_the_display() {
        let table = ElementTable::new(
            vec![
                raw(Role::Button, "Elsewhere", None, (-500.0, 10.0, 50.0, 20.0)),
                raw(Role::Button, "OK", None, (10.0, 10.0, 50.0, 20.0)),
                raw(
                    Role::TextField,
                    "Name",
                    Some("Ann"),
                    (10.0, 40.0, 200.0, 20.0),
                ),
            ],
            &RETINA,
        );
        assert_eq!(table.get(0), None);
        assert_eq!(table.get(1).unwrap().label, "OK");
        assert_eq!(
            table.get(2).unwrap().rect,
            PxRect {
                x: 20,
                y: 80,
                w: 400,
                h: 40
            }
        );
        assert_eq!(table.get(3), None);
    }

    #[test]
    fn element_positions_are_given_in_screen_pixels() {
        let table = ElementTable::new(
            vec![raw(Role::Button, "OK", None, (100.0, 50.0, 50.0, 20.0))],
            &RETINA,
        );
        let wire = table.to_wire();
        assert_eq!(
            (wire[0].x, wire[0].y, wire[0].w, wire[0].h),
            (200, 100, 100, 40)
        );
        assert_eq!(wire[0].label.as_deref(), Some("OK"));
    }

    #[test]
    fn no_more_than_the_maximum_is_kept() {
        let many = (0..400)
            .map(|i| {
                raw(
                    Role::Button,
                    "b",
                    None,
                    (f64::from(i % 100) * 5.0, f64::from(i / 100) * 5.0, 4.0, 4.0),
                )
            })
            .collect();
        assert_eq!(
            ElementTable::new(many, &RETINA).to_wire().len(),
            MAX_ELEMENTS
        );
    }

    #[test]
    fn a_point_finds_the_innermost_element() {
        let table = ElementTable::new(
            vec![
                raw(Role::Cell, "Row", None, (0.0, 0.0, 500.0, 40.0)),
                raw(Role::Button, "Delete", None, (400.0, 5.0, 60.0, 30.0)),
            ],
            &RETINA,
        );
        assert_eq!(table.at(PxPoint { x: 850, y: 40 }).unwrap().label, "Delete");
        assert_eq!(table.at(PxPoint { x: 100, y: 40 }).unwrap().label, "Row");
        assert_eq!(table.at(PxPoint { x: 100, y: 900 }), None);
    }

    #[test]
    fn only_pressable_elements_with_such_labels_are_consequential() {
        let table = ElementTable::new(
            vec![
                raw(Role::Button, "Send", None, (0.0, 0.0, 10.0, 10.0)),
                raw(Role::TextField, "Send to", None, (0.0, 20.0, 10.0, 10.0)),
                raw(Role::Link, "Buy now", None, (0.0, 40.0, 10.0, 10.0)),
                raw(Role::Button, "Cancel", None, (0.0, 60.0, 10.0, 10.0)),
            ],
            &RETINA,
        );
        let consequential: Vec<bool> = (1..=4)
            .map(|id| table.get(id).unwrap().is_consequential())
            .collect();
        assert_eq!(consequential, vec![true, false, true, false]);
    }

    #[test]
    fn long_labels_are_shortened() {
        let long = "x".repeat(500);
        let table = ElementTable::new(
            vec![raw(Role::Button, &long, None, (0.0, 0.0, 10.0, 10.0))],
            &RETINA,
        );
        assert_eq!(
            table.get(1).unwrap().label.chars().count(),
            MAX_TEXT_CHARS + 1
        );
    }
}
