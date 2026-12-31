//! Whether input may go to a window, checked before every injection.
//!
//! AgentHub never puts input into its own windows: otherwise an agent or a viewer could answer AgentHub's own questions
//! (Allow, Stop) or change its switches. Windows itself refuses the rest: User Interface Privilege Isolation drops input
//! sent to a process with a higher integrity level (an app "run as administrator", Task Manager, an installer) without
//! telling the sender, and nothing reaches the secure desktop (sign-in, lock screen, administrator prompts). All of
//! these are reported as refusals; working around them is not this module's business.

use std::sync::LazyLock;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT};
use windows::Win32::Security::{
    GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel,
};
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, OpenInputDesktop,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GA_ROOT, GA_ROOTOWNER, GUITHREADINFO, GetAncestor, GetForegroundWindow, GetGUIThreadInfo,
    GetWindowThreadProcessId, WindowFromPoint,
};

use super::integrity::{IntegrityLevel, accepts_input_from};
use super::process;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InputRefusal {
    #[error("AgentHub does not put input into its own windows")]
    OwnWindow,
    #[error(
        "{app} runs as administrator, and Windows does not let AgentHub control it unless AgentHub runs as administrator too"
    )]
    Elevated { app: String },
    #[error(
        "Windows shows a secure screen (sign-in, lock screen or an administrator prompt), which no app can control"
    )]
    SecureDesktop,
}

/// RAII for a kernel handle opened here.
struct OwnedHandle(HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        // SAFETY: the handle was opened by this module and is closed once. A failure leaves nothing to do.
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

fn token_integrity(process: HANDLE) -> Option<IntegrityLevel> {
    // SAFETY: the token handle is closed by `OwnedHandle`; the buffer is aligned for TOKEN_MANDATORY_LABEL and as large
    // as Windows asked for, and the SID it points to lives inside it.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()?;
        let token = OwnedHandle(token);
        let mut needed = 0u32;
        // The first call only reports the size and fails by design.
        let _ = GetTokenInformation(token.0, TokenIntegrityLevel, None, 0, &mut needed);
        let mut buffer = vec![0u64; (needed as usize).div_ceil(size_of::<u64>())];
        GetTokenInformation(
            token.0,
            TokenIntegrityLevel,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
        .ok()?;
        let label = &*buffer.as_ptr().cast::<TOKEN_MANDATORY_LABEL>();
        let count = *GetSidSubAuthorityCount(label.Label.Sid);
        Some(IntegrityLevel(*GetSidSubAuthority(
            label.Label.Sid,
            u32::from(count.checked_sub(1)?),
        )))
    }
}

/// This process's own level, read once: it cannot change while the process runs.
static OWN_INTEGRITY: LazyLock<IntegrityLevel> =
    // SAFETY: the pseudo handle of the current process needs no closing.
    LazyLock::new(|| {
        token_integrity(unsafe { GetCurrentProcess() }).unwrap_or(IntegrityLevel::MEDIUM)
    });

pub fn own_integrity() -> IntegrityLevel {
    *OWN_INTEGRITY
}

fn process_integrity(pid: u32) -> Option<IntegrityLevel> {
    // SAFETY: the handle is closed by `OwnedHandle`. Limited query access is granted even on elevated processes.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
        .ok()
        .map(OwnedHandle)?;
    token_integrity(process.0)
}

fn window_process(window: HWND) -> Option<u32> {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out-parameter; a stale window handle makes the call return 0.
    let thread = unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    (thread != 0 && pid != 0).then_some(pid)
}

/// Whether the input desktop is the one this process runs on. Opening it fails while Windows shows its secure desktop.
pub fn input_desktop_is_ours() -> bool {
    // SAFETY: the desktop handle is closed right away; only its existence matters.
    unsafe {
        match OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) {
            Ok(desktop) => {
                let _ = CloseDesktop(desktop);
                true
            }
            Err(_) => false,
        }
    }
}

/// The window itself, its top-level window and the window that owns that one. A web view's content (WebView2) is a
/// child window of `msedgewebview2.exe` inside AgentHub's own top-level window, and its pop-ups are owned by it, so
/// AgentHub's windows are recognised by any of the three.
fn window_family(window: HWND) -> [HWND; 3] {
    // SAFETY: plain queries; a stale handle gives an invalid one back.
    unsafe {
        [
            window,
            GetAncestor(window, GA_ROOT),
            GetAncestor(window, GA_ROOTOWNER),
        ]
    }
}

fn check_window(window: HWND) -> Result<(), InputRefusal> {
    if window.is_invalid() {
        return Ok(());
    }
    // SAFETY: plain query.
    let own = unsafe { GetCurrentProcessId() };
    if window_family(window)
        .into_iter()
        .filter(|w| !w.is_invalid())
        .any(|w| window_process(w) == Some(own))
    {
        return Err(InputRefusal::OwnWindow);
    }
    let Some(pid) = window_process(window) else {
        return Ok(());
    };
    if accepts_input_from(process_integrity(pid), own_integrity()) {
        return Ok(());
    }
    let app = process::display_name(pid).unwrap_or_else(|| "The window".to_owned());
    Err(InputRefusal::Elevated { app })
}

/// The window with the keyboard focus, which may be a child of another process inside the window in front (a web view).
fn focus_window(foreground: HWND) -> Option<HWND> {
    let mut thread = GUITHREADINFO {
        cbSize: size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries; `thread` is a properly sized out-parameter.
    unsafe {
        let thread_id = GetWindowThreadProcessId(foreground, None);
        GetGUIThreadInfo(thread_id, &mut thread).ok()?;
    }
    (!thread.hwndFocus.is_invalid()).then_some(thread.hwndFocus)
}

/// Whether keys and text may go to the window in front and the window inside it that has the keyboard focus.
pub fn check_keyboard_target() -> Result<(), InputRefusal> {
    if !input_desktop_is_ours() {
        return Err(InputRefusal::SecureDesktop);
    }
    // SAFETY: plain query.
    let foreground = unsafe { GetForegroundWindow() };
    check_window(foreground)?;
    match focus_window(foreground) {
        Some(focused) => check_window(focused),
        None => Ok(()),
    }
}

/// Whether clicks and wheel turns at `point` (virtual-desktop pixels) may go to the window there. The caller must hold
/// a `PhysicalPixels` scope.
pub fn check_pointer_target(point: POINT) -> Result<(), InputRefusal> {
    if !input_desktop_is_ours() {
        return Err(InputRefusal::SecureDesktop);
    }
    // SAFETY: plain query.
    check_window(unsafe { WindowFromPoint(point) })
}
