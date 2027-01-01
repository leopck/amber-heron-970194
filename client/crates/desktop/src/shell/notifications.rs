//! What becomes a system notification, and what a click on one opens. Alerts appear only while no AgentHub window
//! is in front: questions and House news from the server, and answers that finished. The server repeats its
//! notifications after every reconnect (once per id and status), so each one alerts at most once, only if it is
//! newer than the sign-in, and its alert is withdrawn once it is no longer unread (answered or read elsewhere).

use std::collections::HashSet;

use agenthub_core::api::{Notification, Status, Turn};
use gpui::{App, Global};

use super::{
    Session,
    notify::{self, Alert, Target},
};

/// Characters of a prompt shown in an "answer ready" alert.
const PROMPT_EXCERPT: usize = 120;
const QUESTION: &str = "question";
const HOUSE: &str = "house";

/// What opening a notification from the server shows; `None` for kinds this app does not know.
pub fn target_of(notification: &Notification) -> Option<Target> {
    match notification.kind.as_str() {
        QUESTION => Some(Target::Conversation {
            conversation: notification.conversation_id.clone()?,
            notification: Some(notification.id.clone()),
        }),
        HOUSE => Some(Target::House { notification: notification.id.clone() }),
        _ => None,
    }
}

/// The alert for a notification from the server, if it is one the app shows.
pub fn alert_for_notification(notification: &Notification) -> Option<Alert> {
    if !notification.status.is_unread() {
        return None;
    }
    let target = target_of(notification)?;
    Some(Alert {
        id: notification.id.clone(),
        title: notification.title.clone(),
        body: notify::excerpt(&notification.body, PROMPT_EXCERPT),
        thread: notification.conversation_id.clone(),
        target,
    })
}

/// The alert for a turn that just finished: answered, or failed. A turn the person stopped needs none.
pub fn alert_for_finished_turn(turn: &Turn, status: &Status) -> Option<Alert> {
    let title = match status {
        Status::Done => "Answer ready",
        Status::Error => "The answer failed",
        Status::Interrupted => "The answer was interrupted",
        Status::Queued | Status::Running | Status::Cancelled | Status::Other(_) => return None,
    };
    Some(Alert {
        id: turn.id.clone(),
        title: title.to_owned(),
        body: notify::excerpt(&turn.prompt, PROMPT_EXCERPT),
        thread: Some(turn.conversation_id.clone()),
        target: Target::Conversation { conversation: turn.conversation_id.clone(), notification: None },
    })
}

/// Whether the person is looking at AgentHub: one of its windows is in front.
pub(super) fn app_in_front(cx: &App) -> bool {
    cx.active_window().is_some() && platform_in_front()
}

/// gpui's active window on Windows is the thread's, which can stay set while another app is in front; the
/// foreground window must be one of this process's.
#[cfg(windows)]
fn platform_in_front() -> bool {
    use windows_sys::Win32::{
        System::Threading::GetCurrentProcessId,
        UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId},
    };
    let mut process = 0u32;
    // SAFETY: plain queries; `process` is written by the call.
    unsafe {
        let foreground = GetForegroundWindow();
        !foreground.is_null() && GetWindowThreadProcessId(foreground, &mut process) != 0 && process == GetCurrentProcessId()
    }
}

/// gpui's active window on the Mac is NSApp's main window, which may stay set while another app is in front; the app
/// itself must be the active one.
#[cfg(target_os = "macos")]
fn platform_in_front() -> bool {
    objc2::MainThreadMarker::new().is_some_and(|main_thread| objc2_app_kit::NSApplication::sharedApplication(main_thread).isActive())
}

/// The alerts of the current sign-in.
struct Alerts {
    /// Notifications created before this (server time, milliseconds) were there before the sign-in.
    since_ms: i64,
    alerted: HashSet<String>,
}

impl Global for Alerts {}

/// Starts counting alerts afresh for a new sign-in.
pub fn signed_in(cx: &mut App) {
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
    cx.set_global(Alerts { since_ms: now_ms, alerted: HashSet::new() });
}

/// Whether `notification` is news that has not alerted yet; remembers it as alerted.
fn first_news(notification: &Notification, cx: &mut App) -> bool {
    if !cx.has_global::<Alerts>() {
        return false;
    }
    let alerts = cx.global_mut::<Alerts>();
    notification.created_at >= alerts.since_ms && alerts.alerted.insert(notification.id.clone())
}

/// A notification arrived from the server: new, or a new status of one seen before.
pub fn arrived(notification: &Notification, cx: &mut App) {
    super::session::refresh_meta(cx);
    if !super::on_desktop(cx) {
        return;
    }
    let decision = decide(notification, cx);
    #[cfg(debug_assertions)]
    DECISIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((notification.id.clone(), format!("{decision:?}")));
    match decision {
        Decision::Withdraw => notify::withdraw(&notification.id),
        Decision::Show(alert) => notify::show(&alert),
        Decision::InFront | Decision::Seen | Decision::NotShown => {}
    }
}

/// What to do with a notification that arrived.
#[derive(Debug)]
enum Decision {
    /// No longer unread: its alert goes.
    Withdraw,
    InFront,
    /// Older than the sign-in, or alerted before.
    Seen,
    /// A kind or shape this app does not alert for.
    NotShown,
    Show(Alert),
}

fn decide(notification: &Notification, cx: &mut App) -> Decision {
    if !notification.status.is_unread() {
        return Decision::Withdraw;
    }
    if app_in_front(cx) {
        return Decision::InFront;
    }
    if !first_news(notification, cx) {
        return Decision::Seen;
    }
    alert_for_notification(notification).map_or(Decision::NotShown, Decision::Show)
}

/// Every decision of this run by notification id, in order (for the live test).
#[cfg(debug_assertions)]
static DECISIONS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

#[cfg(debug_assertions)]
pub fn decisions_for(id: &str) -> Vec<String> {
    DECISIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().filter(|(d, _)| d == id).map(|(_, what)| what.clone()).collect()
}

pub fn turn_finished(turn: &Turn, status: &Status, cx: &mut App) {
    if !super::on_desktop(cx) || app_in_front(cx) {
        return;
    }
    if let Some(alert) = alert_for_finished_turn(turn, status) {
        notify::show(&alert);
    }
}

/// Opens what a notification is about (from a click on an alert or in the notification list) and marks the
/// server's notification read.
pub fn open(target: Target, cx: &mut App) {
    let notification = match &target {
        Target::Conversation { notification, .. } => notification.clone(),
        Target::House { notification } => Some(notification.clone()),
    };
    if let Some(id) = notification {
        mark_read(id, cx);
    }
    match target {
        Target::Conversation { conversation, .. } => crate::app::open_conversation(&conversation, cx),
        Target::House { .. } => super::house::open(cx),
    }
}

fn mark_read(id: String, cx: &mut App) {
    let Some(client) = Session::client(cx) else { return };
    cx.spawn(async move |cx: &mut gpui::AsyncApp| match client.read_notification(&id).await {
        Ok(()) => cx.update(super::session::refresh_meta),
        Err(e) => log::error!("marking a notification read: {e}"),
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use agenthub_core::api::NotificationStatus;

    use super::*;

    fn notification(kind: &str, conversation: Option<&str>, status: NotificationStatus) -> Notification {
        Notification {
            id: "n1".into(),
            kind: kind.into(),
            title: "Garden project".into(),
            body: "Which pots should I order?\nDetails follow".into(),
            project_id: Some("p1".into()),
            conversation_id: conversation.map(Into::into),
            turn_id: None,
            status,
            created_at: 0,
            revision: Default::default(),
        }
    }

    fn turn() -> Turn {
        Turn {
            id: "t1".into(),
            conversation_id: "c1".into(),
            prompt: Arc::from("Plan the week\nwith details"),
            status: Status::Done,
            created_at: 0,
            attachments: Vec::new(),
            files: Vec::new(),
            responses: Vec::new(),
            revision: Default::default(),
        }
    }

    #[test]
    fn a_question_opens_its_conversation_and_marks_itself_read() {
        let alert = alert_for_notification(&notification(QUESTION, Some("c1"), NotificationStatus::Unread)).unwrap();
        assert_eq!(alert.target, Target::Conversation { conversation: "c1".into(), notification: Some("n1".into()) });
        assert_eq!(alert.body, "Which pots should I order?");
        assert_eq!(alert.thread.as_deref(), Some("c1"));
    }

    #[test]
    fn house_news_opens_the_house() {
        let alert = alert_for_notification(&notification(HOUSE, None, NotificationStatus::Unread)).unwrap();
        assert_eq!(alert.target, Target::House { notification: "n1".into() });
    }

    #[test]
    fn answered_read_unknown_or_conversationless_questions_raise_no_alert() {
        for status in [NotificationStatus::Read, NotificationStatus::Answered, NotificationStatus::Dismissed] {
            assert_eq!(alert_for_notification(&notification(QUESTION, Some("c1"), status)), None);
        }
        assert_eq!(alert_for_notification(&notification("something-new", Some("c1"), NotificationStatus::Unread)), None);
        assert_eq!(alert_for_notification(&notification(QUESTION, None, NotificationStatus::Unread)), None);
    }

    #[test]
    fn finished_answers_alert_unless_the_person_stopped_them() {
        let alert = alert_for_finished_turn(&turn(), &Status::Done).unwrap();
        assert_eq!((alert.title.as_str(), alert.body.as_str()), ("Answer ready", "Plan the week"));
        assert_eq!(alert.target, Target::Conversation { conversation: "c1".into(), notification: None });
        assert!(alert_for_finished_turn(&turn(), &Status::Error).is_some());
        assert_eq!(alert_for_finished_turn(&turn(), &Status::Cancelled), None);
    }
}
