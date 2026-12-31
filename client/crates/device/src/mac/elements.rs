//! Elements of the focused app through the Accessibility API. Every attribute read is a message to that app, so
//! the walk reads several attributes per message, skips what cannot be seen, and stops at a node count and a time
//! limit, whichever comes first.
use std::ffi::c_void;
use std::ptr::{self, NonNull};
use std::time::{Duration, Instant};

use objc2_app_kit::NSWorkspace;
use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue, AXValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFNumber, CFRetained, CFString, CFType, CGPoint, CGSize, Type,
};

use crate::elements::{RawElement, Role};
use crate::error::{DeviceError, Result};
use crate::geometry::{Display, OsPoint, OsRect};
use crate::platform::{Focus, Foreground};

const MAX_VISITED: usize = 4000;
const MAX_DEPTH: usize = 40;
const TIME_LIMIT: Duration = Duration::from_millis(400);
/// How long one attribute read may wait for a busy app.
const MESSAGING_TIMEOUT_S: f32 = 0.25;

pub(super) fn foreground(display: &Display, limit: usize) -> Result<Foreground> {
    let names = Names::new();
    let Some(app) = focused_app(&names)? else {
        return Ok(Foreground::default());
    };
    let window = attribute(&app, &names.focused_window).and_then(as_element);
    let mut walk = Walk {
        names: &names,
        display,
        limit,
        visited: 0,
        deadline: Instant::now() + TIME_LIMIT,
        found: Vec::new(),
    };
    let mut roots: Vec<CFRetained<AXUIElement>> = window.iter().cloned().collect();
    let other_windows = attribute(&app, &names.windows)
        .map(|w| elements_of(&w))
        .unwrap_or_default();
    roots.extend(
        other_windows
            .into_iter()
            .filter(|w| window.as_ref() != Some(w)),
    );
    for root in &roots {
        walk.run(root);
    }
    Ok(Foreground {
        app: attribute(&app, &names.title).and_then(|v| as_string(&v)),
        title: window
            .and_then(|w| attribute(&w, &names.title))
            .and_then(|v| as_string(&v)),
        elements: walk.found,
    })
}

pub(super) fn focus() -> Result<Focus> {
    let names = Names::new();
    let Some(app) = focused_app(&names)? else {
        return Ok(Focus::default());
    };
    let window = read(&app, &names.focused_window)?.and_then(as_element);
    let default_button = match window
        .map(|w| read(&w, &names.default_button))
        .transpose()?
        .flatten()
    {
        Some(button) => as_element(button)
            .map(|b| checked_label(&b, &names))
            .transpose()?
            .flatten(),
        None => None,
    };
    let focused = read(&app, &names.focused_element)?.and_then(as_element);
    let focused_button = match focused {
        Some(element) if pressable(&element, &names)? => checked_label(&element, &names)?,
        _ => None,
    };
    Ok(Focus {
        app: attribute(&app, &names.title).and_then(|v| as_string(&v)),
        executable: executable_of(&app),
        default_button,
        focused_button,
    })
}

fn pressable(element: &AXUIElement, names: &Names) -> Result<bool> {
    let role = read(element, &names.role)?
        .and_then(|v| as_string(&v))
        .unwrap_or_default();
    Ok(role_of(&role, "").is_some_and(Role::is_pressable))
}

/// The app with the keyboard focus. The system-wide element's AXFocusedApplication can come back empty while an app
/// is active and answers fine itself (it did on GitHub's virtual Macs), so then the frontmost app according to
/// NSWorkspace is asked directly.
fn focused_app(names: &Names) -> Result<Option<CFRetained<AXUIElement>>> {
    // SAFETY: creating the system-wide element and setting this process's timeout have no preconditions.
    let system = unsafe { AXUIElement::new_system_wide() };
    unsafe { system.set_messaging_timeout(MESSAGING_TIMEOUT_S) };
    let error = match attribute_or_error(&system, &names.focused_application) {
        Ok(value) => return Ok(as_element(value)),
        Err(error) => error,
    };
    let Some(pid) = NSWorkspace::sharedWorkspace()
        .frontmostApplication()
        .map(|app| app.processIdentifier())
    else {
        return match error {
            AXError::NoValue => Ok(None),
            error => Err(DeviceError::os(
                "AXFocusedApplication",
                format!("AXError {}", error.0),
            )),
        };
    };
    // SAFETY: creating an element for a process id has no preconditions.
    let app = unsafe { AXUIElement::new_application(pid) };
    unsafe { app.set_messaging_timeout(MESSAGING_TIMEOUT_S) };
    Ok(Some(app))
}

/// The system-wide AXFocusedApplication read as it is, for the live tests to report.
#[cfg(test)]
pub(super) fn system_wide_focus() -> std::result::Result<(), i32> {
    // SAFETY: as in `focused_app`.
    let system = unsafe { AXUIElement::new_system_wide() };
    attribute_or_error(&system, &CFString::from_static_str("AXFocusedApplication"))
        .map(drop)
        .map_err(|e| e.0)
}

/// How many parents of the element under a point are looked at for the button it belongs to.
const MAX_CLIMB: usize = 4;

pub(super) fn element_at(at: OsPoint) -> Result<Option<RawElement>> {
    // SAFETY: as in `focused_app`.
    let system = unsafe { AXUIElement::new_system_wide() };
    unsafe { system.set_messaging_timeout(MESSAGING_TIMEOUT_S) };
    let mut hit: *const AXUIElement = ptr::null();
    // SAFETY: `hit` is a valid out pointer; on success it holds a +1 reference that `from_raw` takes over.
    let error = unsafe {
        system.copy_element_at_position(at.x as f32, at.y as f32, NonNull::from(&mut hit))
    };
    // Nothing there is an answer; an app that does not answer (CannotComplete after the messaging timeout) is not.
    match error {
        AXError::Success => {}
        AXError::NoValue => return Ok(None),
        error => {
            return Err(DeviceError::os(
                "AXUIElementCopyElementAtPosition",
                format!("AXError {}", error.0),
            ));
        }
    }
    let Some(mut element) =
        NonNull::new(hit.cast_mut()).map(|e| unsafe { CFRetained::from_raw(e) })
    else {
        return Ok(None);
    };
    let names = Names::new();
    let mut first = None;
    for _ in 0..=MAX_CLIMB {
        let text = |name: &CFString| -> Result<String> {
            Ok(read(&element, name)?
                .and_then(|v| as_string(&v))
                .unwrap_or_default())
        };
        if let Some(role) = role_of(&text(&names.role)?, &text(&names.subrole)?) {
            let found = reported_at(&element, role, &names)?;
            if role.is_pressable() {
                return Ok(Some(found));
            }
            first.get_or_insert(found);
        }
        match read(&element, &names.parent)?.and_then(as_element) {
            Some(parent) => element = parent,
            None => break,
        }
    }
    Ok(first)
}

/// An element found under a point, described like the walk's elements but without its value, which nothing needs.
fn reported_at(element: &AXUIElement, role: Role, names: &Names) -> Result<RawElement> {
    let point = attribute(element, &names.position).and_then(|v| as_point(&v));
    let size = attribute(element, &names.size).and_then(|v| as_size(&v));
    let frame = point.zip(size).map_or(
        OsRect {
            x: 0.0,
            y: 0.0,
            w: 0.0,
            h: 0.0,
        },
        |(p, s)| frame_of(p, s),
    );
    Ok(RawElement {
        role,
        label: checked_label(element, names)?.unwrap_or_default(),
        value: None,
        focused: false,
        frame,
    })
}

/// The element's label; an app that does not answer is an error, because a missing label must not pass as harmless.
fn checked_label(element: &AXUIElement, names: &Names) -> Result<Option<String>> {
    for name in [&names.title, &names.description] {
        if let Some(label) = read(element, name)?
            .and_then(|v| as_string(&v))
            .filter(|l| !l.trim().is_empty())
        {
            return Ok(Some(label));
        }
    }
    Ok(None)
}

/// An attribute's value, `None` when the element has no such value, and an error when the app does not answer
/// (CannotComplete after the messaging timeout) or the element is gone.
fn read(element: &AXUIElement, name: &CFString) -> Result<Option<CFRetained<CFType>>> {
    match attribute_or_error(element, name) {
        Ok(value) => Ok(Some(value)),
        Err(error) if is_absent(error) => Ok(None),
        Err(error) => Err(DeviceError::os(
            "AXUIElementCopyAttributeValue",
            format!("AXError {}", error.0),
        )),
    }
}

/// Errors that mean "there is no such value", as opposed to "the app could not be asked".
fn is_absent(error: AXError) -> bool {
    matches!(error, AXError::NoValue | AXError::AttributeUnsupported)
}

/// The file name of the app's executable, e.g. `Terminal`.
fn executable_of(app: &AXUIElement) -> Option<String> {
    let mut pid: libc::pid_t = 0;
    // SAFETY: `pid` is a valid out pointer.
    if unsafe { app.pid(NonNull::from(&mut pid)) } != AXError::Success {
        return None;
    }
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: `path` has the length passed.
    let length = unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    let path = std::str::from_utf8(path.get(..usize::try_from(length).ok()?)?).ok()?;
    path.rsplit('/').next().map(str::to_owned)
}

/// Attribute names, made once per `foreground` or `focus`.
struct Names {
    focused_application: CFRetained<CFString>,
    focused_window: CFRetained<CFString>,
    focused_element: CFRetained<CFString>,
    default_button: CFRetained<CFString>,
    windows: CFRetained<CFString>,
    role: CFRetained<CFString>,
    subrole: CFRetained<CFString>,
    parent: CFRetained<CFString>,
    position: CFRetained<CFString>,
    size: CFRetained<CFString>,
    title: CFRetained<CFString>,
    description: CFRetained<CFString>,
    value: CFRetained<CFString>,
    /// Read for every node: role, subrole, position, size, children.
    structure: CFRetained<CFArray<CFString>>,
    /// Read for nodes that are reported: title, description, enabled, focused, placeholder.
    details: CFRetained<CFArray<CFString>>,
}

impl Names {
    fn new() -> Self {
        let list = |names: &[&'static str]| {
            CFArray::from_retained_objects(
                &names
                    .iter()
                    .map(|n| CFString::from_static_str(n))
                    .collect::<Vec<_>>(),
            )
        };
        Self {
            focused_application: CFString::from_static_str("AXFocusedApplication"),
            focused_window: CFString::from_static_str("AXFocusedWindow"),
            focused_element: CFString::from_static_str("AXFocusedUIElement"),
            default_button: CFString::from_static_str("AXDefaultButton"),
            windows: CFString::from_static_str("AXWindows"),
            role: CFString::from_static_str("AXRole"),
            subrole: CFString::from_static_str("AXSubrole"),
            parent: CFString::from_static_str("AXParent"),
            position: CFString::from_static_str("AXPosition"),
            size: CFString::from_static_str("AXSize"),
            title: CFString::from_static_str("AXTitle"),
            description: CFString::from_static_str("AXDescription"),
            value: CFString::from_static_str("AXValue"),
            structure: list(&["AXRole", "AXSubrole", "AXPosition", "AXSize", "AXChildren"]),
            details: list(&[
                "AXTitle",
                "AXDescription",
                "AXEnabled",
                "AXFocused",
                "AXPlaceholderValue",
            ]),
        }
    }
}

struct Walk<'a> {
    names: &'a Names,
    display: &'a Display,
    limit: usize,
    visited: usize,
    deadline: Instant,
    found: Vec<RawElement>,
}

impl Walk<'_> {
    /// Depth first, so elements come in reading order. `clip` is the area of the screen the node can show in.
    fn run(&mut self, root: &AXUIElement) {
        let mut stack = vec![(root.retain(), self.display.os_bounds(), 0)];
        while let Some((node, clip, depth)) = stack.pop() {
            if self.is_done() {
                return;
            }
            self.visited += 1;
            let Some(structure) = attributes(&node, &self.names.structure) else {
                continue;
            };
            let [ax_role, subrole, position, size, children] = structure;
            let ax_role = ax_role.and_then(|v| as_string(&v)).unwrap_or_default();
            let subrole = subrole.and_then(|v| as_string(&v)).unwrap_or_default();
            let frame = position
                .zip(size)
                .and_then(|(p, s)| Some(frame_of(as_point(&p)?, as_size(&s)?)));
            let visible = match frame {
                Some(frame) if frame.w > 0.0 && frame.h > 0.0 => match intersect(frame, clip) {
                    Some(visible) => Some(visible),
                    None => continue,
                },
                _ => None,
            };
            let role = role_of(&ax_role, &subrole);
            if let (Some(role), Some(visible)) = (role, visible) {
                self.report(&node, role, visible);
            }
            if depth >= MAX_DEPTH || role.is_some_and(is_leaf) {
                continue;
            }
            let child_clip = match (clips_children(&ax_role), visible) {
                (true, Some(visible)) => visible,
                _ => clip,
            };
            let children = children.map(|c| elements_of(&c)).unwrap_or_default();
            stack.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|child| (child, child_clip, depth + 1)),
            );
        }
    }

    fn is_done(&self) -> bool {
        self.found.len() >= self.limit
            || self.visited >= MAX_VISITED
            || Instant::now() >= self.deadline
    }

    fn report(&mut self, node: &AXUIElement, role: Role, frame: OsRect) {
        let Some([title, description, enabled, focused, placeholder]) =
            attributes(node, &self.names.details)
        else {
            return;
        };
        if enabled.and_then(|v| as_bool(&v)) == Some(false) {
            return;
        }
        let text = |v: Option<CFRetained<CFType>>| {
            v.and_then(|v| as_string(&v))
                .filter(|s| !s.trim().is_empty())
        };
        let label = text(title)
            .or_else(|| text(description))
            .or_else(|| text(placeholder))
            .unwrap_or_default();
        // A password field's value is never even read.
        let value = if role == Role::PasswordField || !has_value(role) {
            None
        } else {
            attribute(node, &self.names.value).and_then(|v| value_text(&v))
        };
        let focused = focused.and_then(|v| as_bool(&v)).unwrap_or(false);
        self.found.push(RawElement {
            role,
            label,
            value,
            focused,
            frame,
        });
    }
}

fn role_of(role: &str, subrole: &str) -> Option<Role> {
    Some(match (role, subrole) {
        (_, "AXSecureTextField") | ("AXSecureTextField", _) => Role::PasswordField,
        (_, "AXSearchField") => Role::SearchField,
        ("AXTextField" | "AXTextArea", _) => Role::TextField,
        ("AXButton", _) => Role::Button,
        ("AXLink", _) => Role::Link,
        ("AXMenuItem" | "AXMenuBarItem", _) => Role::MenuItem,
        ("AXRadioButton", "AXTabButton") => Role::Tab,
        ("AXRadioButton", _) => Role::RadioButton,
        ("AXCheckBox", "AXSwitch") | ("AXToggle", _) => Role::Switch,
        ("AXCheckBox", _) => Role::CheckBox,
        ("AXComboBox", _) => Role::ComboBox,
        ("AXPopUpButton" | "AXMenuButton", _) => Role::PopUpButton,
        ("AXSlider", _) => Role::Slider,
        ("AXIncrementor", _) => Role::Stepper,
        ("AXDisclosureTriangle", _) => Role::Disclosure,
        ("AXRow", _) => Role::ListItem,
        _ => return None,
    })
}

/// Elements whose insides hold nothing else to press.
fn is_leaf(role: Role) -> bool {
    !matches!(
        role,
        Role::Link | Role::ListItem | Role::MenuItem | Role::Tab
    )
}

fn has_value(role: Role) -> bool {
    matches!(
        role,
        Role::TextField
            | Role::SearchField
            | Role::ComboBox
            | Role::CheckBox
            | Role::Switch
            | Role::RadioButton
            | Role::Slider
    )
}

/// Containers that cut off what lies outside them.
fn clips_children(role: &str) -> bool {
    matches!(role, "AXWindow" | "AXScrollArea" | "AXSheet" | "AXDrawer")
}

fn frame_of(position: CGPoint, size: CGSize) -> OsRect {
    OsRect {
        x: position.x,
        y: position.y,
        w: size.width,
        h: size.height,
    }
}

fn intersect(a: OsRect, b: OsRect) -> Option<OsRect> {
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    (right > left && bottom > top).then_some(OsRect {
        x: left,
        y: top,
        w: right - left,
        h: bottom - top,
    })
}

/// An attribute's value; `None` when the element has none or does not answer.
fn attribute(element: &AXUIElement, name: &CFString) -> Option<CFRetained<CFType>> {
    attribute_or_error(element, name).ok()
}

fn attribute_or_error(
    element: &AXUIElement,
    name: &CFString,
) -> std::result::Result<CFRetained<CFType>, AXError> {
    let mut value: *const CFType = ptr::null();
    // SAFETY: `value` is a valid out pointer; on success it holds a +1 reference that `from_raw` takes over.
    let error = unsafe { element.copy_attribute_value(name, NonNull::from(&mut value)) };
    if error != AXError::Success {
        return Err(error);
    }
    NonNull::new(value.cast_mut())
        .map(|v| unsafe { CFRetained::from_raw(v) })
        .ok_or(AXError::NoValue)
}

/// Several attributes in one message; a missing one is `None`.
fn attributes<const N: usize>(
    element: &AXUIElement,
    names: &CFArray<CFString>,
) -> Option<[Option<CFRetained<CFType>>; N]> {
    let mut values: *const CFArray = ptr::null();
    // SAFETY: `names` is an array of CFStrings and `values` a valid out pointer; on success it holds a +1 reference.
    let error = unsafe {
        element.copy_multiple_attribute_values(
            names.as_opaque(),
            AXCopyMultipleAttributeOptions::empty(),
            NonNull::from(&mut values),
        )
    };
    if error != AXError::Success {
        return None;
    }
    let values = NonNull::new(values.cast_mut()).map(|v| unsafe { CFRetained::from_raw(v) })?;
    let items = items(&values);
    // Missing attributes come back as AXValues holding an AXError, which none of the conversions accept.
    Some(std::array::from_fn(|i| items.get(i).cloned()))
}

fn items(array: &CFArray) -> Vec<CFRetained<CFType>> {
    (0..array.count())
        .filter_map(|i| {
            // SAFETY: `i` is within the array, whose values are CF objects.
            let item = unsafe { array.value_at_index(i) };
            NonNull::new(item.cast_mut().cast::<CFType>())
                .map(|item| unsafe { CFRetained::retain(item) })
        })
        .collect()
}

fn elements_of(value: &CFType) -> Vec<CFRetained<AXUIElement>> {
    value
        .downcast_ref::<CFArray>()
        .map(items)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|item| item.downcast::<AXUIElement>().ok())
        .collect()
}

fn as_element(value: CFRetained<CFType>) -> Option<CFRetained<AXUIElement>> {
    value.downcast::<AXUIElement>().ok()
}

fn as_string(value: &CFType) -> Option<String> {
    value.downcast_ref::<CFString>().map(ToString::to_string)
}

fn as_bool(value: &CFType) -> Option<bool> {
    value.downcast_ref::<CFBoolean>().map(CFBoolean::as_bool)
}

/// The value as a person would read it: text as it is, numbers without a needless ".0".
fn value_text(value: &CFType) -> Option<String> {
    if let Some(number) = value.downcast_ref::<CFNumber>() {
        return number.as_f64().map(|n| {
            if n.fract() == 0.0 {
                format!("{}", n as i64)
            } else {
                format!("{n}")
            }
        });
    }
    as_bool(value)
        .map(|b| b.to_string())
        .or_else(|| as_string(value))
}

fn as_point(value: &CFType) -> Option<CGPoint> {
    ax_value(value, AXValueType::CGPoint, CGPoint { x: 0.0, y: 0.0 })
}

fn as_size(value: &CFType) -> Option<CGSize> {
    ax_value(
        value,
        AXValueType::CGSize,
        CGSize {
            width: 0.0,
            height: 0.0,
        },
    )
}

fn ax_value<T>(value: &CFType, kind: AXValueType, mut out: T) -> Option<T> {
    let value = value.downcast_ref::<AXValue>()?;
    // SAFETY: `out` has the layout of the C struct that `kind` names, and AXValueGetValue checks the kind.
    let filled = unsafe { value.value(kind, NonNull::from(&mut out).cast::<c_void>()) };
    filled.then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_that_does_not_answer_is_not_an_absent_value() {
        assert!(is_absent(AXError::NoValue));
        assert!(is_absent(AXError::AttributeUnsupported));
        assert!(!is_absent(AXError::CannotComplete));
        assert!(!is_absent(AXError::APIDisabled));
        assert!(!is_absent(AXError::InvalidUIElement));
    }

    #[test]
    fn secure_fields_are_password_fields_whatever_their_role() {
        assert_eq!(
            role_of("AXTextField", "AXSecureTextField"),
            Some(Role::PasswordField)
        );
        assert_eq!(role_of("AXSecureTextField", ""), Some(Role::PasswordField));
        assert_eq!(
            role_of("AXTextField", "AXSearchField"),
            Some(Role::SearchField)
        );
        assert_eq!(role_of("AXTextField", ""), Some(Role::TextField));
    }

    #[test]
    fn tabs_and_switches_are_told_apart_from_radio_buttons_and_checkboxes() {
        assert_eq!(role_of("AXRadioButton", "AXTabButton"), Some(Role::Tab));
        assert_eq!(role_of("AXRadioButton", ""), Some(Role::RadioButton));
        assert_eq!(role_of("AXCheckBox", "AXSwitch"), Some(Role::Switch));
        assert_eq!(role_of("AXCheckBox", ""), Some(Role::CheckBox));
    }

    #[test]
    fn static_text_and_groups_are_not_reported() {
        assert_eq!(role_of("AXStaticText", ""), None);
        assert_eq!(role_of("AXGroup", ""), None);
        assert_eq!(role_of("AXScrollArea", ""), None);
    }

    #[test]
    fn a_frame_is_cut_to_what_its_scroll_area_shows() {
        let area = OsRect {
            x: 0.0,
            y: 100.0,
            w: 300.0,
            h: 200.0,
        };
        let half_shown = OsRect {
            x: 10.0,
            y: 280.0,
            w: 50.0,
            h: 40.0,
        };
        assert_eq!(
            intersect(half_shown, area),
            Some(OsRect {
                x: 10.0,
                y: 280.0,
                w: 50.0,
                h: 20.0
            })
        );
        assert_eq!(
            intersect(
                OsRect {
                    x: 10.0,
                    y: 400.0,
                    w: 50.0,
                    h: 40.0
                },
                area
            ),
            None
        );
    }
}
