//! The person's own mouse and keyboard input, seen through low-level hooks (`WH_MOUSE_LL`, `WH_KEYBOARD_LL`) on a thread
//! of their own. Windows calls a low-level hook on the thread that installed it, from that thread's message loop, and
//! silently removes a hook that answers too slowly, so the hook procedures only classify the event and report it.

use std::cell::RefCell;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT,
    LLKHF_INJECTED, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WINDOWS_HOOK_ID, WM_QUIT,
};
use windows::core::PCWSTR;

use super::takeover::{Origin, key_report, mouse_report};
use crate::platform::{PersonInput, PersonWatch};

type Report = Arc<dyn Fn(PersonInput) + Send + Sync>;

thread_local! {
    /// Where the hook procedures of this thread report to; set once by `hook_thread` before the hooks go in.
    static REPORT: RefCell<Option<Report>> = const { RefCell::new(None) };
}

#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("Windows refused to watch the mouse and keyboard: {0}")]
    Install(#[from] windows::core::Error),
    #[error("the input watch thread could not start: {0}")]
    Thread(#[from] std::io::Error),
    #[error("the input watch thread ended while starting")]
    Ended,
}

/// Reports the person's input until dropped.
pub struct HookWatch {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    /// Disconnects when the hook thread ends.
    ended: mpsc::Receiver<()>,
}

impl PersonWatch for HookWatch {}

/// The longest stopping the watch waits for its thread. The thread can only be slow inside a `report` that blocks;
/// then it is left to end on its own, so stopping never hangs.
const STOP_DEADLINE: Duration = Duration::from_secs(1);

impl HookWatch {
    pub fn start(report: Report) -> Result<Self, HookError> {
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (ended_tx, ended) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("agenthub-person-watch".into())
            .spawn(move || {
                let _ended = ended_tx;
                hook_thread(report, started_tx);
            })?;
        match started_rx.recv() {
            Ok(Ok(thread_id)) => Ok(Self {
                thread_id,
                thread: Some(thread),
                ended,
            }),
            Ok(Err(error)) => Err(error.into()),
            Err(mpsc::RecvError) => Err(HookError::Ended),
        }
    }
}

impl Drop for HookWatch {
    fn drop(&mut self) {
        // SAFETY: posting to a thread id this watch owns. It fails only if the thread already ended.
        let _ = unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        let ended = matches!(
            self.ended.recv_timeout(STOP_DEADLINE),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        if let Some(thread) = self.thread.take().filter(|_| ended) {
            // A panic there has been reported by the panic hook already.
            let _ = thread.join();
        }
    }
}

/// Removes a hook when the hook thread ends, however it ends.
struct InstalledHook(HHOOK);

impl Drop for InstalledHook {
    fn drop(&mut self) {
        // SAFETY: the hook was installed by this thread and is removed once. A failure leaves nothing to do.
        let _ = unsafe { UnhookWindowsHookEx(self.0) };
    }
}

fn install(
    kind: WINDOWS_HOOK_ID,
    procedure: unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT,
) -> windows::core::Result<InstalledHook> {
    // SAFETY: low-level hooks run in this process; the module handle of the executable is what Windows asks for.
    unsafe {
        let module = GetModuleHandleW(PCWSTR::null())?;
        SetWindowsHookExW(kind, Some(procedure), Some(module.into()), 0).map(InstalledHook)
    }
}

fn hook_thread(report: Report, started: mpsc::SyncSender<windows::core::Result<u32>>) {
    REPORT.with_borrow_mut(|slot| *slot = Some(report));
    let hooks = install(WH_MOUSE_LL, mouse_hook)
        .and_then(|mouse| Ok((mouse, install(WH_KEYBOARD_LL, keyboard_hook)?)));
    let _hooks = match hooks {
        Ok(hooks) => hooks,
        Err(error) => {
            let _ = started.send(Err(error));
            return;
        }
    };
    // SAFETY: plain query.
    let _ = started.send(Ok(unsafe { GetCurrentThreadId() }));
    let mut message = MSG::default();
    // SAFETY: a standard message loop on this thread; GetMessageW returns 0 on WM_QUIT and -1 on failure.
    unsafe {
        while GetMessageW(&mut message, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

fn report(input: Option<PersonInput>) {
    if let Some(input) = input {
        REPORT.with_borrow(|report| {
            if let Some(report) = report {
                report(input);
            }
        });
    }
}

unsafe extern "system" fn mouse_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, Windows passes a valid MSLLHOOKSTRUCT in lparam.
        let event = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let origin = Origin {
            injected: event.flags & LLMHF_INJECTED != 0,
            extra_info: event.dwExtraInfo,
        };
        report(mouse_report(wparam.0 as u32, origin));
    }
    // SAFETY: passing the event on unchanged, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn keyboard_hook(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: for HC_ACTION, Windows passes a valid KBDLLHOOKSTRUCT in lparam.
        let event = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let origin = Origin {
            injected: event.flags.contains(LLKHF_INJECTED),
            extra_info: event.dwExtraInfo,
        };
        report(key_report(wparam.0 as u32, event.vkCode, origin));
    }
    // SAFETY: passing the event on unchanged, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
