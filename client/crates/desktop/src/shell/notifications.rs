//! What becomes a system notification, and what a click on one opens. Alerts appear only while no AgentHub window
//! is in front: questions and House news from the server, and answers that finished.

use agenthub_core::api::{Notification, Status, Turn};
use gpui::App;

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
    if notification.read {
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

/// Whether one of the app's windows has the keyboard focus, i.e. the person is looking at AgentHub.
fn app_in_front(cx: &App) -> bool {
    cx.active_window().is_some()
}

/// A notification arrived from the server.
pub fn arrived(notification: &Notification, cx: &mut App) {
    if !notification.read {
        Session::set_unread(Session::unread(cx).saturating_add(1), cx);
    }
    if app_in_front(cx) {
        return;
    }
    if let Some(alert) = alert_for_notification(notification) {
        notify::show(&alert);
    }
}

pub fn turn_finished(turn: &Turn, status: &Status, cx: &mut App) {
    if app_in_front(cx) {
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
        Target::Conversation { conversation, .. } => super::hooks::open_conversation(&conversation, cx),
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

    use super::*;

    fn notification(kind: &str, conversation: Option<&str>, read: bool) -> Notification {
        Notification {
            id: "n1".into(),
            kind: kind.into(),
            title: "Garden project".into(),
            body: "Which pots should I order?\nDetails follow".into(),
            project_id: Some("p1".into()),
            conversation_id: conversation.map(Into::into),
            turn_id: None,
            read,
            created_at: 0,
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
        }
    }

    #[test]
    fn a_question_opens_its_conversation_and_marks_itself_read() {
        let alert = alert_for_notification(&notification(QUESTION, Some("c1"), false)).unwrap();
        assert_eq!(alert.target, Target::Conversation { conversation: "c1".into(), notification: Some("n1".into()) });
        assert_eq!(alert.body, "Which pots should I order?");
        assert_eq!(alert.thread.as_deref(), Some("c1"));
    }

    #[test]
    fn house_news_opens_the_house() {
        let alert = alert_for_notification(&notification(HOUSE, None, false)).unwrap();
        assert_eq!(alert.target, Target::House { notification: "n1".into() });
    }

    #[test]
    fn read_unknown_or_conversationless_questions_raise_no_alert() {
        assert_eq!(alert_for_notification(&notification(QUESTION, Some("c1"), true)), None);
        assert_eq!(alert_for_notification(&notification("something-new", Some("c1"), false)), None);
        assert_eq!(alert_for_notification(&notification(QUESTION, None, false)), None);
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
