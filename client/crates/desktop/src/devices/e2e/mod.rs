//! End-to-end tests of the devices part: two app clients against a real local AgentHub (crates/testkit), one showing
//! a synthetic screen through [`FakeHost`], the other viewing and controlling it through the same code the windows
//! use. Also the fakes the unit tests share.
// The server's fake agent CLI is a shell script, so these run on Unix only (crates/testkit).
#[cfg(unix)]
mod fake_agent;
#[cfg(unix)]
mod fake_host;
#[cfg(unix)]
mod tests;

use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use agenthub_core::{Capability, Client, ClientConfig, DeviceInfo, Platform, PushRegistration};
use agenthub_device::{KeyCombo, Permission, Permissions};
use gpui::{AppContext, Entity, TestAppContext};

use super::DeviceSettings;
use super::hosting::OverlayState;
use super::hosting::question::Answer;
use super::state::{DevicesState, HostState, ThisComputer};
use crate::theme::{Mode, Theme};

/// Answers given to a question, in order.
#[derive(Clone, Default)]
pub struct Recorded(Arc<Mutex<Vec<bool>>>);

impl Recorded {
    pub fn given(&self) -> Vec<bool> {
        self.0.lock().unwrap().clone()
    }
}

impl Answer for Recorded {
    fn give(self: Box<Self>, allowed: bool) {
        self.0.lock().unwrap().push(allowed);
    }
}

/// A computer whose permissions are all missing, counting reads and requests.
#[derive(Default)]
pub struct CountingComputer {
    pub reads: AtomicUsize,
    pub requests: Mutex<Vec<Permission>>,
}

impl ThisComputer for CountingComputer {
    fn permissions(&self) -> Permissions {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Permissions { screen_capture: false, control: false }
    }

    fn request_permission(&self, permission: Permission) {
        self.requests.lock().unwrap().push(permission);
    }

    fn reserve_shortcuts(&self, _: &[KeyCombo]) {}
}

/// A client that stays offline: nothing listens on port 9.
pub fn offline_client(id: &str) -> Client {
    let device = DeviceInfo {
        id: id.into(),
        name: "Test".into(),
        platform: Platform::Mac,
        caps: vec![Capability::Screen, Capability::Input],
        allow_control: false,
        allow_agents: false,
        push: PushRegistration::Keep,
    };
    let dir = std::env::temp_dir().join(format!("agenthub-{id}-{}", std::process::id()));
    Client::new(ClientConfig::new("http://127.0.0.1:9/".parse().unwrap(), dir, device), |_| {}).unwrap()
}

/// The devices state of an offline client on `computer`, with both switches off, and the theme the views need.
pub fn devices_state(id: &str, computer: Arc<CountingComputer>, cx: &mut TestAppContext) -> Entity<DevicesState> {
    cx.update(|cx| {
        cx.set_global(Theme::new(Mode::Dark));
        gpui_component::init(cx);
    });
    let settings = DeviceSettings { id: id.into(), name: "Test".into(), allow_control: false, allow_agents: false };
    let overlay = cx.new(|_| OverlayState::default());
    cx.new(|cx| DevicesState::new(offline_client(id), settings, Rc::new(|_, _| {}), HostState::Ready(computer), overlay, cx))
}
