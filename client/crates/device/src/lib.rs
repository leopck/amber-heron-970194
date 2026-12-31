//! This computer as an AgentHub device (docs/DEVICES.md): [`DesktopHost`] implements core's `DeviceHost` on macOS
//! and Windows. A viewer sees the screen and controls it; an agent looks, acts and shows, and the person at the
//! computer can always take over or stop it.
//!
//! The shared part (this crate's top level) runs calls, waits for the screen to settle, checks labels and watches
//! for the person; each operating system implements the `Platform` trait in `mac` or `windows`.

#[cfg(test)]
mod background;
mod calls;
mod clock;
mod compare;
mod elements;
mod error;
mod feed;
mod gate;
mod geometry;
mod glance;
mod host;
mod interrupt;
mod keys;
mod labels;
mod overlay;
mod person;
mod plan;
mod platform;
pub mod prompts;

#[cfg(target_os = "macos")]
mod mac;
// The Windows module's pure parts (key codes, monitor maths, element filtering) are tested on every desktop.
#[cfg(any(windows, test))]
mod windows;

#[cfg(test)]
mod tests;

pub use error::{DeviceError, StopReason};
pub use geometry::OsRect;
pub use host::DesktopHost;
pub use keys::{KeyCode, KeyCombo};
pub use overlay::{ConfirmReply, Overlay, Question};
pub use platform::{CaptureMethod, Permission, Permissions};
