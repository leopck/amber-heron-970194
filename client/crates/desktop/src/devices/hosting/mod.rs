//! This computer as a device: crates/device's `DesktopHost` answers viewers and agents, and [`DesktopOverlay`]
//! shows the person what happens: the frames of `show`, the questions, and the indicator with its Stop button.
pub mod indicator;
pub mod question;
pub mod windows;

use std::sync::PoisonError;
use std::time::Instant;

use agenthub_core::SessionInfo;
use agenthub_core::AgentStopper;
use agenthub_device::prompts::one_line;
use agenthub_device::{ConfirmReply, OsRect, Overlay, Question, StopReason};
use gpui::{App, AsyncApp, Context, WeakEntity};

use super::state::DevicesState;
use windows::WindowNumbers;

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
    window_numbers: WindowNumbers,
    stopper: AgentStopper,
}

impl DesktopOverlay {
    pub fn new(stopper: AgentStopper, window_numbers: WindowNumbers) -> (Self, async_channel::Receiver<OverlayRequest>) {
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
        // At once on this thread, even while the UI thread is busy: the server withdraws the agents' approvals, and
        // Esc twice and macOS's Stop Sharing also end the viewers' sessions.
        match reason {
            StopReason::EscapeTwice | StopReason::SharingStopped => self.stopper.stop_everything(),
            _ => self.stopper.stop(),
        }
        self.send(OverlayRequest::Stopped(reason));
    }

    fn viewers_lost(&self) {
        self.stopper.end_viewer_sessions();
    }

    fn sessions_changed(&self, sessions: &[SessionInfo]) {
        self.send(OverlayRequest::Sessions(sessions.to_vec()));
    }

    fn excluded_windows(&self) -> Vec<u32> {
        self.window_numbers.lock().unwrap_or_else(PoisonError::into_inner).all.clone()
    }

    fn pass_through_windows(&self) -> Vec<u32> {
        self.window_numbers.lock().unwrap_or_else(PoisonError::into_inner).pass_through.clone()
    }

    /// The assistant bar is the only AgentHub window that takes the keyboard without bringing AgentHub to the front
    /// (the device crate refuses keys while AgentHub is frontmost); the overlay's windows never take it.
    fn has_keyboard(&self) -> bool {
        super::assistant::bar::has_keyboard()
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
    /// Where the open question and its buttons were last laid out, in display coordinates: the live test checks that
    /// the buttons lie inside the window and clicks them there.
    pub question_buttons: Option<QuestionButtons>,
    /// Counts `show`s, so an old one's timeout leaves a newer one alone.
    shown_generation: u64,
    /// Overlay windows open and in place.
    windows_open: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QuestionButtons {
    /// The question window, as gpui has it.
    pub window: gpui::Bounds<gpui::Pixels>,
    pub allow: gpui::Bounds<gpui::Pixels>,
    pub refuse: gpui::Bounds<gpui::Pixels>,
}

/// How long an agent's `show` stays on the screen, as on Android.
const SHOW_TIME: std::time::Duration = std::time::Duration::from_secs(6);
const SHOWN_MAX_CHARS: usize = 200;
pub const STOPPED_NOTICE: &str = "Stopped. Agents must ask again before they use this computer.";
const NOTICE_TIME: std::time::Duration = std::time::Duration::from_secs(4);

impl OverlayState {
    /// An agent's `show`: its text as one clean line, gone after [`SHOW_TIME`] unless another `show` came.
    pub fn show(&mut self, text: String, marks: Vec<OsRect>, cx: &mut Context<Self>) {
        self.shown_text = one_line(&text, SHOWN_MAX_CHARS);
        self.marks = marks;
        self.shown_generation += 1;
        let generation = self.shown_generation;
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SHOW_TIME).await;
            this.update(cx, |this, cx| {
                if this.shown_generation == generation {
                    this.shown_text.clear();
                    this.marks.clear();
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub fn ask(&mut self, question: &Question, reply: Box<dyn Answer>, cx: &mut Context<Self>) {
        self.questions.ask(question, reply);
        cx.notify();
    }

    /// The question window drew the open question; the first time starts the delay before its buttons take clicks.
    pub fn question_drawn(&mut self, cx: &mut Context<Self>) {
        if !self.questions.drawn(Instant::now()) {
            return;
        }
        let armed = self.questions.armed_at();
        // Redraw once the buttons take clicks, so they look it. A timer may fire a little early: wait out the rest.
        cx.spawn(async move |this, cx| {
            if let Some(at) = armed {
                while let Some(left) = at.checked_duration_since(Instant::now()).filter(|left| !left.is_zero()) {
                    cx.background_executor().timer(left).await;
                }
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

    /// One more overlay window is open and in place.
    pub fn window_opened(&mut self, cx: &mut Context<Self>) {
        self.windows_open += 1;
        cx.notify();
    }

    /// Every overlay window is open, so the person sees what happens: until then nothing may watch or use this
    /// computer.
    pub fn on_screen(&self) -> bool {
        self.windows_open >= windows::OVERLAY_WINDOWS
    }

    /// The sign-in that fed the overlay ended: nothing it showed may stay, and its open question is refused.
    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.questions.refuse_open();
        self.question_buttons = None;
        self.shown_text.clear();
        self.marks.clear();
        self.sessions.clear();
        self.notice = None;
        cx.notify();
    }

    pub fn set_sessions(&mut self, sessions: Vec<SessionInfo>, cx: &mut Context<Self>) {
        self.sessions = sessions;
        cx.notify();
    }

    /// Everything stopped: no question, no frames, and a short notice that says so.
    pub fn stopped(&mut self, notice: &'static str, cx: &mut Context<Self>) {
        self.questions.refuse_open();
        self.shown_text.clear();
        self.marks.clear();
        self.notice = Some(notice);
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

const TOOK_OVER_NOTICE: &str = "You took over, so the agent stopped. It must ask again before it uses this computer.";
const SHARING_STOPPED_NOTICE: &str =
    "You stopped sharing the screen, so everyone watching was disconnected and the agents stopped. They must ask again.";

/// What the indicator says after the device stopped the agents for `reason`.
pub fn stopped_notice(reason: StopReason) -> &'static str {
    match reason {
        StopReason::PersonMoved | StopReason::PersonTyped => TOOK_OVER_NOTICE,
        StopReason::EscapeTwice | StopReason::Cancelled => STOPPED_NOTICE,
        StopReason::SharingStopped => SHARING_STOPPED_NOTICE,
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

#[cfg(test)]
mod tests {
    use agenthub_core::SessionKind;
    use gpui::{AppContext, TestAppContext};

    use super::*;
    use crate::devices::e2e::Recorded;

    #[gpui::test]
    fn clearing_refuses_the_open_question_and_removes_everything_shown(cx: &mut TestAppContext) {
        let overlay = cx.new(|_| OverlayState::default());
        let answers = Recorded::default();
        let question = Question::Act { device_sees: vec!["Press Send".into()], agent_says: None, steps_ran: false };
        overlay.update(cx, |overlay, cx| {
            overlay.ask(&question, Box::new(answers.clone()), cx);
            overlay.show("Here".into(), vec![OsRect { x: 1., y: 2., w: 3., h: 4. }], cx);
            overlay.set_sessions(vec![SessionInfo { id: 1, from: "Office PC".into(), kind: SessionKind::Control }], cx);
            overlay.clear(cx);
        });
        assert_eq!(answers.given(), [false]);
        overlay.read_with(cx, |overlay, _| {
            assert!(overlay.questions.current().is_none());
            assert!(overlay.marks.is_empty() && overlay.shown_text.is_empty() && overlay.sessions.is_empty());
        });
    }

    #[gpui::test]
    fn the_overlay_is_on_screen_only_once_all_its_windows_are_open(cx: &mut TestAppContext) {
        let overlay = cx.new(|_| OverlayState::default());
        for _ in 1..windows::OVERLAY_WINDOWS {
            overlay.update(cx, |overlay, cx| overlay.window_opened(cx));
        }
        assert!(!overlay.read_with(cx, |overlay, _| overlay.on_screen()));
        overlay.update(cx, |overlay, cx| overlay.window_opened(cx));
        assert!(overlay.read_with(cx, |overlay, _| overlay.on_screen()));
    }
}
