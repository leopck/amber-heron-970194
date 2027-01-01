//! System notifications (Notification Center on the Mac, toasts on Windows) and the badge with the unread count.
//! A click on a notification comes back as its [`Target`] on the UI thread.

#[cfg(target_os = "macos")]
mod mac;
#[cfg(target_os = "macos")]
use mac as platform;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as platform;

use gpui::{App, AsyncApp};
use serde::{Deserialize, Serialize};

/// What a click on a notification opens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "open", rename_all = "lowercase")]
pub enum Target {
    /// `notification` is the server's notification to mark read, if the alert came from one.
    Conversation { conversation: String, notification: Option<String> },
    House { notification: String },
}

impl Target {
    /// How the target travels inside a notification (`userInfo` on the Mac, the toast's launch argument on Windows).
    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("targets always serialize")
    }

    pub fn decode(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    /// Alerts with the same id replace each other.
    pub id: String,
    pub title: String,
    pub body: String,
    /// Groups alerts of one conversation.
    pub thread: Option<String>,
    pub target: Target,
}

#[derive(Debug, thiserror::Error)]
#[error("system notifications: {0}")]
pub struct NotifyError(pub String);

/// Prepares notifications and hands clicks to `on_click` on the UI thread. Asks for nothing yet: the Mac asks the
/// person for permission when the first notification is shown.
pub fn install(on_click: fn(Target, &mut App), cx: &mut App) -> Result<(), NotifyError> {
    let (sender, receiver) = async_channel::unbounded::<Target>();
    platform::install(sender)?;
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Ok(target) = receiver.recv().await {
            cx.update(|cx| on_click(target, cx));
        }
    })
    .detach();
    Ok(())
}

pub fn show(alert: &Alert) {
    #[cfg(debug_assertions)]
    SHOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(alert.id.clone());
    if let Err(e) = platform::show(alert) {
        log::error!("{e}");
    }
}

/// The ids of every alert handed to the system in this run, in order (for the live test).
#[cfg(debug_assertions)]
static SHOWN: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The alerts the system holds now (Notification Center, the Action Center), by id with what a click opens, waiting
/// up to `wait` for the system's answer (for the live test).
#[cfg(debug_assertions)]
pub fn delivered(wait: std::time::Duration) -> Result<Vec<(String, Option<Target>)>, NotifyError> {
    platform::delivered(wait)
}

/// Asks for permission to show alerts and waits up to `wait` for the person's (or the runner's) answer (live test).
#[cfg(all(debug_assertions, target_os = "macos"))]
pub fn ask_permission(wait: std::time::Duration) -> Result<bool, NotifyError> {
    platform::ask_permission(wait)
}

#[cfg(debug_assertions)]
pub fn shown_ids() -> Vec<String> {
    SHOWN.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

/// Removes the alert with this id from Notification Center or the Action Center, if it is still there.
pub fn withdraw(id: &str) {
    if let Err(e) = platform::withdraw(id) {
        log::error!("{e}");
    }
}

/// The unread count on the Dock icon; 0 removes it. On Windows the notification-area icon shows it instead.
#[cfg(target_os = "macos")]
pub fn set_badge(unread: u32) {
    platform::set_badge(unread);
}

/// The first line of `text`, at most `limit` characters, for a notification's body.
pub fn excerpt(text: &str, limit: usize) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    match line.char_indices().nth(limit) {
        Some((cut, _)) => format!("{}…", line[..cut].trim_end()),
        None => line.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_survive_the_trip_through_a_notification() {
        for target in [
            Target::Conversation { conversation: "c1".into(), notification: Some("n1".into()) },
            Target::Conversation { conversation: "c2".into(), notification: None },
            Target::House { notification: "n2".into() },
        ] {
            assert_eq!(Target::decode(&target.encode()), Some(target));
        }
        assert_eq!(Target::decode("not ours"), None);
    }

    #[test]
    fn excerpts_take_the_first_non_empty_line_and_shorten_it() {
        assert_eq!(excerpt("\n  Fix the build  \nsecond line", 80), "Fix the build");
        assert_eq!(excerpt("abcdefghij", 4), "abcd…");
        assert_eq!(excerpt("äöüß", 4), "äöüß");
        assert_eq!(excerpt("", 4), "");
    }
}
