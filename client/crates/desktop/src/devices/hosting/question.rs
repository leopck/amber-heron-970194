//! The question an agent's call puts to the person at this computer (`Question` of crates/device), as the words the
//! window shows, and the one open question with its reply. Refusing is the default: closing, withdrawing, a newer
//! question or the app going away all refuse. Neither button takes a click until the question has been on the screen
//! for [`ARM_DELAY`], so a question that appears under a moving mouse is not answered by accident.
use std::time::{Duration, Instant};

use agenthub_device::prompts::{
    ACT_FOOTNOTE, ACT_TITLE, AGENT_SAYS_HEADING, APPROVE_AGENT_HEADING, APPROVE_FOOTNOTE, APPROVE_TASK_HEADING, APPROVE_TITLE,
    DEVICE_SEES_HEADING,
};
use agenthub_device::{ConfirmReply, Question};

pub const ARM_DELAY: Duration = Duration::from_millis(800);

/// Who a section's lines come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Recognised by this computer itself.
    Device,
    /// Written by the agent; the device cannot check it.
    Agent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub heading: &'static str,
    pub lines: Vec<String>,
    pub source: Source,
}

/// What the question window shows, all plain text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuestionText {
    pub title: &'static str,
    pub sections: Vec<Section>,
    pub footnote: &'static str,
}

impl QuestionText {
    pub fn of(question: &Question) -> Self {
        match question {
            Question::Act { device_sees, agent_says } => {
                let mut sections = Vec::new();
                if !device_sees.is_empty() {
                    sections.push(Section { heading: DEVICE_SEES_HEADING, lines: device_sees.clone(), source: Source::Device });
                }
                if let Some(says) = agent_says {
                    sections.push(Section { heading: AGENT_SAYS_HEADING, lines: vec![says.clone()], source: Source::Agent });
                }
                Self { title: ACT_TITLE, sections, footnote: ACT_FOOTNOTE }
            }
            Question::UseDevice { agent, task } => Self {
                title: APPROVE_TITLE,
                sections: vec![
                    Section { heading: APPROVE_AGENT_HEADING, lines: vec![agent.clone()], source: Source::Agent },
                    Section { heading: APPROVE_TASK_HEADING, lines: vec![task.clone()], source: Source::Agent },
                ],
                footnote: APPROVE_FOOTNOTE,
            },
        }
    }
}

/// Where the person's answer goes.
pub trait Answer {
    fn give(self, allowed: bool);
}

impl Answer for ConfirmReply {
    fn give(self, allowed: bool) {
        if allowed { self.allow() } else { self.refuse() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Allow,
    Refuse,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum AnswerError {
    #[error("no question is open")]
    NoQuestion,
    #[error("the question appeared {0:?} ago; buttons take clicks after {ARM_DELAY:?}")]
    TooSoon(Duration),
}

struct Open<A> {
    text: QuestionText,
    reply: A,
    shown_at: Instant,
}

/// At most one open question.
pub struct Questions<A: Answer> {
    open: Option<Open<A>>,
}

impl<A: Answer> Default for Questions<A> {
    fn default() -> Self {
        Self { open: None }
    }
}

impl<A: Answer> Questions<A> {
    /// Opens `question`; one still open is refused (the device asks one at a time, so that one was withdrawn).
    pub fn ask(&mut self, question: &Question, reply: A, now: Instant) {
        self.refuse_open();
        self.open = Some(Open { text: QuestionText::of(question), reply, shown_at: now });
    }

    pub fn current(&self) -> Option<&QuestionText> {
        self.open.as_ref().map(|open| &open.text)
    }

    /// When the buttons start taking clicks; `None` without a question.
    pub fn armed_at(&self) -> Option<Instant> {
        self.open.as_ref().map(|open| open.shown_at + ARM_DELAY)
    }

    pub fn answer(&mut self, choice: Choice, now: Instant) -> Result<(), AnswerError> {
        let open = self.open.as_ref().ok_or(AnswerError::NoQuestion)?;
        let shown_for = now.saturating_duration_since(open.shown_at);
        if shown_for < ARM_DELAY {
            return Err(AnswerError::TooSoon(shown_for));
        }
        let open = self.open.take().ok_or(AnswerError::NoQuestion)?;
        open.reply.give(choice == Choice::Allow);
        Ok(())
    }

    /// The call was withdrawn, the person stopped everything, or the window closed: refused.
    pub fn refuse_open(&mut self) {
        if let Some(open) = self.open.take() {
            open.reply.give(false);
        }
    }
}

impl<A: Answer> Drop for Questions<A> {
    fn drop(&mut self) {
        self.refuse_open();
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    #[derive(Clone, Default)]
    struct Recorded(Rc<RefCell<Vec<bool>>>);

    impl Answer for Recorded {
        fn give(self, allowed: bool) {
            self.0.borrow_mut().push(allowed);
        }
    }

    fn act() -> Question {
        Question::Act { device_sees: vec!["Press \u{201c}Send\u{201d} in Mail".into()], agent_says: Some("Sends the report".into()) }
    }

    #[test]
    fn what_the_device_recognised_stays_apart_from_the_agents_words() {
        let text = QuestionText::of(&act());
        assert_eq!(text.title, ACT_TITLE);
        assert_eq!(text.sections[0], Section { heading: DEVICE_SEES_HEADING, lines: vec!["Press \u{201c}Send\u{201d} in Mail".into()], source: Source::Device });
        assert_eq!(text.sections[1], Section { heading: AGENT_SAYS_HEADING, lines: vec!["Sends the report".into()], source: Source::Agent });
        let alone = QuestionText::of(&Question::Act { device_sees: vec![], agent_says: Some("x".into()) });
        assert_eq!(alone.sections.len(), 1, "the agent's words alone, still marked as not checked");
        assert_eq!(alone.sections[0].source, Source::Agent);
    }

    #[test]
    fn approving_an_agent_shows_its_name_and_task_as_its_own_words() {
        let text = QuestionText::of(&Question::UseDevice { agent: "Claude (claude-sonnet)".into(), task: "Tidy the desktop".into() });
        assert_eq!(text.title, APPROVE_TITLE);
        assert!(text.sections.iter().all(|s| s.source == Source::Agent));
        assert_eq!(text.footnote, APPROVE_FOOTNOTE);
    }

    #[test]
    fn a_click_before_the_buttons_are_armed_answers_nothing() {
        let answers = Recorded::default();
        let mut questions = Questions::default();
        let shown = Instant::now();
        questions.ask(&act(), answers.clone(), shown);
        assert!(matches!(questions.answer(Choice::Allow, shown + Duration::from_millis(100)), Err(AnswerError::TooSoon(_))));
        assert!(questions.current().is_some());
        assert!(answers.0.borrow().is_empty());
        questions.answer(Choice::Allow, shown + ARM_DELAY).unwrap();
        assert_eq!(*answers.0.borrow(), [true]);
        assert_eq!(questions.answer(Choice::Allow, shown + ARM_DELAY), Err(AnswerError::NoQuestion));
    }

    #[test]
    fn withdrawing_replacing_or_dropping_refuses() {
        let answers = Recorded::default();
        let mut questions = Questions::default();
        let now = Instant::now();
        questions.ask(&act(), answers.clone(), now);
        questions.refuse_open();
        questions.ask(&act(), answers.clone(), now);
        questions.ask(&act(), answers.clone(), now);
        drop(questions);
        assert_eq!(*answers.0.borrow(), [false, false, false]);
    }
}
