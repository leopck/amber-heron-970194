//! Watches the person's own mouse and keyboard with a listen-only event tap. Events that `input` injected carry
//! its mark and are left out. A listen-only tap cannot change or delay any event.
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use objc2_core_foundation::{CFMachPort, CFRetained, CFRunLoop, kCFRunLoopDefaultMode};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventMask, CGEventTapLocation, CGEventTapOptions, CGEventTapPlacement,
    CGEventTapProxy, CGEventType,
};

use super::input::INJECTED_MARK;
use crate::error::{DeviceError, Result};
use crate::platform::{KeyKind, PersonInput, PersonWatch};

/// kVK_Escape.
const ESCAPE_KEY: i64 = 0x35;

/// The tap's thread looks this often whether it should end; `Drop` also stops its run loop to end it at once.
const RUN_SLICE: Duration = Duration::from_millis(250);

const WATCHED: [CGEventType; 9] = [
    CGEventType::MouseMoved,
    CGEventType::LeftMouseDragged,
    CGEventType::RightMouseDragged,
    CGEventType::OtherMouseDragged,
    CGEventType::LeftMouseDown,
    CGEventType::RightMouseDown,
    CGEventType::OtherMouseDown,
    CGEventType::ScrollWheel,
    CGEventType::KeyDown,
];

pub(super) struct EventTapWatch {
    stop: Arc<AtomicBool>,
    run_loop: SendRunLoop,
    thread: Option<JoinHandle<()>>,
}

/// CFRunLoopStop may be called from any thread; nothing else is done with the run loop outside its own thread.
struct SendRunLoop(CFRetained<CFRunLoop>);

// SAFETY: see the type's documentation.
unsafe impl Send for SendRunLoop {}

impl PersonWatch for EventTapWatch {}

impl EventTapWatch {
    pub fn start(report: Arc<dyn Fn(PersonInput) + Send + Sync>) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let (started, result) = mpsc::channel();
        let thread_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("agenthub-person-watch".into())
            .spawn(move || run_tap(report, &thread_stop, &started))
            .map_err(|e| DeviceError::os("spawn", e))?;
        let run_loop = result
            .recv()
            .map_err(|e| DeviceError::os("CGEventTapCreate", e))??;
        Ok(Self {
            stop,
            run_loop,
            thread: Some(thread),
        })
    }
}

impl Drop for EventTapWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        self.run_loop.0.stop();
        if let Some(thread) = self.thread.take() {
            // A panic in the tap thread has already been reported by the panic hook; there is nothing left to stop.
            thread.join().ok();
        }
    }
}

/// What the tap callback gets as its user info: lives on the tap thread's stack for the whole run.
struct TapContext {
    report: Arc<dyn Fn(PersonInput) + Send + Sync>,
    tap: Option<CFRetained<CFMachPort>>,
}

fn run_tap(
    report: Arc<dyn Fn(PersonInput) + Send + Sync>,
    stop: &AtomicBool,
    started: &mpsc::Sender<Result<SendRunLoop>>,
) {
    let mut context = TapContext { report, tap: None };
    let context_ptr = &raw mut context;
    let mask: CGEventMask = WATCHED.iter().fold(0, |mask, kind| mask | (1 << kind.0));
    // SAFETY: `on_event` matches CGEventTapCallBack, and `context` outlives the tap: the tap is invalidated before
    // this function returns.
    let tap = unsafe {
        CGEvent::tap_create(
            CGEventTapLocation::SessionEventTap,
            CGEventTapPlacement::HeadInsertEventTap,
            CGEventTapOptions::ListenOnly,
            mask,
            Some(on_event),
            context_ptr.cast(),
        )
    };
    let Some(tap) = tap else {
        // Only fails without the Accessibility permission, which callers check first.
        started
            .send(Err(DeviceError::os(
                "CGEventTapCreate",
                "macOS refused the event tap",
            )))
            .ok();
        return;
    };
    let Some(source) = CFMachPort::new_run_loop_source(None, Some(&tap), 0) else {
        started
            .send(Err(DeviceError::os(
                "CFMachPortCreateRunLoopSource",
                "no run loop source",
            )))
            .ok();
        return;
    };
    let Some(run_loop) = CFRunLoop::current() else {
        started
            .send(Err(DeviceError::os("CFRunLoopGetCurrent", "no run loop")))
            .ok();
        return;
    };
    // SAFETY: kCFRunLoopDefaultMode is a constant CFString provided by CoreFoundation.
    let mode = unsafe { kCFRunLoopDefaultMode };
    run_loop.add_source(Some(&source), mode);
    CGEvent::tap_enable(&tap, true);
    // SAFETY: the callback, the only other user of `context`, runs on this thread and only inside `run_in_mode`.
    unsafe { (*context_ptr).tap = Some(tap.clone()) };
    if started.send(Ok(SendRunLoop(run_loop.clone()))).is_err() {
        return;
    }
    while !stop.load(Ordering::SeqCst) {
        CFRunLoop::run_in_mode(mode, RUN_SLICE.as_secs_f64(), false);
    }
    CGEvent::tap_enable(&tap, false);
    run_loop.remove_source(Some(&source), mode);
    CFMachPort::invalidate(&tap);
}

unsafe extern "C-unwind" fn on_event(
    _proxy: CGEventTapProxy,
    kind: CGEventType,
    event: NonNull<CGEvent>,
    user_info: *mut c_void,
) -> *mut CGEvent {
    // SAFETY: `user_info` is the `TapContext` that `run_tap` keeps alive while the tap exists, and `event` is valid
    // for the duration of this callback.
    let (context, event_ref) = unsafe { (&*user_info.cast::<TapContext>(), event.as_ref()) };
    if kind == CGEventType::TapDisabledByTimeout || kind == CGEventType::TapDisabledByUserInput {
        if let Some(tap) = &context.tap {
            CGEvent::tap_enable(tap, true);
        }
    } else {
        let user_data =
            CGEvent::integer_value_field(Some(event_ref), CGEventField::EventSourceUserData);
        let key = CGEvent::integer_value_field(Some(event_ref), CGEventField::KeyboardEventKeycode);
        if let Some(input) = person_input(kind, key, user_data) {
            (context.report)(input);
        }
    }
    event.as_ptr()
}

/// What an event means as the person's input; `None` for events `input` injected and for other kinds.
fn person_input(kind: CGEventType, key: i64, user_data: i64) -> Option<PersonInput> {
    if user_data == INJECTED_MARK {
        return None;
    }
    Some(match kind {
        CGEventType::KeyDown => PersonInput::KeyDown(if key == ESCAPE_KEY {
            KeyKind::Escape
        } else {
            KeyKind::Other
        }),
        CGEventType::MouseMoved
        | CGEventType::LeftMouseDragged
        | CGEventType::RightMouseDragged
        | CGEventType::OtherMouseDragged => PersonInput::MouseMoved,
        CGEventType::LeftMouseDown
        | CGEventType::RightMouseDown
        | CGEventType::OtherMouseDown
        | CGEventType::ScrollWheel => PersonInput::MouseUsed,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn injected_events_are_never_the_persons() {
        for kind in WATCHED {
            assert_eq!(
                person_input(kind, ESCAPE_KEY, INJECTED_MARK),
                None,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn the_persons_events_are_classified() {
        assert_eq!(
            person_input(CGEventType::KeyDown, ESCAPE_KEY, 0),
            Some(PersonInput::KeyDown(KeyKind::Escape))
        );
        assert_eq!(
            person_input(CGEventType::KeyDown, 0x00, 0),
            Some(PersonInput::KeyDown(KeyKind::Other))
        );
        assert_eq!(
            person_input(CGEventType::MouseMoved, 0, 0),
            Some(PersonInput::MouseMoved)
        );
        assert_eq!(
            person_input(CGEventType::LeftMouseDragged, 0, 7),
            Some(PersonInput::MouseMoved)
        );
        assert_eq!(
            person_input(CGEventType::RightMouseDown, 0, 0),
            Some(PersonInput::MouseUsed)
        );
        assert_eq!(
            person_input(CGEventType::ScrollWheel, 0, 0),
            Some(PersonInput::MouseUsed)
        );
        assert_eq!(person_input(CGEventType::KeyUp, 0, 0), None);
    }
}
