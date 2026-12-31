//! The person at the device always wins: their own mouse or keyboard input stops a running `act` at once, and Esc
//! twice stops every agent and control session.
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use crate::error::{Result, StopReason};
use crate::interrupt::Interrupt;
use crate::overlay::Overlay;
use crate::platform::{KeyKind, PersonInput, PersonWatch, Platform};

/// Two Escape presses closer together than this are "Esc twice".
const ESCAPE_TWICE_WITHIN: Duration = Duration::from_millis(700);

pub(crate) struct PersonMonitor {
    platform: Arc<dyn Platform>,
    overlay: Arc<dyn Overlay>,
    state: Arc<Mutex<MonitorState>>,
}

#[derive(Default)]
struct MonitorState {
    watch: Option<Box<dyn PersonWatch>>,
    /// An agent or a viewer may control the device, so Esc twice must be heard even between calls.
    sessions_active: bool,
    /// The call that is running, which Esc twice stops.
    call: Option<Arc<Interrupt>>,
    /// The call whose input is being injected now, which any input of the person stops.
    guarded: Option<Arc<Interrupt>>,
    last_escape: Option<Instant>,
}

impl MonitorState {
    /// Esc twice must be heard while any call of an agent runs (the first approval question too, before any
    /// session exists), and between calls while someone may control the device.
    fn needs_watch(&self) -> bool {
        self.sessions_active || self.call.is_some() || self.guarded.is_some()
    }
}

impl PersonMonitor {
    pub fn new(platform: Arc<dyn Platform>, overlay: Arc<dyn Overlay>) -> Self {
        Self {
            platform,
            overlay,
            state: Arc::default(),
        }
    }

    /// Registers the running call for Esc twice, and listens for it, until the returned value is dropped.
    pub fn running(&self, call: Arc<Interrupt>) -> RunningCall<'_> {
        let mut state = self.lock();
        state.call = Some(call);
        // Without the control permission there is no watch; then nothing can be controlled either, and an approval
        // question is still answered by the person in the window.
        if self.platform.permissions().control {
            self.ensure_watch(&mut state).ok();
        }
        RunningCall { monitor: self }
    }

    /// Stops `call` on any input of the person until the returned value is dropped.
    pub fn guard(&self, call: Arc<Interrupt>) -> Result<Guard<'_>> {
        let mut state = self.lock();
        state.guarded = Some(call);
        if let Err(error) = self.ensure_watch(&mut state) {
            state.guarded = None;
            return Err(error);
        }
        Ok(Guard { monitor: self })
    }

    /// Stops the running call and tells the overlay, as Esc twice does; for a stop the person made elsewhere.
    pub fn stop_everything(&self, reason: StopReason) {
        if let Some(call) = &self.lock().call {
            call.stop(reason);
        }
        self.overlay.agents_stopped(reason);
    }

    pub fn set_sessions_active(&self, active: bool) {
        let mut state = self.lock();
        state.sessions_active = active;
        if !active {
            let unneeded = take_unneeded_watch(&mut state);
            drop(state);
            drop(unneeded);
            return;
        }
        // Watching needs the control permission, which the person may not have given yet: without it nothing can be
        // controlled. A failure resurfaces as the error of the next `act`, which starts the watch again.
        if self.platform.permissions().control {
            self.ensure_watch(&mut state).ok();
        }
    }

    fn ensure_watch(&self, state: &mut MonitorState) -> Result<()> {
        if state.watch.is_none() {
            let state_for_watch = Arc::downgrade(&self.state);
            let overlay = Arc::clone(&self.overlay);
            let report =
                Arc::new(move |input| on_person_input(&state_for_watch, overlay.as_ref(), input));
            state.watch = Some(self.platform.watch_person(report)?);
        }
        Ok(())
    }

    fn lock(&self) -> MutexGuard<'_, MonitorState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Takes the watch out when nothing needs it any more. The caller drops it after unlocking the state, because
/// stopping a watch waits for its thread, which may be waiting for the state in `on_person_input`.
fn take_unneeded_watch(state: &mut MonitorState) -> Option<Box<dyn PersonWatch>> {
    if state.needs_watch() {
        return None;
    }
    state.last_escape = None;
    state.watch.take()
}

fn on_person_input(state: &Weak<Mutex<MonitorState>>, overlay: &dyn Overlay, input: PersonInput) {
    let Some(state) = state.upgrade() else { return };
    let stopped = {
        let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
        // Taken, so the stream of input that follows a takeover reports it only once.
        let takeover = state.guarded.take().map(|guarded| {
            let reason = match input {
                PersonInput::KeyDown(_) => StopReason::PersonTyped,
                PersonInput::MouseMoved | PersonInput::MouseUsed => StopReason::PersonMoved,
            };
            guarded.stop(reason);
            reason
        });
        if note_escape(&mut state, input) {
            if let Some(call) = &state.call {
                call.stop(StopReason::EscapeTwice);
            }
            Some(StopReason::EscapeTwice)
        } else {
            takeover
        }
    };
    if let Some(reason) = stopped {
        overlay.agents_stopped(reason);
    }
}

/// Remembers Escape presses; true when this one is the second of Esc twice.
fn note_escape(state: &mut MonitorState, input: PersonInput) -> bool {
    match input {
        PersonInput::KeyDown(KeyKind::Escape) => {
            let now = Instant::now();
            let twice = state
                .last_escape
                .is_some_and(|last| now.duration_since(last) < ESCAPE_TWICE_WITHIN);
            state.last_escape = if twice { None } else { Some(now) };
            twice
        }
        PersonInput::KeyDown(KeyKind::Other) => {
            state.last_escape = None;
            false
        }
        PersonInput::MouseMoved | PersonInput::MouseUsed => false,
    }
}

pub(crate) struct RunningCall<'a> {
    monitor: &'a PersonMonitor,
}

impl Drop for RunningCall<'_> {
    fn drop(&mut self) {
        let mut state = self.monitor.lock();
        state.call = None;
        let unneeded = take_unneeded_watch(&mut state);
        drop(state);
        drop(unneeded);
    }
}

pub(crate) struct Guard<'a> {
    monitor: &'a PersonMonitor,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        let mut state = self.monitor.lock();
        state.guarded = None;
        let unneeded = take_unneeded_watch(&mut state);
        drop(state);
        drop(unneeded);
    }
}
