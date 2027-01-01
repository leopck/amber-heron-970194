//! Toast notifications. An app without a package needs an AppUserModelID that Windows knows: the app registers
//! one under HKEY_CURRENT_USER\Software\Classes\AppUserModelId with its display name and uses it for its process.
//!
//! Toasts are shown and withdrawn on a thread of their own: the calls cross into another process, and on the UI thread
//! COM then runs the window's message loop while gpui holds the app, which fails every frame until they return.

use std::{
    collections::VecDeque,
    sync::{Mutex, OnceLock, mpsc},
};

use windows::{
    Data::Xml::Dom::XmlDocument,
    Foundation::TypedEventHandler,
    UI::Notifications::{ToastActivatedEventArgs, ToastNotification, ToastNotificationManager},
    core::{HSTRING, IInspectable, Interface},
};
use windows_sys::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;

use super::{Alert, NotifyError, Target};
use crate::shell::registry;

const APP_ID: &str = "AgentHub.Desktop";
/// Every toast is in this group, so one can be withdrawn by its tag.
const GROUP: &str = "agenthub";
const APP_ID_KEY: &str = r"Software\Classes\AppUserModelId\AgentHub.Desktop";
const DISPLAY_NAME: &str = "AgentHub";
/// Windows reports a click only while its toast object lives; the newest ones are kept.
const KEPT_TOASTS: usize = 20;

struct Toasts {
    clicks: async_channel::Sender<Target>,
    kept: VecDeque<ToastNotification>,
}

static TOASTS: Mutex<Option<Toasts>> = Mutex::new(None);

fn error(context: &str, e: impl std::fmt::Display) -> NotifyError {
    NotifyError(format!("{context}: {e}"))
}

pub fn install(clicks: async_channel::Sender<Target>) -> Result<(), NotifyError> {
    registry::set(APP_ID_KEY, "DisplayName", DISPLAY_NAME).map_err(|e| error("registering the sender", e))?;
    let app_id: Vec<u16> = APP_ID.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `app_id` is NUL-terminated and outlives the call.
    let result = unsafe { SetCurrentProcessExplicitAppUserModelID(app_id.as_ptr()) };
    if result < 0 {
        return Err(NotifyError(format!("setting the app id failed with {result:#x}")));
    }
    *TOASTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(Toasts { clicks, kept: VecDeque::new() });
    Ok(())
}

/// What the toast thread does.
enum Job {
    Show(Alert),
    Withdraw(String),
}

/// The toast thread, started on first use; it lives as long as the app.
fn toast_thread() -> &'static Mutex<mpsc::Sender<Job>> {
    static THREAD: OnceLock<Mutex<mpsc::Sender<Job>>> = OnceLock::new();
    THREAD.get_or_init(|| {
        let (sender, receiver) = mpsc::channel::<Job>();
        std::thread::Builder::new()
            .name("agenthub-toasts".into())
            .spawn(move || {
                // SAFETY: initialises the Windows Runtime for this thread once, before any toast call.
                if let Err(e) = unsafe { windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED) } {
                    log::error!("toasts: initialising the Windows Runtime: {e}");
                }
                for job in receiver {
                    let result = match job {
                        Job::Show(alert) => show_now(&alert),
                        Job::Withdraw(id) => withdraw_now(&id),
                    };
                    if let Err(e) = result {
                        log::error!("{e}");
                    }
                }
            })
            .expect("a thread can be started");
        Mutex::new(sender)
    })
}

fn send(job: Job) -> Result<(), NotifyError> {
    toast_thread().lock().unwrap_or_else(|e| e.into_inner()).send(job).map_err(|_| NotifyError("the toast thread has ended".into()))
}

pub fn show(alert: &Alert) -> Result<(), NotifyError> {
    send(Job::Show(alert.clone()))
}

pub fn withdraw(id: &str) -> Result<(), NotifyError> {
    send(Job::Withdraw(id.to_owned()))
}

fn show_now(alert: &Alert) -> Result<(), NotifyError> {
    let document = XmlDocument::new().map_err(|e| error("creating the toast", e))?;
    document.LoadXml(&HSTRING::from(toast_xml(alert))).map_err(|e| error("writing the toast", e))?;
    let toast = ToastNotification::CreateToastNotification(&document).map_err(|e| error("creating the toast", e))?;
    toast.SetTag(&HSTRING::from(tag(&alert.id))).map_err(|e| error("naming the toast", e))?;
    toast.SetGroup(&HSTRING::from(GROUP)).map_err(|e| error("naming the toast", e))?;
    toast
        .Activated(&TypedEventHandler::<ToastNotification, IInspectable>::new(|_, args| {
            let arguments = args.as_ref().and_then(|a| a.cast::<ToastActivatedEventArgs>().ok()).and_then(|a| a.Arguments().ok());
            if let Some(target) = arguments.and_then(|a| Target::decode(&a.to_string_lossy())) {
                send_click(target);
            }
            Ok(())
        }))
        .map_err(|e| error("listening for clicks", e))?;
    ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_ID))
        .and_then(|notifier| notifier.Show(&toast))
        .map_err(|e| error("showing the toast", e))?;
    keep(toast);
    Ok(())
}

fn withdraw_now(id: &str) -> Result<(), NotifyError> {
    ToastNotificationManager::History()
        .and_then(|history| history.RemoveGroupedTagWithId(&HSTRING::from(tag(id)), &HSTRING::from(GROUP), &HSTRING::from(APP_ID)))
        .map_err(|e| error("withdrawing the toast", e))
}

fn send_click(target: Target) {
    if let Some(toasts) = TOASTS.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        let _ = toasts.clicks.try_send(target);
    }
}

fn keep(toast: ToastNotification) {
    if let Some(toasts) = TOASTS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        if toasts.kept.len() == KEPT_TOASTS {
            toasts.kept.pop_front();
        }
        toasts.kept.push_back(toast);
    }
}

#[cfg(debug_assertions)]
pub fn delivered(_wait: std::time::Duration) -> Result<Vec<(String, Option<Target>)>, NotifyError> {
    let history = ToastNotificationManager::History()
        .and_then(|history| history.GetHistoryWithId(&HSTRING::from(APP_ID)))
        .map_err(|e| error("reading the Action Center", e))?;
    let count = history.Size().map_err(|e| error("reading the Action Center", e))?;
    let mut found = Vec::new();
    for index in 0..count {
        let toast = history.GetAt(index).map_err(|e| error("reading a toast", e))?;
        let tag = toast.Tag().map(|t| t.to_string_lossy()).unwrap_or_default();
        let launch = toast
            .Content()
            .and_then(|content| content.DocumentElement())
            .and_then(|element| element.GetAttribute(&HSTRING::from("launch")))
            .map(|launch| launch.to_string_lossy())
            .unwrap_or_default();
        found.push((tag, Target::decode(&launch)));
    }
    Ok(found)
}

/// Windows limits a toast's tag to 64 characters.
fn tag(id: &str) -> String {
    id.chars().take(64).collect()
}

fn toast_xml(alert: &Alert) -> String {
    format!(
        "<toast launch=\"{}\"><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        escape(&alert.target.encode()),
        escape(&alert.title),
        escape(&alert.body)
    )
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_text_and_launch_argument_are_escaped() {
        let alert = Alert {
            id: "n1".into(),
            title: "Q & A <now>".into(),
            body: "say \"hi\"".into(),
            thread: None,
            target: Target::House { notification: "n1".into() },
        };
        let xml = toast_xml(&alert);
        assert!(xml.contains("<text>Q &amp; A &lt;now&gt;</text>"));
        assert!(xml.contains("<text>say &quot;hi&quot;</text>"));
        assert!(xml.contains("launch=\"{&quot;open&quot;:&quot;house&quot;,&quot;notification&quot;:&quot;n1&quot;}\""));
    }
}
