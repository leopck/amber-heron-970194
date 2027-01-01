//! One AgentHub per person and data folder. A second start (Start menu, the start-at-sign-in entry, `open -n`) brings
//! the running app's window to the front and ends itself, so there is never a second menu-bar or tray icon.
//!
//! Windows: a mutex in the person's own session namespace (`Local\`), named after the data folder, and an event the
//! second start sets; it first allows the running app to take the foreground (`AllowSetForegroundWindow`), which only
//! the process the person just started may give. The Mac: LaunchServices keeps bundles to one instance unless asked for
//! a new one; such a second instance finds the first by its bundle identifier and reopens it, which shows its window.

use std::path::Path;

#[cfg(windows)]
use gpui::App;

#[derive(Debug, thiserror::Error)]
#[error("keeping AgentHub to one instance: {0}")]
pub struct InstanceError(String);

/// What this process is, among AgentHubs of the same person and data folder.
pub enum Instance {
    /// The only one: keep this for the life of the app and [`First::watch`] it.
    First(First),
    /// Another one runs: [`Second::hand_over`] to it and end.
    Second(Second),
}

/// Decides before the app starts; `data_dir` is `--data-dir`, when given.
pub fn claim(data_dir: Option<&Path>) -> Result<Instance, InstanceError> {
    platform::claim(data_dir)
}

pub use platform::{First, Second};

/// The name of this person's AgentHub for `data_dir`: the default folder, or a hash of another one, so that a test
/// or development run with its own folder is never taken for the installed app.
#[cfg_attr(not(windows), expect(dead_code, reason = "the Mac tells instances apart by bundle identifier"))]
fn instance_name(data_dir: Option<&Path>) -> String {
    use std::hash::{DefaultHasher, Hash, Hasher};
    match data_dir {
        None => "AgentHub.Desktop".to_owned(),
        Some(dir) => {
            let mut hasher = DefaultHasher::new();
            dir.hash(&mut hasher);
            format!("AgentHub.Desktop.{:016x}", hasher.finish())
        }
    }
}

#[cfg(windows)]
fn show_window(cx: &mut App) {
    crate::app::open_main_window(cx);
}

#[cfg(windows)]
mod platform {
    use std::path::Path;

    use gpui::{App, AsyncApp};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0},
        System::Threading::{CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, INFINITE, OpenEventW, SetEvent, WaitForSingleObject},
        UI::WindowsAndMessaging::{ASFW_ANY, AllowSetForegroundWindow},
    };

    use super::{Instance, InstanceError, instance_name, show_window};

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_error(action: &str) -> InstanceError {
        // SAFETY: reads this thread's last-error value.
        InstanceError(format!("{action} failed with error {}", unsafe { GetLastError() }))
    }

    /// The running AgentHub; its mutex and event live as long as this.
    pub struct First {
        mutex: HANDLE,
        show: HANDLE,
    }

    pub struct Second {
        show_event: Vec<u16>,
    }

    // SAFETY: kernel object handles may be used and closed from any thread.
    unsafe impl Send for First {}

    pub fn claim(data_dir: Option<&Path>) -> Result<Instance, InstanceError> {
        let name = instance_name(data_dir);
        let (mutex_name, event_name) = (wide(&format!("Local\\{name}.Instance")), wide(&format!("Local\\{name}.Show")));
        // SAFETY: the name is NUL-terminated; a null security descriptor gives the default one.
        let mutex = unsafe { CreateMutexW(std::ptr::null(), 1, mutex_name.as_ptr()) };
        if mutex.is_null() {
            return Err(last_error("creating the instance mutex"));
        }
        // SAFETY: as above; read right after the call that set it.
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // SAFETY: closes the handle this call opened to the other instance's mutex.
            unsafe { CloseHandle(mutex) };
            return Ok(Instance::Second(Second { show_event: event_name }));
        }
        // An auto-reset event: one wake-up per second start.
        // SAFETY: the name is NUL-terminated.
        let show = unsafe { CreateEventW(std::ptr::null(), 0, 0, event_name.as_ptr()) };
        if show.is_null() {
            // SAFETY: closes the mutex created above.
            unsafe { CloseHandle(mutex) };
            return Err(last_error("creating the show event"));
        }
        Ok(Instance::First(First { mutex, show }))
    }

    impl Second {
        /// Lets the running AgentHub come to the front and asks it to show its window.
        pub fn hand_over(self) -> Result<(), InstanceError> {
            // SAFETY: plain calls; the event name is NUL-terminated and the handle is closed once.
            unsafe {
                AllowSetForegroundWindow(ASFW_ANY);
                let event = OpenEventW(EVENT_MODIFY_STATE, 0, self.show_event.as_ptr());
                if event.is_null() {
                    return Err(last_error("opening the running AgentHub's show event"));
                }
                let set = SetEvent(event);
                CloseHandle(event);
                if set == 0 {
                    return Err(last_error("asking the running AgentHub to show its window"));
                }
            }
            Ok(())
        }
    }

    impl First {
        /// Shows the window whenever another start asks for it.
        pub fn watch(self, cx: &mut App) {
            let (sender, receiver) = async_channel::unbounded::<()>();
            let show = self.show as usize;
            std::thread::Builder::new()
                .name("agenthub-instance".into())
                .spawn(move || {
                    // SAFETY: the event handle stays open for the life of the app (see `Drop`, which never runs
                    // before the process ends because the app keeps `First`).
                    while unsafe { WaitForSingleObject(show as HANDLE, INFINITE) } == WAIT_OBJECT_0 {
                        if sender.send_blocking(()).is_err() {
                            break;
                        }
                    }
                })
                .expect("a thread can be started");
            cx.spawn(async move |cx: &mut AsyncApp| {
                while receiver.recv().await.is_ok() {
                    cx.update(show_window);
                }
            })
            .detach();
            cx.set_global(Held(self));
        }
    }

    struct Held(#[expect(dead_code, reason = "owning it keeps the instance's handles open")] First);

    impl gpui::Global for Held {}

    impl Drop for First {
        fn drop(&mut self) {
            // SAFETY: both handles were created by `claim` and are closed once.
            unsafe {
                CloseHandle(self.show);
                CloseHandle(self.mutex);
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use std::{path::Path, sync::mpsc, time::Duration};

    use block2::RcBlock;
    use gpui::App;
    use objc2_app_kit::{NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
    use objc2_foundation::{NSBundle, NSError};

    use super::{Instance, InstanceError};

    /// How long the second start waits for the first to answer the reopen.
    const HAND_OVER_WAIT: Duration = Duration::from_secs(5);

    /// The running AgentHub. LaunchServices shows its window on a reopen (gpui's `on_reopen`), so nothing to watch.
    pub struct First;

    pub struct Second {
        first: objc2::rc::Retained<NSRunningApplication>,
    }

    pub fn claim(data_dir: Option<&Path>) -> Result<Instance, InstanceError> {
        // A run with its own data folder (development, tests) is never the installed app's second start.
        let Some(bundle_id) = NSBundle::mainBundle().bundleIdentifier().filter(|_| data_dir.is_none()) else {
            return Ok(Instance::First(First));
        };
        let own = NSRunningApplication::currentApplication().processIdentifier();
        let other = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_id)
            .iter()
            .find(|app| app.processIdentifier() != own);
        Ok(match other {
            Some(first) => Instance::Second(Second { first }),
            None => Instance::First(First),
        })
    }

    impl Second {
        /// Reopens the running AgentHub, which brings it to the front with its window.
        pub fn hand_over(self) -> Result<(), InstanceError> {
            let url = self.first.bundleURL().ok_or_else(|| InstanceError("the running AgentHub has no bundle".into()))?;
            let configuration = NSWorkspaceOpenConfiguration::configuration();
            configuration.setActivates(true);
            configuration.setCreatesNewApplicationInstance(false);
            let (sender, receiver) = mpsc::channel::<Option<String>>();
            let done = RcBlock::new(move |_: *mut NSRunningApplication, error: *mut NSError| {
                // SAFETY: a non-null error is a valid NSError for the duration of the callback.
                let message = (!error.is_null()).then(|| unsafe { &*error }.localizedDescription().to_string());
                let _ = sender.send(message);
            });
            NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(&url, &configuration, Some(&done));
            match receiver.recv_timeout(HAND_OVER_WAIT) {
                Ok(None) => Ok(()),
                Ok(Some(message)) => Err(InstanceError(message)),
                Err(_) => Err(InstanceError("the running AgentHub did not answer".into())),
            }
        }
    }

    impl First {
        pub fn watch(self, _: &mut App) {}
    }
}
