//! Notifications reach the app once per status: as they arrive on the device socket, and from the server's list
//! after every (re)connect and after a message (which may answer a question), so none made while offline is missed
//! and none is told twice, also across restarts.
use std::sync::Arc;

use serde_json::Value;

use crate::api::Notification;
use crate::device::protocol::notification;
use crate::error::Result;
use crate::event::Event;
use crate::net::http::{EventSink, Http};
use crate::store::Store;

/// The newest ones the catch-up reads.
const CATCH_UP: usize = 100;

/// Passes a notification on when the app has not been told about it in this status.
pub(crate) fn tell_once(store: &Store, events: &EventSink, notification: Notification) {
    match store.note_notification(&notification.id, notification.status.as_str()) {
        Ok(true) => events.as_ref()(Event::Notification(notification)),
        Ok(false) => {}
        Err(e) => {
            log::warn!("a notification could not be noted ({e}); telling the app anyway");
            events.as_ref()(Event::Notification(notification));
        }
    }
}

/// Reads the server's newest notifications and tells the app the new ones and the changed ones.
pub(crate) async fn catch_up(http: &Http, store: &Store, events: &EventSink) -> Result<()> {
    let answer: Value = http.get(&format!("/api/notifications?status=all&limit={CATCH_UP}")).await?;
    let mut items: Vec<Notification> =
        answer.get("items").and_then(Value::as_array).map(|list| list.iter().map(notification).collect()).unwrap_or_default();
    items.reverse();
    let (store, events) = (store.clone(), events.clone());
    tokio::task::spawn_blocking(move || items.into_iter().for_each(|n| tell_once(&store, &events, n)))
        .await
        .map_err(|e| crate::error::Error::Store(e.to_string()))
}

pub(crate) fn spawn_catch_up(http: Http, store: Store, events: EventSink) {
    tokio::spawn(async move {
        if let Err(e) = catch_up(&http, &store, &events).await {
            log::info!("notifications could not be caught up: {e}");
        }
    });
}

/// Wraps the app's callback: notifications are told once, and a (re)connect catches up.
pub(crate) fn filtered(app: EventSink, context: Arc<std::sync::OnceLock<(Http, Store)>>) -> EventSink {
    Arc::new(move |event: Event| {
        let Some((http, store)) = context.get() else { return app.as_ref()(event) };
        match event {
            Event::Notification(notification) => tell_once(store, &app, notification),
            Event::Connection(crate::event::ConnectionState::Online) => {
                app.as_ref()(event);
                if tokio::runtime::Handle::try_current().is_ok() {
                    spawn_catch_up(http.clone(), store.clone(), app.clone());
                }
            }
            other => app.as_ref()(other),
        }
    })
}
