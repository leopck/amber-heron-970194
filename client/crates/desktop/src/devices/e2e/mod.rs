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

use std::sync::{Arc, Mutex};

use super::hosting::question::Answer;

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
