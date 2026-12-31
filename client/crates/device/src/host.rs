use std::mem;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use agenthub_core::host::{
    Call, CallAnswer, CancelToken, DeviceHost, FrameSink, InputEvent, MouseButton, ScreenSize,
    SessionInfo, SessionKind,
};

use crate::calls::{Calls, Timing};
use crate::error::{DeviceError, Result, StopReason};
use crate::feed::{CaptureEnded, ScreenFeed};
use crate::gate::InputGate;
use crate::geometry::{Display, PxPoint};
use crate::held::Held;
use crate::keys::{KeyCode, KeyCombo, TextPiece, text_pieces};
use crate::overlay::Overlay;
use crate::person::PersonMonitor;
use crate::platform::{CaptureMethod, OsInput, Permission, Permissions, Platform};

/// Why a viewer's input is not injected while the person is being asked.
/// This computer as a device: its screen, input and elements for viewers and agents of its owner.
pub struct DesktopHost {
    platform: Arc<dyn Platform>,
    feed: Arc<ScreenFeed>,
    person: Arc<PersonMonitor>,
    overlay: Arc<dyn Overlay>,
    calls: Calls,
    gate: Arc<InputGate>,
    clicks: Mutex<ClickCounter>,
    /// Keys a viewer holds down, for recognising AgentHub's own shortcuts.
    /// What a viewer's input left pressed: released when their next input is refused or they leave.
    viewer_held: Mutex<Held>,
}

impl DesktopHost {
    #[cfg(target_os = "macos")]
    pub fn new(overlay: Arc<dyn Overlay>) -> Result<Self> {
        let (hidden, through) = (Arc::clone(&overlay), Arc::clone(&overlay));
        let platform = crate::mac::MacPlatform::new(
            Box::new(move || hidden.excluded_windows()),
            Box::new(move || through.pass_through_windows()),
        );
        Ok(Self::with_platform(
            Arc::new(platform),
            overlay,
            ScreenFeed::new,
            Timing::STANDARD,
        ))
    }

    #[cfg(windows)]
    pub fn new(overlay: Arc<dyn Overlay>) -> Result<Self> {
        Ok(Self::with_platform(
            Arc::new(crate::windows::WindowsPlatform::new()?),
            overlay,
            ScreenFeed::new,
            Timing::STANDARD,
        ))
    }

    pub(crate) fn with_platform(
        platform: Arc<dyn Platform>,
        overlay: Arc<dyn Overlay>,
        feed: impl FnOnce(Arc<dyn Platform>) -> Arc<ScreenFeed>,
        timing: Timing,
    ) -> Self {
        let feed = feed(Arc::clone(&platform));
        let person = Arc::new(PersonMonitor::new(
            Arc::clone(&platform),
            Arc::clone(&overlay),
        ));
        let (stopper, viewing) = (Arc::clone(&person), Arc::clone(&overlay));
        feed.when_capture_ended(move |ended| match ended {
            CaptureEnded::StoppedByPerson => stopper.stop_everything(StopReason::SharingStopped),
            CaptureEnded::Lost => viewing.viewers_lost(),
        });
        let gate = Arc::new(InputGate::new(Arc::clone(&overlay)));
        let calls = Calls::new(
            Arc::clone(&platform),
            Arc::clone(&feed),
            Arc::clone(&overlay),
            Arc::clone(&person),
            Arc::clone(&gate),
            timing,
        );
        Self {
            platform,
            feed,
            person,
            overlay,
            calls,
            gate,
            clicks: Mutex::default(),
            viewer_held: Mutex::default(),
        }
    }

    /// AgentHub's own shortcuts (such as the one that opens the assistant), which are never injected for an agent or a
    /// viewer. Call at start and whenever the person changes one.
    pub fn set_reserved_shortcuts(&self, shortcuts: &[KeyCombo]) {
        self.gate.set_reserved(shortcuts);
    }

    /// What AgentHub may do on this computer now. Never prompts.
    pub fn permissions(&self) -> Permissions {
        self.platform.permissions()
    }

    /// Shows the system's prompt or settings for `permission`; call it only when the person asked for it.
    pub fn request_permission(&self, permission: Permission) {
        self.platform.request_permission(permission);
    }

    /// How the screen is captured right now, for the permissions view; `None` when nothing is captured.
    pub fn capture_method(&self) -> Option<CaptureMethod> {
        self.feed.capture_method()
    }

    /// Releases what the viewer's input left pressed, where it was pressed.
    fn release_viewer_input(&self) {
        let held = mem::take(
            &mut *self
                .viewer_held
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if !held.is_empty() {
            // Nothing more can be done when a release fails; the person's own input releases it then.
            self.platform.inject(&held.releases()).ok();
        }
    }

    fn require(&self, permission: Permission) -> Result<()> {
        if self.platform.permissions().has(permission) {
            Ok(())
        } else {
            Err(DeviceError::PermissionMissing(permission))
        }
    }

    fn os_input(
        &self,
        display: &Display,
        event: &InputEvent,
        into: &mut Vec<OsInput>,
    ) -> Result<()> {
        let at = |x, y| display.to_os(PxPoint { x, y });
        match event {
            InputEvent::Move { x, y } => into.push(OsInput::Move(at(*x, *y))),
            InputEvent::Down { x, y, button } => {
                let clicks = self
                    .clicks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .press(*button, PxPoint { x: *x, y: *y }, Instant::now());
                into.push(OsInput::Button {
                    at: at(*x, *y),
                    button: *button,
                    down: true,
                    clicks,
                });
            }
            InputEvent::Up { x, y, button } => {
                let clicks = self
                    .clicks
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .count();
                into.push(OsInput::Button {
                    at: at(*x, *y),
                    button: *button,
                    down: false,
                    clicks,
                });
            }
            InputEvent::Wheel { x, y, dx, dy } => into.push(OsInput::Wheel {
                at: at(*x, *y),
                dx: dx.round() as i32,
                dy: dy.round() as i32,
            }),
            InputEvent::Key { code, down } => into.push(OsInput::Key {
                key: KeyCode::from_code(code)?,
                down: *down,
            }),
            InputEvent::Text { text } => {
                into.extend(text_pieces(text).into_iter().flat_map(|piece| match piece {
                    TextPiece::Chars(chars) => vec![OsInput::Text(chars.to_owned())],
                    TextPiece::Key(key) => vec![
                        OsInput::Key { key, down: true },
                        OsInput::Key { key, down: false },
                    ],
                }))
            }
        }
        Ok(())
    }
}

impl DeviceHost for DesktopHost {
    fn screen(&self) -> agenthub_core::Result<ScreenSize> {
        let size = self.platform.display()?.size;
        Ok(ScreenSize {
            width: size.width,
            height: size.height,
        })
    }

    fn start_capture(&self, sink: FrameSink) -> agenthub_core::Result<()> {
        self.require(Permission::ScreenCapture)?;
        Ok(self.feed.start_viewer(sink)?)
    }

    fn stop_capture(&self) {
        self.release_viewer_input();
        self.feed.stop_viewer();
    }

    /// A batch whose display is not the one the viewer sees, or that came after the viewing ended, is dropped whole,
    /// never held back and replayed: its positions belong to a picture the viewer no longer has. What their earlier
    /// input left pressed is released.
    fn input(&self, events: &[InputEvent]) -> agenthub_core::Result<()> {
        self.require(Permission::Control)?;
        let display = match self.feed.display_for_input() {
            Ok(display) => display,
            Err(refused) => {
                self.release_viewer_input();
                return Err(refused.into());
            }
        };
        let mut inputs = Vec::with_capacity(events.len());
        for event in events {
            self.os_input(&display, event, &mut inputs)?;
        }
        // One event at a time, each through the gate: a question may open in the middle of a batch.
        let mut held = self
            .viewer_held
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for input in &inputs {
            self.gate.admit(input, &held.keys)?;
            self.feed.input_injected();
            self.platform.inject(std::slice::from_ref(input))?;
            held.note(input);
        }
        Ok(())
    }

    fn call(&self, call: Call, cancel: CancelToken) -> agenthub_core::Result<CallAnswer> {
        Ok(self.calls.run(call, cancel)?)
    }

    fn session_changed(&self, sessions: &[SessionInfo]) {
        self.person.set_sessions_active(
            sessions
                .iter()
                .any(|s| matches!(s.kind, SessionKind::Agent | SessionKind::Control)),
        );
        self.overlay.sessions_changed(sessions);
    }
}

/// Presses this close together, in time and place, make a double or triple click: viewers send separate presses,
/// and macOS only sees a double click when the second press says so.
const MULTI_CLICK_WITHIN: Duration = Duration::from_millis(500);
const MULTI_CLICK_DISTANCE: i32 = 4;
const MAX_CLICKS: u8 = 3;

#[derive(Default)]
struct ClickCounter {
    last: Option<(MouseButton, PxPoint, Instant)>,
    count: u8,
}

impl ClickCounter {
    fn press(&mut self, button: MouseButton, at: PxPoint, now: Instant) -> u8 {
        let continues = self.last.is_some_and(|(last_button, last_at, last_time)| {
            last_button == button
                && now.duration_since(last_time) < MULTI_CLICK_WITHIN
                && (last_at.x - at.x).abs() <= MULTI_CLICK_DISTANCE
                && (last_at.y - at.y).abs() <= MULTI_CLICK_DISTANCE
        });
        self.count = if continues {
            self.count % MAX_CLICKS + 1
        } else {
            1
        };
        self.last = Some((button, at, now));
        self.count
    }

    /// The count of the press a release belongs to.
    fn count(&self) -> u8 {
        self.count.max(1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quick_presses_in_one_place_count_up_to_a_triple_click() {
        let mut counter = ClickCounter::default();
        let start = Instant::now();
        let at = PxPoint { x: 100, y: 100 };
        let near = PxPoint { x: 103, y: 98 };
        assert_eq!(counter.press(MouseButton::Left, at, start), 1);
        assert_eq!(
            counter.press(MouseButton::Left, near, start + Duration::from_millis(200)),
            2
        );
        assert_eq!(counter.count(), 2);
        assert_eq!(
            counter.press(MouseButton::Left, at, start + Duration::from_millis(400)),
            3
        );
        assert_eq!(
            counter.press(MouseButton::Left, at, start + Duration::from_millis(600)),
            1
        );
    }

    #[test]
    fn slow_distant_or_other_button_presses_start_again() {
        let mut counter = ClickCounter::default();
        let start = Instant::now();
        let at = PxPoint { x: 100, y: 100 };
        counter.press(MouseButton::Left, at, start);
        assert_eq!(
            counter.press(MouseButton::Left, at, start + Duration::from_millis(700)),
            1
        );
        assert_eq!(
            counter.press(
                MouseButton::Left,
                PxPoint { x: 120, y: 100 },
                start + Duration::from_millis(800)
            ),
            1
        );
        assert_eq!(
            counter.press(
                MouseButton::Right,
                PxPoint { x: 120, y: 100 },
                start + Duration::from_millis(900)
            ),
            1
        );
    }
}
