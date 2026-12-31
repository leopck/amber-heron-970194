//! The agent calls: `look`, `act`, `show` and `approve`.
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use agenthub_core::host::{
    Action, Call, CallAnswer, CancelToken, Mark, MouseButton, ScreenAnswer, ScreenSize,
};
use agenthub_core::screen::{DEFAULT_QUALITY, encode_picture};

use crate::elements::{ElementTable, MAX_ELEMENTS};
use crate::error::{DeviceError, Result};
use crate::feed::{ScreenFeed, SettleRule, Settled};
use crate::gate::InputGate;
use crate::geometry::{Display, OsPoint, PxRect};
use crate::interrupt::Interrupt;
use crate::keys::KeyCode;
use crate::overlay::{ConfirmReply, Overlay, Question};
use crate::person::Guard;
use crate::person::PersonMonitor;
use crate::plan::{
    Checkpoint, Context, Pauses, Plan, Step, act_question, agent_confirmed, click_risk, key_risks,
    press_risk,
};
use crate::platform::{Foreground, OsInput, Permission, Platform};
use crate::prompts::{self, AGENT_NAME_MAX_CHARS, TASK_MAX_CHARS, one_line};

/// How often a wait for the person's answer looks whether the call was stopped meanwhile.
const ANSWER_CHECK: Duration = Duration::from_millis(20);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Timing {
    pub settle: SettleRule,
    /// How long to wait for the first frame after the capture started.
    pub first_frame: Duration,
    pub pauses: Pauses,
}

impl Timing {
    pub const STANDARD: Timing = Timing {
        settle: SettleRule::STANDARD,
        first_frame: Duration::from_secs(3),
        pauses: Pauses::STANDARD,
    };
}

pub(crate) struct Calls {
    platform: Arc<dyn Platform>,
    feed: Arc<ScreenFeed>,
    overlay: Arc<dyn Overlay>,
    person: Arc<PersonMonitor>,
    /// The elements of the last answer, which ids in the next call refer to.
    elements: Mutex<ElementTable>,
    /// The display of the last answer, which the coordinates in the next `act` refer to.
    answered_display: Mutex<Option<Display>>,
    one_at_a_time: Mutex<()>,
    gate: Arc<InputGate>,
    timing: Timing,
}

impl Calls {
    pub fn new(
        platform: Arc<dyn Platform>,
        feed: Arc<ScreenFeed>,
        overlay: Arc<dyn Overlay>,
        person: Arc<PersonMonitor>,
        gate: Arc<InputGate>,
        timing: Timing,
    ) -> Self {
        Self {
            platform,
            feed,
            overlay,
            person,
            elements: Mutex::default(),
            answered_display: Mutex::default(),
            one_at_a_time: Mutex::new(()),
            gate,
            timing,
        }
    }

    pub fn run(&self, call: Call, cancel: CancelToken) -> Result<CallAnswer> {
        let _turn = self
            .one_at_a_time
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let interrupt = Arc::new(Interrupt::new(cancel));
        let _running = self.person.running(Arc::clone(&interrupt));
        match call {
            Call::Look { edge } => self.look(edge, &interrupt),
            Call::Act {
                edge,
                actions,
                confirm,
            } => self.act(edge, &actions, confirm.as_deref(), &interrupt),
            Call::Show { text, marks } => self.show(&text, &marks),
            Call::Approve { agent, task } => Ok(CallAnswer::Approval(
                self.approve(&agent, &task, &interrupt),
            )),
        }
    }

    fn look(&self, edge: u32, interrupt: &Interrupt) -> Result<CallAnswer> {
        self.require(Permission::ScreenCapture)?;
        // A call withdrawn while it waited for the one before must not start a capture.
        interrupt.check()?;
        let feed = self.feed.begin_call()?;
        self.answer(&feed.display, edge, None, interrupt)
    }

    fn act(
        &self,
        edge: u32,
        actions: &[Action],
        confirm: Option<&str>,
        interrupt: &Arc<Interrupt>,
    ) -> Result<CallAnswer> {
        self.require(Permission::ScreenCapture)?;
        self.require(Permission::Control)?;
        interrupt.check()?;
        let feed = self.feed.begin_call()?;
        let answered = *self
            .answered_display
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if feed.display_changed || answered.is_some_and(|display| display != feed.display) {
            // The agent's coordinates and elements belong to a picture of another display.
            return Err(DeviceError::DisplayChanged);
        }
        // Without the focus the plan recognises less in advance; every press, Enter and Space still has a checkpoint,
        // which asks when it cannot see either.
        let focus = self.platform.focus().unwrap_or_default();
        let plan = {
            let elements = self.elements.lock().unwrap_or_else(PoisonError::into_inner);
            Plan::new(
                actions,
                &Context {
                    elements: &elements,
                    focus: &focus,
                    display: &feed.display,
                    agent_confirmed: agent_confirmed(confirm),
                },
                self.timing.pauses,
            )?
        };
        let mut allowed = Vec::new();
        if let Some(question) = plan.question(confirm) {
            self.ask(question, interrupt)?;
            self.require_display(&feed.display)?;
            allowed.clone_from(&plan.recognised);
        }
        // One watch for the person from the first step until the screen settled.
        let mut guard = Some(self.person.guard(Arc::clone(interrupt))?);
        self.run_steps(
            &plan.steps,
            &feed.display,
            confirm,
            &mut allowed,
            &mut guard,
            interrupt,
        )?;
        let settled = self.feed.wait_settled(self.timing.settle, interrupt)?;
        drop(guard);
        let note = (settled == Settled::StillChanging).then(|| {
            format!(
                "The screen was still changing {} ms after the last action",
                self.timing.settle.longest.as_millis()
            )
        });
        self.answer(&feed.display, edge, note, interrupt)
    }

    fn show(&self, text: &str, marks: &[Mark]) -> Result<CallAnswer> {
        let display = self.platform.display()?;
        let elements = self.elements.lock().unwrap_or_else(PoisonError::into_inner);
        let frames = marks
            .iter()
            .map(|mark| match *mark {
                Mark::Element(id) => elements
                    .get(id)
                    .map(|e| e.rect)
                    .ok_or(DeviceError::UnknownElement(id)),
                Mark::Rect { x, y, w, h } => Ok(PxRect { x, y, w, h }),
            })
            .map(|rect| rect.map(|r| display.rect_to_os(r)))
            .collect::<Result<Vec<_>>>()?;
        drop(elements);
        self.overlay.show(text, &frames);
        Ok(CallAnswer::Shown)
    }

    /// Asks the person; anything but Allow is a refusal.
    fn approve(&self, agent: &str, task: &str, interrupt: &Interrupt) -> bool {
        let question = Question::UseDevice {
            agent: one_line(agent, AGENT_NAME_MAX_CHARS),
            task: one_line(task, TASK_MAX_CHARS),
        };
        self.ask(question, interrupt).is_ok()
    }

    /// Waits for the person to allow `question`.
    fn ask(&self, question: Question, interrupt: &Interrupt) -> Result<()> {
        let (reply, answer) = ConfirmReply::new();
        // Nothing injected may answer: all input waits until the question is gone.
        let _asking = self.gate.asking();
        self.overlay.ask(question, reply);
        loop {
            if let Err(reason) = interrupt.check() {
                self.overlay.withdraw_question();
                return Err(reason.into());
            }
            match answer.recv_timeout(ANSWER_CHECK) {
                Ok(true) => return Ok(()),
                Ok(false) | Err(RecvTimeoutError::Disconnected) => {
                    return Err(DeviceError::Refused);
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// Runs `steps` while `guard` watches the person for takeover; a checkpoint lifts it while the person answers.
    /// `allowed` holds what the person already allowed in this call.
    fn run_steps<'a>(
        &'a self,
        steps: &[Step],
        display: &Display,
        confirm: Option<&str>,
        allowed: &mut Vec<String>,
        guard: &mut Option<Guard<'a>>,
        interrupt: &Arc<Interrupt>,
    ) -> Result<()> {
        let mut held = Held::default();
        // Whether a step that changes something already ran, for the wording of a question.
        let mut ran = false;
        let result = steps.iter().try_for_each(|step| {
            interrupt.check()?;
            match step {
                Step::Check(checkpoint) => {
                    self.check(checkpoint, confirm, ran, allowed, guard, interrupt)?;
                    // A question may stay open for minutes, long enough to plug in a monitor.
                    self.require_display(display)
                }
                Step::Inject(input) => {
                    self.gate.admit(input, &held.keys)?;
                    self.feed.input_injected();
                    self.platform.inject(std::slice::from_ref(input))?;
                    held.note(input);
                    ran |= !matches!(input, OsInput::Move(_));
                    Ok(())
                }
                Step::Pause(duration) => Ok(interrupt.sleep(*duration)?),
                Step::Open(target) => {
                    ran = true;
                    self.feed.input_injected();
                    self.platform.open(target)
                }
            }
        });
        if result.is_err() && !held.is_empty() {
            // Nothing may stay pressed after a stop. The stop itself is what the agent must hear about, so a failing
            // release does not replace it.
            self.platform.inject(&held.releases()).ok();
        }
        result
    }

    /// Refuses to go on when the shared display is no longer `display`, which the plan's positions refer to.
    fn require_display(&self, display: &Display) -> Result<()> {
        if self.platform.display()? == *display {
            Ok(())
        } else {
            Err(DeviceError::DisplayChanged)
        }
    }

    /// Looks at what the next press or key would do now, and asks the person about anything consequential they have
    /// not allowed yet in this call.
    fn check<'a>(
        &'a self,
        checkpoint: &Checkpoint,
        confirm: Option<&str>,
        steps_ran: bool,
        allowed: &mut Vec<String>,
        guard: &mut Option<Guard<'a>>,
        interrupt: &Arc<Interrupt>,
    ) -> Result<()> {
        let new: Vec<String> = self
            .risks_now(checkpoint)
            .into_iter()
            .filter(|risk| !allowed.contains(risk))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let Some(question) = act_question(new.clone(), confirm, steps_ran) else {
            return Ok(());
        };
        // The person answers with the mouse and keyboard, which must not count as taking over.
        *guard = None;
        self.ask(question, interrupt).map_err(|error| match error {
            DeviceError::Refused => DeviceError::RefusedPartway,
            other => other,
        })?;
        allowed.extend(new);
        *guard = Some(self.person.guard(Arc::clone(interrupt))?);
        Ok(())
    }

    /// What the checkpoint's press or key would do now. When the device cannot look, that is itself the risk: the
    /// step must not run unasked.
    fn risks_now(&self, checkpoint: &Checkpoint) -> Vec<String> {
        let cannot_see = |error: DeviceError| vec![prompts::cannot_see(&error.to_string())];
        let focus = match self.platform.focus() {
            Ok(focus) => focus,
            Err(error) => return cannot_see(error),
        };
        match checkpoint {
            Checkpoint::Press {
                at,
                button,
                signals,
            } => match self.platform.element_at(*at) {
                Ok(element) => {
                    let target = element.as_ref().map(|e| (e.role, e.label.as_str()));
                    let press = press_risk(target, &focus, *signals);
                    press
                        .into_iter()
                        .chain(click_risk(*button, &focus))
                        .collect()
                }
                Err(error) => cannot_see(error),
            },
            Checkpoint::Key {
                key,
                typed,
                signals,
            } => key_risks(*key, typed, &focus, *signals),
        }
    }

    fn answer(
        &self,
        display: &Display,
        edge: u32,
        note: Option<String>,
        interrupt: &Interrupt,
    ) -> Result<CallAnswer> {
        let frame = self
            .feed
            .current_frame(self.timing.first_frame, interrupt)?;
        let picture = encode_picture(&frame.frame(), edge, DEFAULT_QUALITY)
            .map_err(|e| DeviceError::os("encode_picture", e))?;
        drop(frame);
        let (foreground, note) = self.foreground(display, note)?;
        let table = ElementTable::new(foreground.elements, display);
        let elements = table.to_wire();
        *self.elements.lock().unwrap_or_else(PoisonError::into_inner) = table;
        *self
            .answered_display
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(*display);
        Ok(CallAnswer::Screen(ScreenAnswer {
            app: foreground.app,
            title: foreground.title,
            screen: ScreenSize {
                width: display.size.width,
                height: display.size.height,
            },
            elements,
            note,
            picture,
        }))
    }

    /// Elements need the control permission; without it the agent still gets the picture, and is told why the list
    /// is empty.
    fn foreground(
        &self,
        display: &Display,
        note: Option<String>,
    ) -> Result<(Foreground, Option<String>)> {
        if self.platform.permissions().control {
            return Ok((self.platform.foreground(display, MAX_ELEMENTS)?, note));
        }
        let missing = format!(
            "No element list: {}",
            DeviceError::PermissionMissing(Permission::Control)
        );
        Ok((
            Foreground::default(),
            Some(note.map_or(missing.clone(), |note| format!("{note}. {missing}"))),
        ))
    }

    fn require(&self, permission: Permission) -> Result<()> {
        if self.platform.permissions().has(permission) {
            Ok(())
        } else {
            Err(DeviceError::PermissionMissing(permission))
        }
    }
}

/// Keys and buttons that were pressed and not yet released.
#[derive(Default)]
struct Held {
    keys: Vec<KeyCode>,
    buttons: Vec<(MouseButton, OsPoint)>,
}

impl Held {
    fn note(&mut self, input: &OsInput) {
        match *input {
            OsInput::Key { key, down: true } => self.keys.push(key),
            OsInput::Key { key, down: false } => self.keys.retain(|&k| k != key),
            OsInput::Button {
                at,
                button,
                down: true,
                ..
            } => self.buttons.push((button, at)),
            OsInput::Button {
                button,
                down: false,
                ..
            } => self.buttons.retain(|&(b, _)| b != button),
            OsInput::Move(_) | OsInput::Wheel { .. } | OsInput::Text(_) => {}
        }
    }

    fn is_empty(&self) -> bool {
        self.keys.is_empty() && self.buttons.is_empty()
    }

    fn releases(&self) -> Vec<OsInput> {
        let buttons = self.buttons.iter().map(|&(button, at)| OsInput::Button {
            at,
            button,
            down: false,
            clicks: 1,
        });
        let keys = self
            .keys
            .iter()
            .rev()
            .map(|&key| OsInput::Key { key, down: false });
        buttons.chain(keys).collect()
    }
}
