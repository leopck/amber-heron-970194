//! The last check before any input is injected, for agents and viewers alike: nothing while the person is being
//! asked, no keys or text while one of AgentHub's own windows has the keyboard, and never AgentHub's own shortcuts.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::error::{DeviceError, Result};
use crate::keys::{KeyCode, KeyCombo};
use crate::overlay::Overlay;
use crate::platform::OsInput;

const QUESTION_OPEN: &str =
    "the person is being asked something on this device; input waits until they answer";
const APP_HAS_KEYBOARD: &str =
    "AgentHub itself has the keyboard; keys and text from agents or other devices cannot go there";
const RESERVED: &str = "that key combination belongs to AgentHub itself";

pub(crate) struct InputGate {
    asking: AtomicBool,
    reserved: Mutex<Vec<KeyCombo>>,
    overlay: Arc<dyn Overlay>,
}

impl InputGate {
    pub fn new(overlay: Arc<dyn Overlay>) -> Self {
        Self {
            asking: AtomicBool::new(false),
            reserved: Mutex::default(),
            overlay,
        }
    }

    pub fn set_reserved(&self, shortcuts: &[KeyCombo]) {
        *self.reserved.lock().unwrap_or_else(PoisonError::into_inner) = shortcuts.to_vec();
    }

    pub fn is_asking(&self) -> bool {
        self.asking.load(Ordering::SeqCst)
    }

    /// Marks the person as being asked until the returned value is dropped.
    pub fn asking(&self) -> Asking<'_> {
        self.asking.store(true, Ordering::SeqCst);
        Asking(&self.asking)
    }

    /// Lets `input` through or says why not; `held` are the keys this stream of input holds down. Releases always pass,
    /// so nothing stays pressed.
    pub fn admit(&self, input: &OsInput, held: &[KeyCode]) -> Result<()> {
        if matches!(
            input,
            OsInput::Button { down: false, .. } | OsInput::Key { down: false, .. }
        ) {
            return Ok(());
        }
        if self.is_asking() {
            return Err(DeviceError::Blocked(QUESTION_OPEN.into()));
        }
        let typing = matches!(input, OsInput::Key { .. } | OsInput::Text(_));
        if typing && self.overlay.has_keyboard() {
            return Err(DeviceError::Blocked(APP_HAS_KEYBOARD.into()));
        }
        if let OsInput::Key { key, down: true } = input
            && self.is_reserved(*key, held)
        {
            return Err(DeviceError::Blocked(RESERVED.into()));
        }
        Ok(())
    }

    fn is_reserved(&self, key: KeyCode, held: &[KeyCode]) -> bool {
        let reserved = self.reserved.lock().unwrap_or_else(PoisonError::into_inner);
        reserved
            .iter()
            .any(|combo| combo.key == key && same_modifiers(&combo.modifiers, held))
    }
}

/// Whether the modifiers held include all of a combination's, left and right counting alike. Extra modifiers do not
/// make a reserved shortcut safe (AltGr arrives as Ctrl+Alt on Windows), so they count as a match too.
fn same_modifiers(combo: &[KeyCode], held: &[KeyCode]) -> bool {
    let families = |keys: &[KeyCode]| {
        keys.iter()
            .filter_map(|&k| modifier_family(k))
            .collect::<Vec<u8>>()
    };
    let held = families(held);
    !combo.is_empty() && families(combo).iter().all(|family| held.contains(family))
}

fn modifier_family(key: KeyCode) -> Option<u8> {
    Some(match key {
        KeyCode::ShiftLeft | KeyCode::ShiftRight => 0,
        KeyCode::ControlLeft | KeyCode::ControlRight => 1,
        KeyCode::AltLeft | KeyCode::AltRight => 2,
        KeyCode::MetaLeft | KeyCode::MetaRight => 3,
        _ => return None,
    })
}

/// Clears the "asking" mark however the question ends.
pub(crate) struct Asking<'a>(&'a AtomicBool);

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}
