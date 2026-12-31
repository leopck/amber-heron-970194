//! What the shared part needs from an operating system. `mac::MacPlatform` and `windows::WindowsPlatform`
//! implement [`Platform`]; tests use a fake one.
use std::sync::Arc;
use std::time::Instant;

use agenthub_core::screen::Frame;
use url::Url;

use crate::elements::RawElement;
use crate::error::{DeviceError, Result};
use crate::geometry::{Display, OsPoint};
use crate::keys::KeyCode;

pub(crate) use agenthub_core::host::MouseButton;

pub(crate) trait Platform: Send + Sync + 'static {
    /// What this process may do now. Never prompts.
    fn permissions(&self) -> Permissions;

    /// Shows the system's prompt or settings page for `permission`. Only on the person's request.
    fn request_permission(&self, permission: Permission);

    /// The shared display, read fresh each time because displays come and go.
    fn display(&self) -> Result<Display>;

    /// Starts capturing `display`; every frame with changes goes to `frames` until the returned stream is dropped.
    fn start_capture(
        &self,
        display: &Display,
        frames: Arc<dyn FrameReceiver>,
    ) -> Result<Box<dyn CaptureStream>>;

    /// Injects `events`, marked so that [`Platform::watch_person`] does not report them. Refuses with
    /// [`DeviceError::Blocked`] input that would reach this app's own windows: a click or wheel on one of them, keys
    /// or text while this app is in front. Agents and viewers must not be able to answer its questions or change its
    /// settings.
    fn inject(&self, events: &[OsInput]) -> Result<()>;

    /// The focused app and its visible, interactable elements on `display`, at most `limit` of them, in reading
    /// order. Never reads the value of a password field.
    fn foreground(&self, display: &Display, limit: usize) -> Result<Foreground>;

    /// The focused app, and the buttons that Enter or Space would press in it. Quick: a few reads, no walk.
    fn focus(&self) -> Result<Focus>;

    /// The element a click at `at` would press: the one under the point, or the button, link or menu item it is part
    /// of (a click often lands on a button's text or image). Quick: no walk of the whole window.
    fn element_at(&self, at: OsPoint) -> Result<Option<RawElement>>;

    fn open(&self, target: &OpenTarget) -> Result<()>;

    /// Reports the person's own mouse and keyboard input until the returned watch is dropped. Input that
    /// [`Platform::inject`] made is not reported.
    fn watch_person(
        &self,
        report: Arc<dyn Fn(PersonInput) + Send + Sync>,
    ) -> Result<Box<dyn PersonWatch>>;
}

/// A frame from the capture, kept alive (and its pixels readable) for as long as it is held.
pub(crate) trait CapturedFrame: Send + Sync {
    fn frame(&self) -> Frame<'_>;

    /// When the system put this picture on the display, when it says; for latency measurements.
    fn displayed_at(&self) -> Option<Instant> {
        None
    }
}

pub(crate) trait FrameReceiver: Send + Sync {
    fn receive(&self, frame: Arc<dyn CapturedFrame>);

    /// The stream went quiet in the way that, with ScreenCaptureKit, shows a missed change: the next picture taken
    /// apart from it should come soon.
    #[cfg_attr(
        all(not(target_os = "macos"), not(test)),
        expect(dead_code, reason = "only ScreenCaptureKit's stream stalls this way")
    )]
    fn stalled(&self) {}

    /// The stream ended by itself; no frame follows.
    #[cfg_attr(
        all(not(target_os = "macos"), not(test)),
        expect(dead_code, reason = "Windows reopens its capture itself")
    )]
    fn stream_ended(&self, _end: StreamEnd) {}
}

/// Why a capture's stream ended by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    all(not(target_os = "macos"), not(test)),
    expect(dead_code, reason = "Windows reopens its capture itself")
)]
pub(crate) enum StreamEnd {
    /// The person stopped it with the system's own control (macOS's Stop Sharing).
    StoppedByPerson,
    Failed(String),
}

/// A running capture; dropping it stops the capture.
pub(crate) trait CaptureStream: Send {
    fn method(&self) -> CaptureMethod;

    /// A picture of the whole display as it is now, taken apart from the stream, for a capture whose own change
    /// tracking can miss a change; `Ok(None)` where the stream's frames are trusted as they are.
    fn picture_now(&self) -> Result<Option<Arc<dyn CapturedFrame>>> {
        Ok(None)
    }

    /// As [`CaptureStream::picture_now`], but scaled down, the same size every time: cheap enough to take every
    /// second while a viewer watches a still screen.
    fn small_picture(&self) -> Result<Option<Arc<dyn CapturedFrame>>> {
        Ok(None)
    }
}

/// How the screen is being captured, for the person to see: a fallback is slower and should not go unnoticed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMethod {
    ScreenCaptureKit,
    DesktopDuplication,
    /// Windows gives no changed rectangles this way, so every frame is compared in full.
    GraphicsCapture,
}

impl std::fmt::Display for CaptureMethod {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            CaptureMethod::ScreenCaptureKit => "ScreenCaptureKit",
            CaptureMethod::DesktopDuplication => "DXGI desktop duplication",
            CaptureMethod::GraphicsCapture => {
                "Windows.Graphics.Capture (fallback: no changed rectangles from Windows, slower)"
            }
        })
    }
}

/// A running watch for the person's input; dropping it stops watching.
pub(crate) trait PersonWatch: Send {}

/// Input in OS units, ready to inject.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum OsInput {
    Move(OsPoint),
    /// `clicks` is 2 for the second press of a double click.
    Button {
        at: OsPoint,
        button: MouseButton,
        down: bool,
        clicks: u8,
    },
    /// Pixels of the shared display; positive `dy` scrolls the content down (towards its end).
    Wheel {
        at: OsPoint,
        dx: i32,
        dy: i32,
    },
    Key {
        key: KeyCode,
        down: bool,
    },
    /// Characters only: line breaks and tabs arrive as `Key`.
    Text(String),
}

/// The person's own input, as opposed to injected input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersonInput {
    MouseMoved,
    /// A mouse button or the wheel.
    MouseUsed,
    KeyDown(KeyKind),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyKind {
    Escape,
    Other,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Foreground {
    pub app: Option<String>,
    pub title: Option<String>,
    pub elements: Vec<RawElement>,
}

/// What Enter and Space would do in the focused app.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Focus {
    /// The name a person sees.
    pub app: Option<String>,
    /// The executable's file name, e.g. `Terminal` or `WindowsTerminal.exe`.
    pub executable: Option<String>,
    /// The label of the focused window's default button, which Enter presses.
    pub default_button: Option<String>,
    /// The label of the focused element when it is a button, link or menu item, which Enter or Space presses.
    pub focused_button: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Permission {
    /// Seeing the screen (macOS: Screen Recording).
    ScreenCapture,
    /// Injecting input and reading elements (macOS: Accessibility).
    Control,
}

impl std::fmt::Display for Permission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Permission::ScreenCapture => "Screen recording",
            Permission::Control => "Control of the mouse and keyboard (Accessibility)",
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Permissions {
    pub screen_capture: bool,
    pub control: bool,
}

impl Permissions {
    pub fn has(&self, permission: Permission) -> bool {
        match permission {
            Permission::ScreenCapture => self.screen_capture,
            Permission::Control => self.control,
        }
    }
}

/// What `open` may start: an installed app by name, or a web address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OpenTarget {
    App(String),
    Web(Url),
}

const MAX_APP_NAME: usize = 100;

impl OpenTarget {
    /// Accepts an http(s) address, or an app name that cannot be mistaken for a path, a command-line option or
    /// another kind of address.
    pub fn parse(target: &str) -> Result<Self> {
        let target = target.trim();
        let refuse = || DeviceError::BadOpenTarget(target.to_owned());
        if let Ok(url) = Url::parse(target) {
            return match url.scheme() {
                "http" | "https" if url.host().is_some() => Ok(OpenTarget::Web(url)),
                _ => Err(refuse()),
            };
        }
        let plain_name = !target.is_empty()
            && target.chars().count() <= MAX_APP_NAME
            && !target.starts_with(['-', '.'])
            && !target.contains(['/', '\\', ':'])
            && !target.chars().any(char::is_control);
        if plain_name {
            Ok(OpenTarget::App(target.to_owned()))
        } else {
            Err(refuse())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_addresses_and_app_names_are_accepted() {
        assert_eq!(
            OpenTarget::parse("https://example.com/a?b=1").unwrap(),
            OpenTarget::Web(Url::parse("https://example.com/a?b=1").unwrap())
        );
        assert!(matches!(
            OpenTarget::parse("http://localhost:3000").unwrap(),
            OpenTarget::Web(_)
        ));
        assert_eq!(
            OpenTarget::parse(" Visual Studio Code ").unwrap(),
            OpenTarget::App("Visual Studio Code".into())
        );
        assert_eq!(
            OpenTarget::parse("微信").unwrap(),
            OpenTarget::App("微信".into())
        );
    }

    #[test]
    fn other_schemes_paths_and_options_are_refused() {
        for target in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "x-apple.systempreferences:com.apple.preference.security",
            "ms-settings:privacy",
            "/Applications/Calculator.app",
            "..\\Windows\\System32\\cmd.exe",
            "-a Terminal",
            "",
            "https://",
            "Notes\n--args",
        ] {
            assert!(
                matches!(
                    OpenTarget::parse(target),
                    Err(DeviceError::BadOpenTarget(_))
                ),
                "{target:?}"
            );
        }
    }
}
