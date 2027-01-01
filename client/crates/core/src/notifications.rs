//! Notifications reach the app once per status: as they arrive on the device socket, and from the server's list
//! after every (re)connect, after a message (which may answer a question) and, while the device link is down or
//! missing, every minute; so none is missed and none is told twice, also across restarts.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tokio::sync::{Notify, watch};

use crate::api::Notification;
use crate::config::PollIntervals;
use crate::device::protocol::notification;
use crate::error::Result;
use crate::event::{ConnectionState, Event};
use crate::net::http::{EventSink, Http};
use crate::revision::{self, Revision};
use crate::store::Store;

/// The newest ones the catch-up reads.
const CATCH_UP: usize = 100;

/// Passes a notification on when the app has not been told about it in this status.
/// `revision`: when the reading that brought it began (a list read later must win over it).
pub(crate) fn tell_once(
    store: &Store,
    events: &EventSink,
    notification: Notification,
    revision: Revision,
) {
    let notification = Notification {
        revision,
        ..notification
    };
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
    let revision = revision::next();
    let answer: Value = http
        .get(&format!("/api/notifications?status=all&limit={CATCH_UP}"))
        .await?;
    let mut items: Vec<Notification> = answer
        .get("items")
        .and_then(Value::as_array)
        .map(|list| list.iter().map(notification).collect())
        .unwrap_or_default();
    items.reverse();
    let (store, events) = (store.clone(), events.clone());
    tokio::task::spawn_blocking(move || {
        items
            .into_iter()
            .for_each(|n| tell_once(&store, &events, n, revision))
    })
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

/// While the device link is down (or the server has none), the server's list is read every `normal` (every
/// `power_saving` while the app says power is short), at once after start, and whenever the app asks (wake-up,
/// window to the front). Nothing is read while the link is up: notifications come over it.
pub(crate) struct Poller {
    http: Http,
    store: Store,
    events: EventSink,
    intervals: PollIntervals,
    link_up: watch::Sender<bool>,
    wake: Notify,
    power_saving: AtomicBool,
}

impl Poller {
    pub(crate) fn new(
        http: Http,
        store: Store,
        events: EventSink,
        intervals: PollIntervals,
    ) -> Arc<Self> {
        Arc::new(Self {
            http,
            store,
            events,
            intervals,
            link_up: watch::Sender::new(false),
            wake: Notify::new(),
            power_saving: AtomicBool::new(false),
        })
    }

    /// Reads now if the link is down (the app came to the front, or the computer woke up).
    pub(crate) fn poll_now(&self) {
        self.wake.notify_one();
    }

    /// Reads the list at once, link up or not: the frame only says that statuses changed, the list says which.
    pub(crate) fn catch_up_now(&self) {
        spawn_catch_up(self.http.clone(), self.store.clone(), self.events.clone());
    }

    pub(crate) fn set_power_saving(&self, saving: bool) {
        if self.power_saving.swap(saving, Ordering::SeqCst) != saving {
            self.wake.notify_one();
        }
    }

    fn interval(&self) -> Duration {
        if self.power_saving.load(Ordering::SeqCst) {
            self.intervals.power_saving
        } else {
            self.intervals.normal
        }
    }

    pub(crate) async fn run(self: Arc<Self>) {
        let mut signed_in = self.http.credentials().watch_signed_in();
        let mut link_up = self.link_up.subscribe();
        loop {
            if !*signed_in.borrow_and_update() || *link_up.borrow_and_update() {
                tokio::select! {
                    _ = signed_in.changed() => {}
                    _ = link_up.changed() => {}
                }
                continue;
            }
            if let Err(e) = catch_up(&self.http, &self.store, &self.events).await {
                log::info!("notifications could not be read: {e}");
            }
            tokio::select! {
                () = tokio::time::sleep(self.interval()) => {}
                () = self.wake.notified() => {}
                _ = signed_in.changed() => {}
                _ = link_up.changed() => {}
            }
        }
    }

    /// Passes events on: notifications once, the link's state to the poll, and a catch-up when the link comes up.
    fn handle(&self, event: Event) {
        match event {
            Event::Notification(notification) => {
                tell_once(&self.store, &self.events, notification, revision::next())
            }
            Event::Connection(state) => {
                let up = state == ConnectionState::Online;
                self.link_up
                    .send_if_modified(|current| std::mem::replace(current, up) != up);
                self.events.as_ref()(Event::Connection(state));
                if up && tokio::runtime::Handle::try_current().is_ok() {
                    spawn_catch_up(self.http.clone(), self.store.clone(), self.events.clone());
                }
            }
            other => self.events.as_ref()(other),
        }
    }
}

/// Wraps the app's callback with the poller, once it exists (events before that go straight to the app).
pub(crate) fn filtered(app: EventSink, poller: Arc<OnceLock<Arc<Poller>>>) -> EventSink {
    Arc::new(move |event: Event| match poller.get() {
        Some(poller) => poller.handle(event),
        None => app.as_ref()(event),
    })
}
