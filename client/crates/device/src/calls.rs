//! The agent calls: `look`, `act`, `show` and `approve`.
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use agenthub_core::host::{
    Action, Call, CallAnswer, CancelToken, Mark, MouseButton, ScreenAnswer, ScreenSize,
};
use agenthub_core::screen::{DEFAULT_QUALITY, encode_picture};

use crate::elements::{ElementTable, MAX_ELEMENTS};
use crate::error::{DeviceError, Result};
use crate::feed::{ScreenFeed, SettleRule, Settled};
use crate::geometry::{Display, OsPoint, PxRect};
use crate::interrupt::Interrupt;
use crate::keys::KeyCode;
use crate::overlay::{ConfirmReply, Overlay, Question};
use crate::person::PersonMonitor;
use crate::plan::{Context, Pauses, Plan, Step};
use crate::platform::{Foreground, OsInput, Permission, Platform};
use crate::prompts::{AGENT_NAME_MAX_CHARS, TASK_MAX_CHARS, one_line};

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
    one_at_a_time: Mutex<()>,
    timing: Timing,
}

impl Calls {
    pub fn new(
        platform: Arc<dyn Platform>,
        feed: Arc<ScreenFeed>,
        overlay: Arc<dyn Overlay>,
        person: Arc<PersonMonitor>,
        timing: Timing,
    ) -> Self {
        Self {
            platform,
            feed,
            overlay,
            person,
            elements: Mutex::default(),
            one_at_a_time: Mutex::new(()),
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
        let feed = self.feed.begin_call()?;
        let focus = self.platform.focus()?;
        let plan = {
            let elements = self.elements.lock().unwrap_or_else(PoisonError::into_inner);
            Plan::new(
                actions,
                &Context {
                    elements: &elements,
                    focus: &focus,
                    display: &feed.display,
                },
                self.timing.pauses,
            )?
        };
        if let Some(question) = plan.question(confirm) {
            self.ask(question, interrupt)?;
        }
        let settled = {
            let _guard = self.person.guard(Arc::clone(interrupt))?;
            self.run_steps(&plan.steps, interrupt)?;
            self.feed
                .wait_settled(Instant::now(), self.timing.settle, interrupt)?
        };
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

    fn run_steps(&self, steps: &[Step], interrupt: &Interrupt) -> Result<()> {
        let mut held = Held::default();
        let result = steps.iter().try_for_each(|step| {
            interrupt.check()?;
            self.run_step(step, &mut held, interrupt)
        });
        if result.is_err() && !held.is_empty() {
            // Nothing may stay pressed after a stop. The stop itself is what the agent must hear about, so a failing
            // release does not replace it.
            self.platform.inject(&held.releases()).ok();
        }
        result
    }

    fn run_step(&self, step: &Step, held: &mut Held, interrupt: &Interrupt) -> Result<()> {
        match step {
            Step::Inject(input) => {
                self.platform.inject(std::slice::from_ref(input))?;
                held.note(input);
                Ok(())
            }
            Step::Pause(duration) => Ok(interrupt.sleep(*duration)?),
            Step::Open(target) => self.platform.open(target),
        }
    }

    fn answer(
        &self,
        display: &Display,
        edge: u32,
        note: Option<String>,
        interrupt: &Interrupt,
    ) -> Result<CallAnswer> {
        let frame = self.feed.latest_frame(self.timing.first_frame, interrupt)?;
        let picture = encode_picture(&frame.frame(), edge, DEFAULT_QUALITY)
            .map_err(|e| DeviceError::os("encode_picture", e))?;
        drop(frame);
        let (foreground, note) = self.foreground(display, note)?;
        let table = ElementTable::new(foreground.elements, display);
        let elements = table.to_wire();
        *self.elements.lock().unwrap_or_else(PoisonError::into_inner) = table;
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
