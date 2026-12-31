//! This computer as a device: crates/device's `DesktopHost` answers viewers and agents, and [`DesktopOverlay`]
//! shows the person what happens: the frames of `show`, the questions, and the indicator with its Stop button.
pub mod indicator;
pub mod question;
pub mod windows;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use agenthub_core::SessionInfo;
use agenthub_core::AgentStopper;
use agenthub_device::{ConfirmReply, OsRect, Overlay, Question, StopReason};
use gpui::{App, AsyncApp, Context, WeakEntity};

use super::state::DevicesState;

use question::{Answer, AnswerError, Choice, Questions};

/// What crates/device asked the overlay, handed from its threads to the UI thread.
pub enum OverlayRequest {
    Show { text: String, marks: Vec<OsRect> },
    Ask(Question, ConfirmReply),
    Withdraw,
    Stopped(StopReason),
    Sessions(Vec<SessionInfo>),
}

/// The `Overlay` crates/device calls, from any thread.
pub struct DesktopOverlay {
    requests: async_channel::Sender<OverlayRequest>,
    window_numbers: Arc<Mutex<Vec<u32>>>,
    stopper: AgentStopper,
}

impl DesktopOverlay {
    pub fn new(stopper: AgentStopper, window_numbers: Arc<Mutex<Vec<u32>>>) -> (Self, async_channel::Receiver<OverlayRequest>) {
        let (requests, received) = async_channel::unbounded();
        (Self { requests, window_numbers, stopper }, received)
    }

    fn send(&self, request: OverlayRequest) {
        // Closed only when the app is going away; then nobody is left to show anything to.
        let _ = self.requests.try_send(request);
    }
}

impl Overlay for DesktopOverlay {
    fn show(&self, text: &str, marks: &[OsRect]) {
        self.send(OverlayRequest::Show { text: text.to_owned(), marks: marks.to_vec() });
    }

    fn ask(&self, question: Question, reply: ConfirmReply) {
        self.send(OverlayRequest::Ask(question, reply));
    }

    fn withdraw_question(&self) {
        self.send(OverlayRequest::Withdraw);
    }

    fn agents_stopped(&self, reason: StopReason) {
        // At once on this thread: the server withdraws the agents' approvals even while the UI thread is busy.
        self.stopper.stop();
        self.send(OverlayRequest::Stopped(reason));
    }

    fn sessions_changed(&self, sessions: &[SessionInfo]) {
        self.send(OverlayRequest::Sessions(sessions.to_vec()));
    }

    fn excluded_windows(&self) -> Vec<u32> {
        self.window_numbers.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// What the overlay windows show now.
#[derive(Default)]
pub struct OverlayState {
    pub questions: Questions,
    pub shown_text: String,
    pub marks: Vec<OsRect>,
    pub sessions: Vec<SessionInfo>,
    /// Said for a moment after the person stopped everything.
    pub notice: Option<&'static str>,
}

const STOPPED_NOTICE: &str = "Stopped. Agents must ask again before they use this computer.";
const NOTICE_TIME: std::time::Duration = std::time::Duration::from_secs(4);

impl OverlayState {
    pub fn show(&mut self, text: String, marks: Vec<OsRect>, cx: &mut Context<Self>) {
        self.shown_text = text;
        self.marks = marks;
        cx.notify();
    }

    pub fn ask(&mut self, question: &Question, reply: Box<dyn Answer>, cx: &mut Context<Self>) {
        self.questions.ask(question, reply, Instant::now());
        let armed = self.questions.armed_at();
        cx.notify();
        // Redraw once the buttons take clicks, so they look it.
        cx.spawn(async move |this, cx| {
            if let Some(at) = armed {
                cx.background_executor().timer(at.saturating_duration_since(Instant::now())).await;
            }
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    pub fn answer(&mut self, choice: Choice, cx: &mut Context<Self>) -> Result<(), AnswerError> {
        self.questions.answer(choice, Instant::now())?;
        cx.notify();
        Ok(())
    }

    pub fn withdraw(&mut self, cx: &mut Context<Self>) {
        self.questions.refuse_open();
        cx.notify();
    }

    pub fn set_sessions(&mut self, sessions: Vec<SessionInfo>, cx: &mut Context<Self>) {
        self.sessions = sessions;
        cx.notify();
    }

    /// Everything stopped: no question, no frames, and a short notice that says so.
    pub fn stopped(&mut self, cx: &mut Context<Self>) {
        self.questions.refuse_open();
        self.shown_text.clear();
        self.marks.clear();
        self.notice = Some(STOPPED_NOTICE);
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(NOTICE_TIME).await;
            this.update(cx, |this, cx| {
                this.notice = None;
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

/// Hands the overlay's requests to `state` on the UI thread, until the overlay or the state is gone. Holding the
/// state only weakly lets a replaced sign-in's state, and the host and overlay it owns, go away.
pub fn forward_requests(received: async_channel::Receiver<OverlayRequest>, state: WeakEntity<DevicesState>, cx: &mut App) {
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(request) = received.recv().await {
            if state.update(cx, |state, cx| state.overlay_request(request, cx)).is_err() {
                return;
            }
        }
    })
    .detach();
}
