//! What a device offers to other devices and agents of its owner: implemented by crates/device on desktops and by
//! Swift/Kotlin on phones (through the `bindings` feature).
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::Result;
use crate::screen::Frame;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScreenSize {
    pub width: u32,
    pub height: u32,
}

pub trait DeviceHost: Send + Sync {
    fn screen(&self) -> Result<ScreenSize>;
    /// Starts delivering frames to `sink` until [`DeviceHost::stop_capture`]. The newest frame wins: core paces
    /// with the viewer's acknowledgements (at most two pictures in flight) and leaves frames out meanwhile.
    fn start_capture(&self, sink: FrameSink) -> Result<()>;
    fn stop_capture(&self);
    fn input(&self, events: &[InputEvent]) -> Result<()>;
    /// Blocking; core runs it on a worker thread. `cancel` fires on `call.cancel` or when the connection is lost.
    fn call(&self, call: Call, cancel: CancelToken) -> Result<CallAnswer>;
    /// Who is watching or controlling this device now, for the visible indicator. Empty: nobody.
    fn session_changed(&self, sessions: &[SessionInfo]);
}

/// Where a capturing [`DeviceHost`] delivers frames. Cheap to clone; may be called from any thread.
#[derive(Clone)]
pub struct FrameSink {
    pub(crate) target: Arc<dyn FrameTarget>,
}

pub(crate) trait FrameTarget: Send + Sync {
    fn push(&self, frame: &Frame<'_>);
}

/// A closure as a frame target, for [`FrameSink::from_fn`].
struct FnTarget<F>(F);

impl<F: Fn(&Frame<'_>) + Send + Sync> FrameTarget for FnTarget<F> {
    fn push(&self, frame: &Frame<'_>) {
        (self.0)(frame);
    }
}

impl FrameSink {
    pub(crate) fn new(target: Arc<dyn FrameTarget>) -> Self {
        Self { target }
    }

    /// A sink that hands every frame to `receive`: for testing a [`DeviceHost`]'s capture without core.
    pub fn from_fn(receive: impl Fn(&Frame<'_>) + Send + Sync + 'static) -> Self {
        Self {
            target: Arc::new(FnTarget(receive)),
        }
    }

    /// Hands over one captured frame. Returns quickly: the frame is encoded at once when the viewer has room,
    /// otherwise only remembered as the newest one.
    pub fn push(&self, frame: &Frame<'_>) {
        self.target.push(frame);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MouseButton {
    Left,
    Middle,
    Right,
}

impl MouseButton {
    pub(crate) fn wire_number(self) -> u8 {
        match self {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
        }
    }

    pub(crate) fn from_wire_number(n: u8) -> Option<Self> {
        match n {
            0 => Some(MouseButton::Left),
            1 => Some(MouseButton::Middle),
            2 => Some(MouseButton::Right),
            _ => None,
        }
    }
}

/// Input from a viewer, in pixels of the controlled screen (origin top left).
#[derive(Clone, Debug, PartialEq)]
pub enum InputEvent {
    Move {
        x: i32,
        y: i32,
    },
    Down {
        x: i32,
        y: i32,
        button: MouseButton,
    },
    Up {
        x: i32,
        y: i32,
        button: MouseButton,
    },
    Wheel {
        x: i32,
        y: i32,
        dx: f64,
        dy: f64,
    },
    /// `code` as in the web's `KeyboardEvent.code` (`KeyA`, `Enter`, `ShiftLeft`, …).
    Key {
        code: String,
        down: bool,
    },
    Text {
        text: String,
    },
}

/// What an agent asks a device to do (`call` frame). Coordinates are pixels of the controlled screen.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    /// The screen now; the picture's longest side at most `edge` pixels.
    Look { edge: u32 },
    /// Run `actions` in order, wait until the screen settled, answer like `Look`. With `confirm`, the person must
    /// allow it on the device first.
    Act {
        edge: u32,
        actions: Vec<Action>,
        confirm: Option<String>,
    },
    /// Show `text` on the screen with frames around `marks`.
    Show { text: String, marks: Vec<Mark> },
    /// An agent in a chat asks, once per run, to use this device for `task`. Answer [`CallAnswer::Approval`]. Core
    /// answers "not allowed" itself when the host fails, or after [`APPROVAL_TIMEOUT`] (it cancels the token then).
    Approve { agent: String, task: String },
}

/// How long a person has to answer [`Call::Approve`].
pub const APPROVAL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// An element id from the last `Look`/`Act` answer.
    Element(u32),
    Point {
        x: i32,
        y: i32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Click {
        at: Target,
        button: MouseButton,
        count: u8,
    },
    Move {
        at: Target,
    },
    Drag {
        at: Target,
        to_x: i32,
        to_y: i32,
    },
    /// Pixels; positive `dy` scrolls down.
    Scroll {
        at: Target,
        dx: i32,
        dy: i32,
    },
    Type {
        text: String,
    },
    /// A key or combination such as `enter`, `cmd+s`, `ctrl+shift+t`.
    Key {
        keys: String,
    },
    /// The name of an app, or an http(s) address.
    Open {
        target: String,
    },
    Wait {
        ms: u32,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Element(u32),
    Rect { x: i32, y: i32, w: u32, h: u32 },
}

/// A device's answer to a [`Call`].
#[derive(Clone, Debug, PartialEq)]
pub enum CallAnswer {
    /// The answer to `Look` and `Act`.
    Screen(ScreenAnswer),
    /// The answer to `Show`.
    Shown,
    /// The answer to `Approve`: whether the person allowed it.
    Approval(bool),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenAnswer {
    pub app: Option<String>,
    pub title: Option<String>,
    pub screen: ScreenSize,
    /// At most 150 visible, interactable elements; their ids stay valid until the next `Look`/`Act`.
    pub elements: Vec<Element>,
    /// Something was left out (an `Act` that was interrupted, say).
    pub note: Option<String>,
    /// The screen with its longest side at most `edge`; [`crate::screen::encode_picture`] makes it.
    pub picture: Picture,
}

/// An element: its top left corner and size in pixels of the screen (not of the picture).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Element {
    pub id: u32,
    pub role: String,
    pub label: Option<String>,
    pub value: Option<String>,
    pub focused: bool,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

impl std::fmt::Debug for Picture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Picture({}x{}, {} bytes)",
            self.width,
            self.height,
            self.jpeg.len()
        )
    }
}

/// Fires when a call is withdrawn. Clone it freely; every clone sees the same state.
#[derive(Clone, Default)]
pub struct CancelToken {
    state: Arc<(Mutex<bool>, Condvar)>,
}

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        let (flag, wake) = &*self.state;
        *flag.lock().unwrap_or_else(PoisonError::into_inner) = true;
        wake.notify_all();
    }

    pub fn is_cancelled(&self) -> bool {
        *self.state.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Blocks until cancelled or `timeout` passed. Returns whether it was cancelled.
    pub fn wait_timeout(&self, timeout: Duration) -> bool {
        let (flag, wake) = &*self.state;
        let deadline = Instant::now() + timeout;
        let mut cancelled = flag.lock().unwrap_or_else(PoisonError::into_inner);
        while !*cancelled {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            cancelled = wake
                .wait_timeout(cancelled, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

impl std::fmt::Debug for CancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "CancelToken(cancelled: {})", self.is_cancelled())
    }
}

/// Someone using this device right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    /// The session number, or the call id for an agent.
    pub id: u32,
    /// The viewer's device name, or "Agent".
    pub from: String,
    pub kind: SessionKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SessionKind {
    View,
    Control,
    Agent,
}
