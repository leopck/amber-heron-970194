//! Whether the person signed in to AgentHub is the one at this computer's screen. With fast user switching another
//! user may have the screen, or it may be locked: then nobody may watch it, control it or have an agent use it.

/// Who has this computer's screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Console {
    /// The user AgentHub runs as, unlocked.
    Ours,
    /// Another user's session is on the screen.
    OtherUser,
    /// Our session is on the screen, locked.
    Locked,
}

impl Console {
    /// Why this computer cannot be shown or used now; `None` when it can.
    pub fn refusal(self) -> Option<&'static str> {
        match self {
            Self::Ours => None,
            Self::OtherUser => Some("Another person is using this computer"),
            Self::Locked => Some("This computer is locked"),
        }
    }
}

pub use imp::current;

#[cfg(target_os = "macos")]
mod imp {
    use std::ffi::c_void;

    use objc2::msg_send;
    use objc2::runtime::{AnyObject, Bool};
    use objc2_foundation::NSString;

    use super::Console;

    /// `kCGSessionOnConsoleKey`, and the key the login window sets while the screen is locked.
    const ON_CONSOLE: &str = "kCGSSessionOnConsoleKey";
    const SCREEN_LOCKED: &str = "CGSSessionScreenIsLocked";

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSessionCopyCurrentDictionary() -> *const c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(object: *const c_void);
    }

    /// A boolean of the session dictionary (toll-free an NSDictionary); `None` when it is missing.
    fn flag(session: *const c_void, key: &str) -> Option<bool> {
        let key = NSString::from_str(key);
        // SAFETY: `session` is a live dictionary; its values for these keys are CFBooleans (NSNumbers).
        unsafe {
            let value: *mut AnyObject = msg_send![session.cast::<AnyObject>(), objectForKey: &*key];
            if value.is_null() {
                return None;
            }
            let on: Bool = msg_send![value, boolValue];
            Some(on.as_bool())
        }
    }

    pub fn current() -> Console {
        // SAFETY: a copy the caller owns, released below; null without a window server session.
        let session = unsafe { CGSessionCopyCurrentDictionary() };
        if session.is_null() {
            return Console::OtherUser;
        }
        let console = match (flag(session, ON_CONSOLE), flag(session, SCREEN_LOCKED)) {
            (Some(false) | None, _) => Console::OtherUser,
            (Some(true), Some(true)) => Console::Locked,
            (Some(true), _) => Console::Ours,
        };
        // SAFETY: releasing the copy made above, once.
        unsafe { CFRelease(session) };
        console
    }
}

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::System::RemoteDesktop::{
        ProcessIdToSessionId, WTS_CURRENT_SERVER_HANDLE, WTS_SESSIONSTATE_LOCK, WTSFreeMemory, WTSGetActiveConsoleSessionId, WTSINFOEXW,
        WTSQuerySessionInformationW, WTSSessionInfoEx,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;

    use super::Console;

    fn own_session() -> Option<u32> {
        let mut session = 0u32;
        // SAFETY: a plain query into a valid out pointer.
        (unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) } != 0).then_some(session)
    }

    /// Whether `session` is locked (Windows 10 and later report the flag the right way round).
    fn locked(session: u32) -> Option<bool> {
        let mut buffer = std::ptr::null_mut();
        let mut bytes = 0u32;
        // SAFETY: the system allocates the buffer, which is freed below.
        if unsafe { WTSQuerySessionInformationW(WTS_CURRENT_SERVER_HANDLE, session, WTSSessionInfoEx, &mut buffer, &mut bytes) } == 0 {
            return None;
        }
        // SAFETY: for WTSSessionInfoEx the buffer holds a WTSINFOEXW of level 1.
        let flags = unsafe {
            let info = &*buffer.cast::<WTSINFOEXW>();
            (info.Level == 1).then_some(info.Data.WTSInfoExLevel1.SessionFlags)
        };
        // SAFETY: freeing the buffer the call above allocated, once.
        unsafe { WTSFreeMemory(buffer.cast()) };
        flags.map(|flags| flags as u32 == WTS_SESSIONSTATE_LOCK)
    }

    pub fn current() -> Console {
        let Some(session) = own_session() else { return Console::OtherUser };
        // SAFETY: a plain query.
        if unsafe { WTSGetActiveConsoleSessionId() } != session {
            return Console::OtherUser;
        }
        match locked(session) {
            Some(false) => Console::Ours,
            // A state the system cannot tell counts as locked: nothing is shown on a guess.
            Some(true) | None => Console::Locked,
        }
    }
}
