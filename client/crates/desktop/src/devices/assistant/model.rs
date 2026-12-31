//! One live assistant session as the bar shows it: what the person said, what the agent says and does, step by step.
//! Events can reach the app before the answer to `assist.start` does; those are kept until the session's id is known.
use std::collections::VecDeque;

use agenthub_core::AssistEvent;

use super::summary::{ToolStep, summarise};

/// Steps kept; older ones scroll away for good.
const MAX_STEPS: usize = 300;
/// Characters of one answer kept, so a runaway agent cannot fill the memory.
const MAX_ANSWER_CHARS: usize = 20_000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Nothing started yet: the person types the first instruction.
    Ready,
    Starting,
    Working,
    /// Done with everything said so far; it listens for more.
    Listening,
    Stopped(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// An instruction, or a correction while it worked.
    You { text: String, correction: bool },
    Says(String),
    Did(Vec<String>),
    Showed { text: String, frames: usize },
    Problem(String),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AssistError {
    #[error("type what the assistant should do")]
    Empty,
    #[error("the assistant is starting; wait a moment")]
    Starting,
    #[error("the assistant is not running")]
    NotRunning,
}

#[derive(Debug)]
pub struct Session {
    id: Option<String>,
    phase: Phase,
    agent: Option<String>,
    steps: VecDeque<Step>,
    early: Vec<(String, AssistEvent)>,
}

impl Default for Session {
    fn default() -> Self {
        Self { id: None, phase: Phase::Ready, agent: None, steps: VecDeque::new(), early: Vec::new() }
    }
}

impl Session {
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    /// The account and model that work, once started.
    pub fn agent(&self) -> Option<&str> {
        self.agent.as_deref()
    }

    pub fn steps(&self) -> impl Iterator<Item = &Step> {
        self.steps.iter()
    }

    pub fn is_running(&self) -> bool {
        matches!(self.phase, Phase::Starting | Phase::Working | Phase::Listening)
    }

    /// The first instruction: returns the text to start with. A stopped session starts over.
    pub fn begin(&mut self, text: &str) -> Result<String, AssistError> {
        let text = non_empty(text)?;
        if self.is_running() {
            return Err(AssistError::Starting);
        }
        *self = Self::default();
        self.phase = Phase::Starting;
        self.push(Step::You { text: text.clone(), correction: false });
        Ok(text)
    }

    /// The server started it as `id`.
    pub fn started(&mut self, id: String) {
        self.id = Some(id.clone());
        if self.phase == Phase::Starting {
            self.phase = Phase::Working;
        }
        for (assist, event) in std::mem::take(&mut self.early) {
            if assist == id {
                self.event(&assist, event);
            }
        }
    }

    pub fn start_failed(&mut self, message: String) {
        self.early.clear();
        self.phase = Phase::Stopped(message);
    }

    /// Something more to do, or a correction while it works. Returns the session to say it to.
    pub fn say(&mut self, text: &str) -> Result<(String, String), AssistError> {
        let text = non_empty(text)?;
        let id = match (&self.phase, &self.id) {
            (Phase::Starting, _) => return Err(AssistError::Starting),
            (Phase::Working | Phase::Listening, Some(id)) => id.clone(),
            _ => return Err(AssistError::NotRunning),
        };
        let correction = self.phase == Phase::Working;
        self.phase = Phase::Working;
        self.push(Step::You { text: text.clone(), correction });
        Ok((id, text))
    }

    pub fn event(&mut self, assist: &str, event: AssistEvent) {
        if matches!(self.phase, Phase::Stopped(_)) {
            return;
        }
        if self.id.as_deref() != Some(assist) {
            if self.phase == Phase::Starting && self.id.is_none() {
                self.early.push((assist.to_owned(), event));
            }
            return;
        }
        match event {
            AssistEvent::Started { account, model } => self.agent = Some(format!("{account} · {model}")),
            AssistEvent::Delta { text } => self.add_words(&text),
            AssistEvent::Action { tool, input } => self.push(match summarise(&tool, &input) {
                ToolStep::Did(lines) => Step::Did(lines),
                ToolStep::Showed { text, frames } => Step::Showed { text, frames },
            }),
            AssistEvent::Idle { error } => {
                if let Some(error) = error {
                    self.push(Step::Problem(error));
                }
                if self.phase == Phase::Working {
                    self.phase = Phase::Listening;
                }
            }
            AssistEvent::Error { message } => self.push(Step::Problem(message)),
            AssistEvent::Stopped { reason } => self.phase = Phase::Stopped(reason.unwrap_or_else(|| "Stopped".to_owned())),
        }
    }

    /// Something on this side went wrong (the instruction could not be sent).
    pub fn problem(&mut self, message: String) {
        self.push(Step::Problem(message));
    }

    fn add_words(&mut self, text: &str) {
        if let Some(Step::Says(said)) = self.steps.back_mut() {
            if said.len() + text.len() <= MAX_ANSWER_CHARS {
                said.push_str(text);
            }
            return;
        }
        self.push(Step::Says(text.to_owned()));
    }

    fn push(&mut self, step: Step) {
        if self.steps.len() == MAX_STEPS {
            self.steps.pop_front();
        }
        self.steps.push_back(step);
    }
}

fn non_empty(text: &str) -> Result<String, AssistError> {
    let text = text.trim();
    if text.is_empty() { Err(AssistError::Empty) } else { Ok(text.to_owned()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn delta(text: &str) -> AssistEvent {
        AssistEvent::Delta { text: text.into() }
    }

    #[test]
    fn a_session_shows_instruction_words_actions_and_corrections_in_order() {
        let mut session = Session::default();
        assert_eq!(session.begin("  Open Notes "), Ok("Open Notes".into()));
        assert_eq!(session.say("x"), Err(AssistError::Starting));
        session.started("a1".into());
        session.event("a1", AssistEvent::Started { account: "Claude".into(), model: "sonnet".into() });
        session.event("a1", delta("Opening "));
        session.event("a1", delta("Notes."));
        session.event("a1", AssistEvent::Action { tool: "act".into(), input: r#"{"actions":[{"type":"open","target":"Notes"}]}"#.into() });
        assert_eq!(session.say("Use Safari instead"), Ok(("a1".into(), "Use Safari instead".into())));
        session.event("a1", AssistEvent::Idle { error: None });
        assert_eq!(session.phase(), &Phase::Listening);
        assert_eq!(session.agent(), Some("Claude · sonnet"));
        assert_eq!(session.steps().cloned().collect::<Vec<_>>(), [
            Step::You { text: "Open Notes".into(), correction: false },
            Step::Says("Opening Notes.".into()),
            Step::Did(vec!["Open Notes".into()]),
            Step::You { text: "Use Safari instead".into(), correction: true },
        ]);
        assert_eq!(session.say("Now a list").map(|(_, _)| ()), Ok(()));
        assert!(matches!(session.steps().last(), Some(Step::You { correction: false, .. })), "said while listening: a new instruction");
    }

    #[test]
    fn events_that_arrive_before_the_start_answer_are_kept() {
        let mut session = Session::default();
        session.begin("Go").unwrap();
        session.event("a7", delta("early"));
        session.event("other", delta("not ours"));
        session.started("a7".into());
        assert_eq!(session.steps().last(), Some(&Step::Says("early".into())));
    }

    #[test]
    fn a_stopped_session_takes_no_more_instructions_and_can_start_over() {
        let mut session = Session::default();
        session.begin("Go").unwrap();
        session.started("a1".into());
        session.event("a1", AssistEvent::Stopped { reason: Some("Stopped".into()) });
        assert_eq!(session.say("more"), Err(AssistError::NotRunning));
        session.event("a1", delta("late words are ignored"));
        assert_eq!(session.begin("Again"), Ok("Again".into()));
        assert_eq!(session.steps().count(), 1);
        let mut refused = Session::default();
        refused.begin("Go").unwrap();
        refused.start_failed("does not allow agents".into());
        assert_eq!(refused.phase(), &Phase::Stopped("does not allow agents".into()));
        assert_eq!(refused.begin("   "), Err(AssistError::Empty));
    }
}
