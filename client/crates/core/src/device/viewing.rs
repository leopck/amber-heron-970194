//! The viewer's side: another device's screen, kept up to date from its pictures.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio::runtime::Handle;
use tokio::sync::mpsc;

use super::outbox::Outbox;
use super::protocol;
use crate::error::{Error, Result};
use crate::event::{Event, SessionEvent};
use crate::host::{InputEvent, ScreenSize};
use crate::net::http::EventSink;
use crate::screen::{Rect, ScreenImage, ScreenPatch, read_picture_frame};
use crate::sync::lock;

/// Changed rectangles covering more than this share of the screen are sent as the whole screen.
const WHOLE_SCREEN_SHARE: f64 = 0.6;

/// Another device's screen, opened with [`crate::Client::open_device`]. Cheap to clone.
///
/// When [`SessionEvent::Picture`] arrives, take the changed pixels with [`RemoteScreen::take_changes`], draw them,
/// then call [`RemoteScreen::presented`]: the device sends at most two pictures that were not presented.
#[derive(Clone)]
pub struct RemoteScreen {
    inner: Arc<RemoteInner>,
}

struct RemoteInner {
    session: u32,
    device: String,
    control: bool,
    image: Mutex<ScreenImage>,
    changes: Mutex<Changes>,
    decoded_seq: AtomicU32,
    acked_seq: AtomicU32,
    closed: AtomicBool,
    outbox: Outbox,
    pictures: mpsc::UnboundedSender<Vec<u8>>,
}

#[derive(Default)]
struct Changes {
    whole: bool,
    rects: Vec<Rect>,
}

impl std::fmt::Debug for RemoteScreen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "RemoteScreen(session {} of {})",
            self.inner.session, self.inner.device
        )
    }
}

impl RemoteScreen {
    pub fn session(&self) -> u32 {
        self.inner.session
    }

    /// The id of the device being viewed.
    pub fn device(&self) -> &str {
        &self.inner.device
    }

    /// Input is passed on (the device allowed control and has the `input` capability).
    pub fn control(&self) -> bool {
        self.inner.control
    }

    pub fn size(&self) -> ScreenSize {
        let image = lock(&self.inner.image);
        ScreenSize {
            width: image.width(),
            height: image.height(),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::SeqCst)
    }

    /// The pixels that changed since the last call, rows packed, in BGRA.
    pub fn take_changes(&self) -> Vec<ScreenPatch> {
        let changes = std::mem::take(&mut *lock(&self.inner.changes));
        let image = lock(&self.inner.image);
        let full = Rect::new(0, 0, image.width(), image.height());
        let area: u64 = changes.rects.iter().map(|r| r.w as u64 * r.h as u64).sum();
        let mostly = area as f64 > full.w as f64 * full.h as f64 * WHOLE_SCREEN_SHARE;
        if changes.whole || mostly {
            return vec![image.patch(full)];
        }
        changes
            .rects
            .iter()
            .map(|rect| image.patch(*rect))
            .collect()
    }

    /// The whole screen as it is now.
    pub fn snapshot(&self) -> ScreenPatch {
        let image = lock(&self.inner.image);
        image.patch(Rect::new(0, 0, image.width(), image.height()))
    }

    /// The changes taken are on the screen: the device may send more.
    pub fn presented(&self) {
        let seq = self.inner.decoded_seq.load(Ordering::SeqCst);
        if self.inner.acked_seq.swap(seq, Ordering::SeqCst) != seq && !self.is_closed() {
            let _ = self
                .inner
                .outbox
                .send_json(&json!({"t": "ack", "session": self.inner.session, "seq": seq}));
        }
    }

    pub fn input(&self, events: &[InputEvent]) -> Result<()> {
        if !self.inner.control {
            return Err(Error::Refused("This session only shows the screen".into()));
        }
        if self.is_closed() {
            return Err(Error::NotConnected);
        }
        let events: Vec<_> = events.iter().map(protocol::input_json).collect();
        self.inner
            .outbox
            .send_json(&json!({"t": "input", "session": self.inner.session, "events": events}))
    }

    pub fn close(&self) {
        if !self.inner.closed.swap(true, Ordering::SeqCst) {
            let _ = self
                .inner
                .outbox
                .send_json(&json!({"t": "session.close", "session": self.inner.session}));
        }
    }
}

impl RemoteInner {
    fn resize(&self, screen: ScreenSize) -> Result<()> {
        *lock(&self.image) = ScreenImage::new(screen.width, screen.height)?;
        lock(&self.changes).whole = true;
        Ok(())
    }

    /// Decodes one picture frame and draws it. Runs on a blocking thread, one frame at a time per session.
    fn apply(&self, data: &[u8]) -> Result<()> {
        let frame = read_picture_frame(data)?;
        let (width, height) = {
            let image = lock(&self.image);
            (image.width(), image.height())
        };
        let decoded = crate::screen::decode::decode_all(&frame.rects, width, height)?;
        let drawn = lock(&self.image).draw_all(&decoded)?;
        let mut changes = lock(&self.changes);
        if !changes.whole {
            changes.rects.extend(drawn);
        }
        drop(changes);
        self.decoded_seq.store(frame.seq, Ordering::SeqCst);
        Ok(())
    }
}

/// The screens this device is viewing, by session.
#[derive(Clone)]
pub(crate) struct Viewing {
    screens: Arc<Mutex<HashMap<u32, Arc<RemoteInner>>>>,
    outbox: Outbox,
    events: EventSink,
    runtime: Handle,
}

impl Viewing {
    pub(crate) fn new(outbox: Outbox, events: EventSink, runtime: Handle) -> Self {
        Self {
            screens: Arc::default(),
            outbox,
            events,
            runtime,
        }
    }

    /// Fails for a screen size no viewer should hold (see [`crate::screen::MAX_SCREEN_SIDE`]).
    pub(crate) fn open(
        &self,
        device: String,
        session: u32,
        control: bool,
        screen: ScreenSize,
    ) -> Result<RemoteScreen> {
        let image = ScreenImage::new(screen.width, screen.height)?;
        let (pictures, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
        let inner = Arc::new(RemoteInner {
            session,
            device,
            control,
            image: Mutex::new(image),
            changes: Mutex::new(Changes {
                whole: true,
                rects: Vec::new(),
            }),
            decoded_seq: AtomicU32::new(0),
            acked_seq: AtomicU32::new(0),
            closed: AtomicBool::new(false),
            outbox: self.outbox.clone(),
            pictures,
        });
        lock(&self.screens).insert(session, inner.clone());
        let events = self.events.clone();
        let decoder = inner.clone();
        self.runtime.spawn(async move {
            while let Some(data) = queue.recv().await {
                let screen = decoder.clone();
                let applied = tokio::task::spawn_blocking(move || screen.apply(&data)).await;
                match applied {
                    Ok(Ok(())) => {
                        events.as_ref()(Event::Session(SessionEvent::Picture { session }))
                    }
                    Ok(Err(e)) => {
                        log::warn!("a picture of session {session} could not be shown: {e}")
                    }
                    Err(e) => log::warn!("decoding a picture of session {session} stopped: {e}"),
                }
            }
        });
        Ok(RemoteScreen { inner })
    }

    pub(crate) fn on_picture(&self, session: u32, data: Vec<u8>) {
        if let Some(screen) = lock(&self.screens).get(&session) {
            let _ = screen.pictures.send(data);
        }
    }

    pub(crate) fn on_resized(&self, session: u32, screen: ScreenSize) {
        let Some(remote) = lock(&self.screens).get(&session).cloned() else {
            return;
        };
        if let Err(e) = remote.resize(screen) {
            RemoteScreen { inner: remote }.close();
            self.on_closed(session, e.to_string());
            return;
        }
        self.events.as_ref()(Event::Session(SessionEvent::Resized { session, screen }));
    }

    /// Returns whether the session was one this device viewed.
    pub(crate) fn on_closed(&self, session: u32, reason: String) -> bool {
        let Some(remote) = lock(&self.screens).remove(&session) else {
            return false;
        };
        remote.closed.store(true, Ordering::SeqCst);
        self.events.as_ref()(Event::Session(SessionEvent::Closed { session, reason }));
        true
    }

    pub(crate) fn close_all(&self, reason: &str) {
        let sessions: Vec<u32> = lock(&self.screens).keys().copied().collect();
        for session in sessions {
            self.on_closed(session, reason.to_string());
        }
    }
}
