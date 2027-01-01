//! One AgentHub per person and data folder. A second start (Start menu, the start-at-sign-in entry, `open -n`) brings
//! the running app's window to the front and ends itself, so there is never a second menu-bar or tray icon.
//!
//! Windows: a mutex in the person's own session namespace (`Local\`), named after the data folder, and an event the
//! second start sets; it first allows the running app to take the foreground (`AllowSetForegroundWindow`), which only
//! the process the person just started may give. The Mac: LaunchServices keeps bundles to one instance unless asked for
//! a new one (`open -n`); such a second instance finds the first by its bundle identifier and asks it, with a
//! distributed notification, to show its window.

use std::path::Path;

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
    use std::{cell::RefCell, path::Path, ptr::NonNull};

    use block2::RcBlock;
    use gpui::{App, AsyncApp};
    use objc2::{rc::Retained, runtime::ProtocolObject};
    use objc2_app_kit::NSRunningApplication;
    use objc2_foundation::{NSBundle, NSDistributedNotificationCenter, NSNotification, NSObjectProtocol, NSString};

    use super::{Instance, InstanceError, show_window};

    thread_local! {
        /// The notification center keeps the observer only while this token lives.
        static OBSERVER: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>> = const { RefCell::new(None) };
    }

    /// The distributed notification a second start posts: "show your window", nothing else in it.
    fn show_request(bundle_id: &NSString) -> Retained<NSString> {
        NSString::from_str(&format!("{bundle_id}.show-window"))
    }

    /// The running AgentHub; `None` for a run with its own data folder, which no second start addresses.
    pub struct First {
        bundle_id: Option<Retained<NSString>>,
    }

    pub struct Second {
        bundle_id: Retained<NSString>,
    }

    pub fn claim(data_dir: Option<&Path>) -> Result<Instance, InstanceError> {
        // A run with its own data folder (development, tests) is never the installed app's second start.
        let Some(bundle_id) = NSBundle::mainBundle().bundleIdentifier().filter(|_| data_dir.is_none()) else {
            return Ok(Instance::First(First { bundle_id: None }));
        };
        let own = NSRunningApplication::currentApplication().processIdentifier();
        let other = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle_id).iter().any(|app| app.processIdentifier() != own);
        Ok(if other { Instance::Second(Second { bundle_id }) } else { Instance::First(First { bundle_id: Some(bundle_id) }) })
    }

    impl Second {
        /// Asks the running AgentHub to show its window; it comes to the front itself.
        pub fn hand_over(self) -> Result<(), InstanceError> {
            // SAFETY: posting a notification without object or user info.
            unsafe {
                NSDistributedNotificationCenter::defaultCenter().postNotificationName_object_userInfo_deliverImmediately(
                    &show_request(&self.bundle_id),
                    None,
                    None,
                    true,
                );
            }
            Ok(())
        }
    }

    impl First {
        /// Shows the window whenever a second start asks for it.
        pub fn watch(self, cx: &mut App) {
            let Some(bundle_id) = self.bundle_id else { return };
            let (sender, receiver) = async_channel::unbounded::<()>();
            let block = RcBlock::new(move |_: NonNull<NSNotification>| {
                let _ = sender.try_send(());
            });
            // SAFETY: no queue: the block runs where the notification arrives and only sends into a channel.
            let token = unsafe {
                NSDistributedNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                    Some(&show_request(&bundle_id)),
                    None,
                    None,
                    &block,
                )
            };
            OBSERVER.with(|observer| *observer.borrow_mut() = Some(token));
            cx.spawn(async move |cx: &mut AsyncApp| {
                while receiver.recv().await.is_ok() {
                    cx.update(show_window);
                }
            })
            .detach();
        }
    }
}
