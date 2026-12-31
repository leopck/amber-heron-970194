//! Opening an app by its name in the Start menu, or a web address in the default browser.
//!
//! Apps are looked up in the shell's Apps folder (`shell:AppsFolder`), which lists exactly what the Start menu lists:
//! desktop programs and Store apps alike, by the names a person sees. Nothing else can be started this way: no paths,
//! no command lines, no other kinds of address.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use url::Url;
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{
    BHID_EnumItems, FOLDERID_AppsFolder, IEnumShellItems, IShellItem, KF_FLAG_DEFAULT,
    SHGetKnownFolderItem, SIGDN, SIGDN_NORMALDISPLAY, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
use windows::core::{HSTRING, PCWSTR, w};

use super::app_names::best_app;

/// `SIGDN_PARENTRELATIVEPARSING`: for an entry of the Apps folder, the app's id (its AppUserModelID or a known-folder
/// path) that `shell:AppsFolder\<id>` starts.
const SIGDN_PARENT_RELATIVE_PARSING: SIGDN = SIGDN(0x8001_8001_u32 as i32);
/// `ShellExecuteW` returns a value above 32 on success; smaller values are error codes.
const SHELL_EXECUTE_OK: isize = 32;
/// The longest an `open` waits for the shell, which can hang on a broken shell extension.
const SHELL_DEADLINE: Duration = Duration::from_secs(15);
/// At most this many threads wait on the shell at once; a shell that hangs for good must not collect threads.
const MAX_SHELL_THREADS: usize = 2;
/// Shell threads that have not ended yet, abandoned ones included.
static SHELL_THREADS: AtomicUsize = AtomicUsize::new(0);

/// Counts a shell thread from its start until it ends, however it ends.
struct ShellThread;

impl ShellThread {
    fn claim() -> Option<Self> {
        let claimed = SHELL_THREADS.try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < MAX_SHELL_THREADS).then_some(n + 1)
        });
        claimed.ok().map(|_| ShellThread)
    }
}

impl Drop for ShellThread {
    fn drop(&mut self) {
        SHELL_THREADS.fetch_sub(1, Ordering::AcqRel);
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OpenError {
    #[error("no app called {0:?} is in the Start menu")]
    NotFound(String),
    #[error("Windows could not list the Start menu's apps: {0}")]
    List(#[from] windows::core::Error),
    #[error("Windows could not start {target:?} (error {code})")]
    Start { target: String, code: isize },
    #[error("the thread that starts apps could not run: {0}")]
    Thread(#[from] std::io::Error),
    #[error("the Windows shell did not answer within {0:?}")]
    TimedOut(Duration),
    #[error("the thread that starts apps ended without an answer")]
    Ended,
    #[error("the Windows shell is still stuck on earlier requests")]
    ShellStuck,
}

pub(super) struct App {
    pub(super) name: String,
    id: String,
}

pub fn open_url(url: &Url) -> Result<(), OpenError> {
    on_shell_thread({
        let url = url.as_str().to_owned();
        move || shell_open(&url)
    })
}

pub fn open_app(wanted: &str) -> Result<(), OpenError> {
    let wanted = wanted.to_owned();
    on_shell_thread(move || {
        let apps = installed_apps()?;
        let index = best_app(&wanted, apps.iter().map(|app| app.name.as_str()))
            .ok_or_else(|| OpenError::NotFound(wanted.clone()))?;
        shell_open(&format!("shell:AppsFolder\\{}", apps[index].id))
    })
}

/// Runs `work` on a fresh single-threaded COM apartment, which the shell needs: its extensions may assume one. Waits
/// at most [`SHELL_DEADLINE`]; a shell that hangs keeps only that thread.
pub(super) fn on_shell_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, OpenError> + Send + 'static,
) -> Result<T, OpenError> {
    let claim = ShellThread::claim().ok_or(OpenError::ShellStuck)?;
    let (answer, answered) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("agenthub-open".into())
        .spawn(move || {
            let _claim = claim;
            // SAFETY: this thread initialises COM once and uninitialises it after `work`, which drops every COM object.
            let result = unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()
            }
            .map_err(OpenError::from)
            .and_then(|()| {
                let result = work();
                // SAFETY: balances the successful CoInitializeEx above.
                unsafe { CoUninitialize() };
                result
            });
            // The caller may have given up waiting.
            let _ = answer.send(result);
        })?;
    match answered.recv_timeout(SHELL_DEADLINE) {
        Ok(result) => result,
        Err(mpsc::RecvTimeoutError::Timeout) => Err(OpenError::TimedOut(SHELL_DEADLINE)),
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(OpenError::Ended),
    }
}

fn shell_open(target: &str) -> Result<(), OpenError> {
    let file = HSTRING::from(target);
    // SAFETY: all strings are valid and NUL-terminated for the duration of the call.
    let instance = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &file,
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = instance.0 as isize;
    if code > SHELL_EXECUTE_OK {
        Ok(())
    } else {
        Err(OpenError::Start {
            target: target.to_owned(),
            code,
        })
    }
}

fn display_name(item: &IShellItem, kind: SIGDN) -> windows::core::Result<String> {
    // SAFETY: the returned string is owned by the caller and freed once after copying.
    unsafe {
        let name = item.GetDisplayName(kind)?;
        let text = name.to_string();
        CoTaskMemFree(Some(name.0 as *const _));
        text.map_err(|_| {
            windows::core::Error::from_hresult(windows::Win32::Foundation::E_UNEXPECTED)
        })
    }
}

/// The Start menu's apps; call it on [`on_shell_thread`].
pub(super) fn installed_apps() -> Result<Vec<App>, OpenError> {
    let mut apps = Vec::new();
    // SAFETY: COM calls on valid objects of this apartment; `Next` fills at most the one slot it is given.
    unsafe {
        let folder: IShellItem = SHGetKnownFolderItem(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)?;
        let entries: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
        loop {
            let mut slot = [None];
            let mut fetched = 0u32;
            entries.Next(&mut slot, Some(&mut fetched))?;
            let Some(item) = slot[0].take().filter(|_| fetched == 1) else {
                break;
            };
            if let (Ok(name), Ok(id)) = (
                display_name(&item, SIGDN_NORMALDISPLAY),
                display_name(&item, SIGDN_PARENT_RELATIVE_PARSING),
            ) {
                apps.push(App { name, id });
            }
        }
    }
    Ok(apps)
}
