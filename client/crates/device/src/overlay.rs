use std::sync::mpsc::{self, Receiver, SyncSender};

use agenthub_core::host::SessionInfo;

use crate::error::StopReason;
use crate::geometry::OsRect;

/// What the person sees of agents and viewers on this device. crates/desktop implements it with click-through
/// windows above everything else. Positions are OS units: on macOS global points from the top left of the main
/// display, on Windows virtual-desktop pixels.
pub trait Overlay: Send + Sync {
    /// Shows `text` near the frames `marks` until the next `show`; an empty text and no marks hide it.
    fn show(&self, text: &str, marks: &[OsRect]);

    /// Asks the person `question`, with [`crate::prompts::ALLOW`] and [`crate::prompts::REFUSE`] (the default). Answer through
    /// `reply`, from any thread; dropping it, closing the question or no answer counts as Refuse. Every text in it is
    /// already one plain line of bounded length; show the agent's own words visibly apart from the device's.
    fn ask(&self, question: Question, reply: ConfirmReply);

    /// Takes the open question away unanswered: the call was withdrawn or the person stopped the agent.
    fn withdraw_question(&self);

    /// The person stopped the agents: they took over during an `act` (`PersonMoved`, `PersonTyped`), pressed Esc
    /// twice (`EscapeTwice`) or stopped the screen sharing in macOS (`SharingStopped`). Tell core, so the server
    /// withdraws the agents' permission to use this device until it is given again; for `EscapeTwice` and
    /// `SharingStopped` also end every viewer's session. Called once per stop.
    fn agents_stopped(&self, reason: StopReason);

    /// The screen capture was lost for good (it could not start again, or its permission was taken away): end every
    /// viewer's session, without stopping the agents.
    fn viewers_lost(&self);

    /// Who is watching or controlling this device now, for the visible indicator. Empty: nobody.
    fn sessions_changed(&self, sessions: &[SessionInfo]);

    /// The overlay's own windows (CGWindowIDs), which macOS captures leave out; asked for whenever a capture starts.
    /// ScreenCaptureKit ignores a window's sharing type since macOS 15. Windows does not ask: there the overlay keeps
    /// itself out with `WDA_EXCLUDEFROMCAPTURE`.
    fn excluded_windows(&self) -> Vec<u32>;

    /// The overlay's click-through windows (CGWindowIDs), which clicks pass to the app below: the frames of `show`,
    /// never the question. macOS only, like `excluded_windows`.
    fn pass_through_windows(&self) -> Vec<u32>;

    /// Whether one of AgentHub's own windows, panels included, has the keyboard now. Keys and text are then not
    /// injected, so an agent cannot type into AgentHub (for example its assistant bar). Called before every key.
    fn has_keyboard(&self) -> bool;
}

/// Something only the person at the device may decide. Headings and titles are in [`crate::prompts`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    /// An agent's `act` is about to run: Allow runs every step, Refuse none. Title [`crate::prompts::ACT_TITLE`].
    Act {
        /// What the device itself recognised in the steps, under [`crate::prompts::DEVICE_SEES_HEADING`]; may be
        /// empty.
        device_sees: Vec<String>,
        /// The agent's own description, under [`crate::prompts::AGENT_SAYS_HEADING`].
        agent_says: Option<String>,
        /// Some of the agent's steps already ran: the footnote is [`crate::prompts::ACT_FOOTNOTE_PARTWAY`] instead
        /// of [`crate::prompts::ACT_FOOTNOTE`].
        steps_ran: bool,
    },

    /// An agent in a chat asks once per run to use this device. Title [`crate::prompts::APPROVE_TITLE`].
    UseDevice { agent: String, task: String },
}

/// The person's answer to one [`Overlay::ask`].
pub struct ConfirmReply(SyncSender<bool>);

impl ConfirmReply {
    pub(crate) fn new() -> (Self, Receiver<bool>) {
        let (send, receive) = mpsc::sync_channel(1);
        (Self(send), receive)
    }

    pub fn allow(self) {
        self.answer(true);
    }

    pub fn refuse(self) {
        self.answer(false);
    }

    fn answer(self, allowed: bool) {
        // The call may already be over (withdrawn), and then nobody waits for the answer any more.
        let _ = self.0.send(allowed);
    }
}
