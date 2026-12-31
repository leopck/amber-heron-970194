//! Which UI Automation elements an agent gets to see, decided from properties fetched in one cached request.

use crate::elements::{RawElement, Role};
use crate::geometry::OsRect;

/// `UIA_*ControlTypeId` values (UIAutomationClient.h), as plain numbers so the choice below is testable on any OS.
pub mod control_type {
    pub const BUTTON: i32 = 50000;
    pub const CHECK_BOX: i32 = 50002;
    pub const COMBO_BOX: i32 = 50003;
    pub const EDIT: i32 = 50004;
    pub const HYPERLINK: i32 = 50005;
    pub const LIST_ITEM: i32 = 50007;
    pub const MENU_ITEM: i32 = 50011;
    pub const RADIO_BUTTON: i32 = 50013;
    pub const SLIDER: i32 = 50015;
    pub const SPINNER: i32 = 50016;
    pub const TAB_ITEM: i32 = 50019;
    pub const TREE_ITEM: i32 = 50024;
    pub const DATA_ITEM: i32 = 50029;
    pub const SPLIT_BUTTON: i32 = 50031;
    pub const HEADER_ITEM: i32 = 50035;

    /// Every control type a person interacts with; the UI Automation query asks only for these.
    pub const INTERACTABLE: [i32; 15] = [
        BUTTON,
        CHECK_BOX,
        COMBO_BOX,
        EDIT,
        HYPERLINK,
        LIST_ITEM,
        MENU_ITEM,
        RADIO_BUTTON,
        SLIDER,
        SPINNER,
        TAB_ITEM,
        TREE_ITEM,
        DATA_ITEM,
        SPLIT_BUTTON,
        HEADER_ITEM,
    ];
}

/// The cached properties of one element, as UI Automation gave them. Bounds are virtual-desktop pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct UiaElement {
    pub control_type: i32,
    pub name: String,
    pub value: Option<String>,
    pub bounds: OsRect,
    pub enabled: bool,
    pub offscreen: bool,
    pub focused: bool,
    pub password: bool,
}

fn role_of(control_type: i32, password: bool) -> Option<Role> {
    use control_type::*;
    let role = match control_type {
        // A split button's main part acts at once ("Send" with a drop-down beside it), so it must count as a button
        // for the check of consequential labels.
        BUTTON | SPLIT_BUTTON | HEADER_ITEM => Role::Button,
        CHECK_BOX => Role::CheckBox,
        COMBO_BOX => Role::ComboBox,
        EDIT if password => Role::PasswordField,
        EDIT => Role::TextField,
        HYPERLINK => Role::Link,
        LIST_ITEM | TREE_ITEM => Role::ListItem,
        MENU_ITEM => Role::MenuItem,
        RADIO_BUTTON => Role::RadioButton,
        SLIDER => Role::Slider,
        SPINNER => Role::Stepper,
        TAB_ITEM => Role::Tab,
        DATA_ITEM => Role::Cell,
        _ => return None,
    };
    Some(role)
}

/// Whether Enter or Space on a focused element of this control type presses it.
pub fn is_pressable(control_type: i32) -> bool {
    role_of(control_type, false).is_some_and(Role::is_pressable)
}

/// The element for a check before a click: `Some` for an enabled control of an interactable type. Its value is left
/// out; the check needs only what the control is called.
pub fn clickable_element(element: UiaElement) -> Option<RawElement> {
    if !element.enabled {
        return None;
    }
    let role = role_of(element.control_type, element.password)?;
    Some(RawElement {
        role,
        label: element.name,
        value: None,
        focused: element.focused,
        frame: element.bounds,
    })
}

/// What a click would press among the elements under the pointer, innermost first: the first button, link or menu
/// item (a click on its text or picture presses it), else the first interactable element.
pub fn element_under_click(
    innermost_first: impl IntoIterator<Item = UiaElement>,
) -> Option<RawElement> {
    let mut first_interactable = None;
    for element in innermost_first.into_iter().filter_map(clickable_element) {
        if element.role.is_pressable() {
            return Some(element);
        }
        first_interactable.get_or_insert(element);
    }
    first_interactable
}

/// A Win32 control's text as a person reads it: `&` marks the underlined access key and `&&` is a literal `&`.
pub fn without_access_key(text: &str) -> String {
    let mut label = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            '&' => label.extend(chars.next()),
            _ => label.push(c),
        }
    }
    label
}

fn overlaps(a: OsRect, b: OsRect) -> bool {
    a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h
}

/// The element for an agent, or `None` when it is disabled, hidden, not on `display` or not interactable.
fn raw_element(element: UiaElement, display: OsRect) -> Option<RawElement> {
    if !element.enabled || element.offscreen || !overlaps(element.bounds, display) {
        return None;
    }
    let role = role_of(element.control_type, element.password)?;
    let value = if element.password {
        None
    } else {
        element.value
    };
    Some(RawElement {
        role,
        label: element.name,
        value,
        focused: element.focused,
        frame: element.bounds,
    })
}

/// The interactable elements on `display`, in the order UI Automation listed them (the order of each window's own tree,
/// which is the reading order in nearly every application), at most `limit`.
pub fn raw_elements(
    elements: impl IntoIterator<Item = UiaElement>,
    display: OsRect,
    limit: usize,
) -> Vec<RawElement> {
    elements
        .into_iter()
        .filter_map(|element| raw_element(element, display))
        .take(limit)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: OsRect = OsRect {
        x: 0.0,
        y: 0.0,
        w: 1920.0,
        h: 1080.0,
    };

    fn element(control_type: i32, name: &str) -> UiaElement {
        UiaElement {
            control_type,
            name: name.to_owned(),
            value: None,
            bounds: OsRect {
                x: 10.0,
                y: 10.0,
                w: 100.0,
                h: 30.0,
            },
            enabled: true,
            offscreen: false,
            focused: false,
            password: false,
        }
    }

    #[test]
    fn a_password_field_never_reports_what_is_in_it() {
        let field = UiaElement {
            value: Some("hunter2".into()),
            password: true,
            ..element(control_type::EDIT, "Password")
        };
        let seen = raw_elements([field], DISPLAY, 150);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].role, Role::PasswordField);
        assert_eq!(seen[0].value, None);
    }

    #[test]
    fn an_ordinary_text_field_reports_its_value() {
        let field = UiaElement {
            value: Some("hello".into()),
            ..element(control_type::EDIT, "Search")
        };
        let seen = raw_elements([field], DISPLAY, 150);
        assert_eq!(seen[0].role, Role::TextField);
        assert_eq!(seen[0].value.as_deref(), Some("hello"));
    }

    #[test]
    fn disabled_offscreen_and_decorative_elements_are_left_out() {
        const PANE: i32 = 50033;
        let disabled = UiaElement {
            enabled: false,
            ..element(control_type::BUTTON, "Send")
        };
        let offscreen = UiaElement {
            offscreen: true,
            ..element(control_type::BUTTON, "Send")
        };
        assert!(
            raw_elements([disabled, offscreen, element(PANE, "Pane")], DISPLAY, 150).is_empty()
        );
    }

    #[test]
    fn elements_on_another_monitor_are_left_out_before_the_limit_counts() {
        let elsewhere = UiaElement {
            bounds: OsRect {
                x: -1900.0,
                y: 0.0,
                w: 100.0,
                h: 30.0,
            },
            ..element(control_type::BUTTON, "Left")
        };
        let straddling = UiaElement {
            bounds: OsRect {
                x: 1900.0,
                y: 0.0,
                w: 100.0,
                h: 30.0,
            },
            ..element(control_type::BUTTON, "Edge")
        };
        let seen = raw_elements([elsewhere, straddling], DISPLAY, 1);
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].label, "Edge");
    }

    #[test]
    fn every_interactable_control_type_has_a_role() {
        for control_type in control_type::INTERACTABLE {
            assert!(role_of(control_type, false).is_some(), "{control_type}");
        }
    }

    #[test]
    fn buttons_links_and_menu_items_are_pressable_but_fields_are_not() {
        assert!(is_pressable(control_type::BUTTON));
        assert!(is_pressable(control_type::SPLIT_BUTTON));
        assert!(is_pressable(control_type::HYPERLINK));
        assert!(is_pressable(control_type::MENU_ITEM));
        assert!(!is_pressable(control_type::EDIT));
        assert!(!is_pressable(control_type::CHECK_BOX));
    }

    #[test]
    fn a_click_on_a_buttons_text_presses_the_button_even_inside_a_list_item() {
        const TEXT: i32 = 50020;
        let hit = [
            element(TEXT, "Send"),
            element(control_type::BUTTON, "Send"),
            element(control_type::LIST_ITEM, "Message"),
        ];
        let pressed = element_under_click(hit).expect("something is under the click");
        assert_eq!(
            (pressed.role, pressed.label.as_str()),
            (Role::Button, "Send")
        );
    }

    #[test]
    fn without_a_button_the_first_interactable_element_is_under_the_click() {
        let hit = [
            element(control_type::EDIT, "To"),
            element(control_type::LIST_ITEM, "Row"),
        ];
        assert_eq!(
            element_under_click(hit).map(|e| e.role),
            Some(Role::TextField)
        );
    }

    #[test]
    fn disabled_and_decorative_elements_are_not_under_the_click_and_values_are_left_out() {
        const PANE: i32 = 50033;
        let disabled = UiaElement {
            enabled: false,
            ..element(control_type::BUTTON, "Send")
        };
        assert_eq!(element_under_click([disabled, element(PANE, "Pane")]), None);
        let field = UiaElement {
            value: Some("secret draft".into()),
            ..element(control_type::EDIT, "Body")
        };
        assert_eq!(element_under_click([field]).and_then(|e| e.value), None);
    }

    #[test]
    fn access_key_markers_are_removed_and_doubled_ampersands_kept_once() {
        assert_eq!(without_access_key("&Send"), "Send");
        assert_eq!(without_access_key("Save && &close"), "Save & close");
        assert_eq!(without_access_key("Delete"), "Delete");
        assert_eq!(without_access_key("trailing &"), "trailing ");
    }

    #[test]
    fn the_limit_keeps_the_first_elements_in_tree_order() {
        let many = (0..400).map(|i| element(control_type::LIST_ITEM, &i.to_string()));
        let seen = raw_elements(many, DISPLAY, 150);
        assert_eq!(seen.len(), 150);
        assert_eq!(seen[0].label, "0");
        assert_eq!(seen[149].label, "149");
    }
}
