//! End-to-end tests of the devices part: two app clients against a real local AgentHub (crates/testkit), one showing
//! a synthetic screen through [`FakeHost`], the other viewing and controlling it through the same code the windows
//! use. Also the fakes the unit tests share.
mod fake_agent;
#[cfg(unix)]
mod tests;

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agenthub_core::screen::{Frame, Rect, encode_picture};
use agenthub_core::{
    Call, CallAnswer, CancelToken, DeviceHost, Element, Error, FrameSink, InputEvent, ScreenAnswer, ScreenSize, SessionInfo,
};
use agenthub_device::Question;

use super::hosting::question::{Answer, Questions};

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

/// A screen in memory, standing in for crates/device: a grey picture with a white bar that moves on every frame. An
/// agent's `approve` goes to the person as a question ([`Questions`], as the overlay keeps it) that nobody answers
/// here, so it ends only when the call is withdrawn.
pub struct FakeHost {
    pub size: ScreenSize,
    capturing: Arc<AtomicBool>,
    pub frames: Arc<AtomicU32>,
    pub inputs: Mutex<Vec<InputEvent>>,
    pub sessions: Mutex<Vec<SessionInfo>>,
    pub calls: Mutex<Vec<Call>>,
    pub questions: Mutex<Questions>,
    pub answers: Recorded,
}

pub const FRAME_EVERY: Duration = Duration::from_millis(20);

impl FakeHost {
    pub fn new(size: ScreenSize) -> Self {
        Self {
            size,
            capturing: Arc::default(),
            frames: Arc::default(),
            inputs: Mutex::default(),
            sessions: Mutex::default(),
            calls: Mutex::default(),
            questions: Mutex::default(),
            answers: Recorded::default(),
        }
    }

    pub fn is_capturing(&self) -> bool {
        self.capturing.load(Ordering::SeqCst)
    }

    fn screen_answer(&self, edge: u32) -> agenthub_core::Result<CallAnswer> {
        let pixels = picture(self.size, 0);
        let frame = Frame { width: self.size.width, height: self.size.height, stride: self.size.width as usize * 4, bgra: &pixels, dirty: None };
        let picture = encode_picture(&frame, edge.min(160), 80)?;
        let button = Element { id: 1, role: "button".into(), label: Some("OK".into()), value: None, focused: false, x: 10, y: 20, w: 40, h: 20 };
        Ok(CallAnswer::Screen(ScreenAnswer { app: Some("Fake".into()), title: None, screen: self.size, elements: vec![button], note: None, picture }))
    }

    fn ask_person(&self, agent: String, task: String, cancel: &CancelToken) -> agenthub_core::Result<CallAnswer> {
        self.questions.lock().unwrap().ask(&Question::UseDevice { agent, task }, Box::new(self.answers.clone()), Instant::now());
        while !cancel.wait_timeout(Duration::from_millis(20)) {}
        self.questions.lock().unwrap().refuse_open();
        Err(Error::Cancelled)
    }
}

/// The white bar's rows in frame `n`.
fn bar_rows(size: ScreenSize, n: u32) -> std::ops::Range<u32> {
    let top = (n * 8) % size.height;
    top..(top + 8).min(size.height)
}

fn picture(size: ScreenSize, n: u32) -> Vec<u8> {
    let mut pixels = vec![90u8; (size.width * size.height * 4) as usize];
    for y in bar_rows(size, n) {
        let row = (y * size.width * 4) as usize;
        pixels[row..row + (size.width * 4) as usize].fill(255);
    }
    pixels
}

impl DeviceHost for FakeHost {
    fn screen(&self) -> agenthub_core::Result<ScreenSize> {
        Ok(self.size)
    }

    fn start_capture(&self, sink: FrameSink) -> agenthub_core::Result<()> {
        self.capturing.store(true, Ordering::SeqCst);
        let (capturing, frames, size) = (self.capturing.clone(), self.frames.clone(), self.size);
        std::thread::spawn(move || {
            while capturing.load(Ordering::SeqCst) {
                let n = frames.fetch_add(1, Ordering::SeqCst);
                let pixels = picture(size, n);
                let dirty = [Rect::new(0, 0, size.width, size.height)];
                sink.push(&Frame { width: size.width, height: size.height, stride: size.width as usize * 4, bgra: &pixels, dirty: Some(&dirty) });
                std::thread::sleep(FRAME_EVERY);
            }
        });
        Ok(())
    }

    fn stop_capture(&self) {
        self.capturing.store(false, Ordering::SeqCst);
    }

    fn input(&self, events: &[InputEvent]) -> agenthub_core::Result<()> {
        self.inputs.lock().unwrap().extend_from_slice(events);
        Ok(())
    }

    fn call(&self, call: Call, cancel: CancelToken) -> agenthub_core::Result<CallAnswer> {
        self.calls.lock().unwrap().push(call.clone());
        match call {
            Call::Look { edge } | Call::Act { edge, .. } => self.screen_answer(edge),
            Call::Show { .. } => Ok(CallAnswer::Shown),
            Call::Approve { agent, task } => self.ask_person(agent, task, &cancel),
        }
    }

    fn session_changed(&self, sessions: &[SessionInfo]) {
        *self.sessions.lock().unwrap() = sessions.to_vec();
    }
}
