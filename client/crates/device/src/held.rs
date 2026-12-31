//! What injected input left pressed, so it can be released when the rest of it is dropped.
use crate::geometry::OsPoint;
use crate::keys::KeyCode;
use crate::platform::{MouseButton, OsInput};

/// Keys and buttons that were pressed and not yet released.
#[derive(Default)]
pub(crate) struct Held {
    pub keys: Vec<KeyCode>,
    buttons: Vec<(MouseButton, OsPoint)>,
}

impl Held {
    pub fn note(&mut self, input: &OsInput) {
        match *input {
            OsInput::Key { key, down } => {
                // A key held long repeats its press; it is still one key to release.
                self.keys.retain(|&k| k != key);
                if down {
                    self.keys.push(key);
                }
            }
            OsInput::Button {
                at,
                button,
                down: true,
                ..
            } => self.buttons.push((button, at)),
            OsInput::Button {
                button,
                down: false,
                ..
            } => self.buttons.retain(|&(b, _)| b != button),
            OsInput::Move(_) | OsInput::Wheel { .. } | OsInput::Text(_) => {}
        }
    }

    pub fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }

    pub fn releases(&self) -> Vec<OsInput> {
        let buttons = self.buttons.iter().map(|&(button, at)| OsInput::Button {
            at,
            button,
            down: false,
            clicks: 1,
        });
        let keys = self
            .keys
            .iter()
            .rev()
            .map(|&key| OsInput::Key { key, down: false });
        buttons.chain(keys).collect()
    }
}
